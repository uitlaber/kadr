//! Копирование в буфер обмена. Картинка заново читается из файла: на экране
//! может быть уменьшенная копия, а в буфер должен попасть исходный размер.
use crate::loader;
use eframe::egui::{Rect, Vec2};
use image::DynamicImage;
use std::path::Path;

/// Область в пикселях показанной (уже повёрнутой) картинки: x, y, ширина, высота.
pub type Area = [u32; 4];

pub fn copy_image(
    path: &Path,
    frame: usize,
    turns: u8,
    area: Option<Area>,
) -> Result<String, String> {
    let mut img = match loader::read_full(path, frame)? {
        img if turns == 1 => img.rotate90(),
        img if turns == 2 => img.rotate180(),
        img if turns == 3 => img.rotate270(),
        img => img,
    };
    if let Some([x, y, w, h]) = area {
        img = img.crop_imm(x, y, w, h);
    }
    put_image(img)
}

fn put_image(img: DynamicImage) -> Result<String, String> {
    let (width, height) = (img.width() as usize, img.height() as usize);
    let bytes = img.into_rgba8().into_raw().into();
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_image(arboard::ImageData { width, height, bytes }))
        .map_err(|e| e.to_string())?;
    Ok(format!("Скопировано: {width} × {height}"))
}

pub fn copy_path(path: &Path) -> Result<String, String> {
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_text(path.display().to_string()))
        .map_err(|e| e.to_string())?;
    Ok("Путь скопирован".into())
}

/// Выделение в долях картинки (0..1) → целые пиксели. None, если вне картинки.
pub fn to_pixels(selection: Rect, size: Vec2) -> Option<Area> {
    let span = |a: f32, b: f32, side: f32| {
        let from = (a.clamp(0.0, 1.0) * side).round() as u32;
        let to = (b.clamp(0.0, 1.0) * side).round() as u32;
        (from, to.saturating_sub(from))
    };
    let (x, w) = span(selection.min.x, selection.max.x, size.x);
    let (y, h) = span(selection.min.y, selection.max.y, size.y);
    (w > 0 && h > 0).then_some([x, y, w, h])
}
