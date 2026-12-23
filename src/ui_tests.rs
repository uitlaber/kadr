//! Прогон интерфейса без окна: события мыши подаются прямо в egui, а буфер
//! обмена берётся из отдельной window station — буфер пользователя не трогаем.
use super::*;
use egui::{Event, Modifiers, PointerButton, RawInput};
use image::{Rgba, RgbaImage};

fn private_clipboard() {
    #[link(name = "user32")]
    extern "system" {
        fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, sa: *const u8) -> isize;
        fn SetProcessWindowStation(station: isize) -> i32;
    }
    // SAFETY: имя и атрибуты могут быть нулевыми; станция живёт до конца процесса.
    unsafe {
        let station = CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null());
        assert!(station != 0 && SetProcessWindowStation(station) != 0, "нет своей станции");
    }
}

struct Bench {
    ctx: egui::Context,
    viewer: Viewer,
    time: f64,
    texts: Vec<(String, Rect)>,
    closed: bool,
}

impl Bench {
    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) {
        self.time += 0.05;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 830.0))),
            time: Some(self.time),
            events,
            modifiers,
            ..Default::default()
        };
        let viewer = &mut self.viewer;
        let out = self.ctx.run(input, |ctx| viewer.ui(ctx));
        self.texts.clear();
        for s in &out.shapes {
            if let Shape::Text(t) = &s.shape {
                self.texts.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
            }
        }
        self.closed |= out
            .viewport_output
            .values()
            .any(|v| v.commands.iter().any(|c| matches!(c, ViewportCommand::Close)));
    }
    fn send(&mut self, e: Event) {
        self.frame(vec![e], Modifiers::NONE);
    }
    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) {
        self.send(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
    }
    fn click(&mut self, pos: Pos2, button: PointerButton) {
        self.send(Event::PointerMoved(pos));
        self.button(pos, button, true);
        self.button(pos, button, false);
        self.frame(vec![], Modifiers::NONE);
        self.frame(vec![], Modifiers::NONE);
    }
    fn key(&mut self, key: Key) {
        for pressed in [true, false] {
            self.send(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
    }
    fn menu(&mut self, item: &str) {
        self.click(pos2(500.0, 400.0), PointerButton::Secondary);
        let found = self.texts.iter().find(|t| t.0 == item);
        let at = found.unwrap_or_else(|| panic!("нет «{item}»: {:?}", self.texts)).1.center();
        self.click(at, PointerButton::Primary);
        assert!(!self.viewer.menu_open, "меню не закрылось");
    }
    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.send(Event::PointerMoved(from));
        self.button(from, PointerButton::Primary, true);
        self.send(Event::PointerMoved(from + (to - from) * 0.5));
        self.send(Event::PointerMoved(to));
        self.button(to, PointerButton::Primary, false);
    }
    fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..500 {
            self.frame(vec![], Modifiers::NONE);
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("не дождались: {what}; {:?}", self.viewer.notice);
    }
    fn copied(&mut self, w: u32, h: u32) -> RgbaImage {
        let text = format!("Скопировано: {w} × {h}");
        self.wait(&text, |b| b.texts.iter().any(|t| t.0 == text));
        let got = arboard::Clipboard::new().unwrap().get_image().unwrap();
        self.viewer.notice = None;
        assert_eq!((got.width as u32, got.height as u32), (w, h));
        RgbaImage::from_raw(w, h, got.bytes.into_owned()).unwrap()
    }
}

#[test]
fn context_menu_and_crop() {
    private_clipboard();
    let dir = std::env::temp_dir().join(format!("kadr-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Сурет №1.png");
    // Цвет кодирует координаты, один угол прозрачный.
    let source = RgbaImage::from_fn(2000, 1000, |x, y| {
        let alpha = if x < 100 && y < 100 { 0 } else { 255 };
        Rgba([(x / 8) as u8, (y / 4) as u8, 77, alpha])
    });
    source.save(&file).unwrap();
    source.save(dir.join("я.png")).unwrap();

    let ctx = egui::Context::default();
    // Предел 500: на экране уменьшенная копия, в буфер должен попасть оригинал.
    let viewer = Viewer::with_limit(&ctx, 500, Some(file.clone()));
    let mut b = Bench { ctx, viewer, time: 0.0, texts: vec![], closed: false };
    b.wait("загрузка", |b| b.viewer.picture().is_some());

    b.menu("Копировать изображение");
    let got = b.copied(2000, 1000);
    assert!(got.enumerate_pixels().all(|(x, y, p)| p[3] == 0 || p == source.get_pixel(x, y)));
    assert_eq!(got.get_pixel(5, 5)[3], 0, "прозрачность потеряна");

    b.menu("Копировать путь");
    assert_eq!(
        arboard::Clipboard::new().unwrap().get_text().unwrap(),
        file.display().to_string()
    );
    b.viewer.notice = None;

    // Картинка 2000×1000 вписана в 1000×800: занимает y 150..650, 1 точка = 2 пикселя.
    b.menu("Обрезать и копировать");
    assert!(b.viewer.crop.is_some());
    b.drag(pos2(500.0, 450.0), pos2(300.0, 250.0)); // тянем справа налево
    assert!(b.viewer.crop.is_none());
    let got = b.copied(400, 400);
    assert_eq!(got.get_pixel(0, 0), source.get_pixel(600, 200));
    assert_eq!(got.get_pixel(399, 399), source.get_pixel(999, 599));

    // За край картинки выделение не выходит.
    b.key(Key::C);
    b.drag(pos2(900.0, 600.0), pos2(990.0, 790.0));
    b.copied(180, 100);

    // Повёрнутая картинка обрезается так, как показана: 1000×2000, масштаб 0.4.
    b.key(Key::R);
    b.key(Key::C);
    b.drag(pos2(300.0, 0.0), pos2(400.0, 200.0));
    let got = b.copied(250, 500);
    assert_eq!(got.get_pixel(249, 0), source.get_pixel(0, 750));
    assert_eq!(got.get_pixel(0, 0), source.get_pixel(0, 999));

    // Esc закрывает меню и отменяет обрезку, но не программу.
    b.key(Key::C);
    b.key(Key::Escape);
    assert!(b.viewer.crop.is_none() && !b.closed);
    b.click(pos2(500.0, 400.0), PointerButton::Secondary);
    assert!(b.viewer.menu_open);
    b.key(Key::Escape);
    assert!(!b.viewer.menu_open && !b.closed);

    // Ctrl+C и Ctrl+Shift+C.
    b.key(Key::R);
    b.frame(vec![Event::Copy], Modifiers::CTRL);
    b.copied(2000, 1000);
    b.frame(vec![Event::Copy], Modifiers::CTRL | Modifiers::SHIFT);
    assert!(arboard::Clipboard::new().unwrap().get_text().unwrap().ends_with("Сурет №1.png"));

    // Щелчок у края по-прежнему листает, Esc закрывает.
    b.click(pos2(980.0, 400.0), PointerButton::Primary);
    assert_eq!(b.viewer.index, 1);
    b.key(Key::Escape);
    assert!(b.closed);
    std::fs::remove_dir_all(&dir).unwrap();
}
