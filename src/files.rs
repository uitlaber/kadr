//! Список картинок в папке, в том же порядке, что и в Проводнике (2 раньше 10).
use std::{
    cmp::Ordering,
    path::{Path, PathBuf},
};

pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "webp", "bmp", "ico", "tif", "tiff", "tga", "qoi",
    "hdr", "exr", "pnm", "pbm", "pgm", "ppm", "dds",
];

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

pub fn list_dir(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_image(p) && p.is_file())
        .collect();
    files.sort_by(|a, b| natural_cmp(&name(a), &name(b)));
    files
}

pub fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    chunks(a).cmp(&chunks(b)).then_with(|| a.cmp(b))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Chunk {
    /// Длина без ведущих нулей, затем цифры: сравнение как у чисел без переполнения.
    Number(usize, String),
    Text(String),
}

fn chunks(s: &str) -> Vec<Chunk> {
    let lower = s.to_lowercase();
    let mut out = Vec::new();
    let mut rest = lower.as_str();
    while let Some(first) = rest.chars().next() {
        let digit = first.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digit).unwrap_or(rest.len());
        let (head, tail) = rest.split_at(end);
        out.push(if digit {
            let n = head.trim_start_matches('0');
            Chunk::Number(n.len(), n.to_string())
        } else {
            Chunk::Text(head.to_string())
        });
        rest = tail;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_sort_like_explorer() {
        let mut v = vec!["img10.png", "IMG2.png", "img1.png", "Фото 3.jpg", "img02.png"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["img1.png", "IMG2.png", "img02.png", "img10.png", "Фото 3.jpg"]);
    }

    #[test]
    fn extension_check_ignores_case() {
        assert!(is_image(Path::new("a.JPG")));
        assert!(!is_image(Path::new("a.txt")));
        assert!(!is_image(Path::new("jpg")));
    }
}
