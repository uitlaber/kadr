//! Фоновое декодирование: очередь заменяется при каждом перелистывании,
//! поэтому при быстром листании пропущенные картинки не декодируются.
use eframe::egui::{self, ColorImage};
use image::{
    codecs::gif::GifDecoder, AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader,
};
use std::{
    collections::HashSet,
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{
        mpsc::{channel, Receiver},
        Arc, Condvar, Mutex,
    },
    time::Duration,
};

/// Предел на распакованную анимацию; дальше показываем уже прочитанные кадры.
const MAX_ANIMATION_BYTES: usize = 512 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

pub struct Decoded {
    pub frames: Vec<(ColorImage, Duration)>,
    /// Размер исходника (текстура может быть уменьшена под предел видеокарты).
    pub size: [u32; 2],
}

pub type LoadResult = Result<Decoded, String>;

#[derive(Default)]
struct Queue {
    waiting: Vec<PathBuf>,
    running: HashSet<PathBuf>,
}

pub struct Loader {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    pub results: Receiver<(PathBuf, LoadResult)>,
}

impl Loader {
    pub fn new(ctx: egui::Context, max_side: u32) -> Self {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let (tx, results) = channel();
        for _ in 0..3 {
            let (queue, tx, ctx) = (queue.clone(), tx.clone(), ctx.clone());
            std::thread::spawn(move || loop {
                let path = {
                    let mut q = queue.0.lock().unwrap();
                    loop {
                        if !q.waiting.is_empty() {
                            let path = q.waiting.remove(0);
                            q.running.insert(path.clone());
                            break path;
                        }
                        q = queue.1.wait(q).unwrap();
                    }
                };
                // Битый файл не должен уносить с собой рабочий поток.
                let result = std::panic::catch_unwind(|| decode(&path, max_side))
                    .unwrap_or_else(|_| Err("файл повреждён".into()));
                let sent = tx.send((path.clone(), result)).is_ok();
                queue.0.lock().unwrap().running.remove(&path);
                if !sent {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Self { queue, results }
    }

    /// Заменить очередь: первым идёт самое нужное.
    pub fn request(&self, wanted: Vec<PathBuf>) {
        let mut q = self.queue.0.lock().unwrap();
        q.waiting = wanted.into_iter().filter(|p| !q.running.contains(p)).collect();
        self.queue.1.notify_all();
    }
}

pub fn decode(path: &Path, max_side: u32) -> LoadResult {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    let reader = ImageReader::open(path)
        .map_err(|e| err(&e))?
        .with_guessed_format()
        .map_err(|e| err(&e))?;

    if reader.format() == Some(ImageFormat::Gif) {
        let file = BufReader::new(File::open(path).map_err(|e| err(&e))?);
        return decode_gif(GifDecoder::new(file).map_err(|e| err(&e))?, max_side);
    }

    let img = read_still(reader)?;
    let size = [img.width(), img.height()];
    Ok(Decoded { frames: vec![(to_color(img, max_side), Duration::ZERO)], size })
}

fn read_still(mut reader: ImageReader<BufReader<File>>) -> Result<DynamicImage, String> {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| err(&e))?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| err(&e))?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(img)
}

/// Картинка в исходном размере; для анимации — кадр с номером `frame`.
pub fn read_full(path: &Path, frame: usize) -> Result<DynamicImage, String> {
    let err = |e: &dyn std::fmt::Display| e.to_string();
    let reader = ImageReader::open(path)
        .map_err(|e| err(&e))?
        .with_guessed_format()
        .map_err(|e| err(&e))?;
    if reader.format() == Some(ImageFormat::Gif) {
        let file = BufReader::new(File::open(path).map_err(|e| err(&e))?);
        let mut frames = GifDecoder::new(file).map_err(|e| err(&e))?.into_frames();
        let found = frames.nth(frame).ok_or("в файле нет такого кадра")?;
        return Ok(DynamicImage::ImageRgba8(found.map_err(|e| err(&e))?.into_buffer()));
    }
    read_still(reader)
}

fn decode_gif<R: std::io::BufRead + std::io::Seek>(d: GifDecoder<R>, max_side: u32) -> LoadResult {
    let (w, h) = d.dimensions();
    let mut frames = Vec::new();
    let mut bytes = 0;
    for frame in d.into_frames() {
        let frame = match frame {
            Ok(f) => f,
            Err(e) if frames.is_empty() => return Err(e.to_string()),
            Err(_) => break, // оборванный файл: показываем то, что прочиталось
        };
        let mut delay = Duration::from(frame.delay());
        if delay < Duration::from_millis(20) {
            delay = Duration::from_millis(100); // так же поступают браузеры
        }
        let color = to_color(DynamicImage::ImageRgba8(frame.into_buffer()), max_side);
        bytes += color.pixels.len() * 4;
        frames.push((color, delay));
        if bytes > MAX_ANIMATION_BYTES {
            break;
        }
    }
    if frames.is_empty() {
        return Err("в файле нет кадров".into());
    }
    Ok(Decoded { frames, size: [w, h] })
}

fn to_color(mut img: DynamicImage, max_side: u32) -> ColorImage {
    if img.width() > max_side || img.height() > max_side {
        img = img.resize(max_side, max_side, image::imageops::FilterType::Triangle);
    }
    let rgba = img.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
}
