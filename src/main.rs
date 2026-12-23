#![cfg_attr(not(test), windows_subsystem = "windows")]

mod copy;
mod files;
mod loader;
mod register;
#[cfg(test)]
mod ui_tests;

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Key, Mesh, Pos2, Rect, Sense, Shape, TextureFilter,
    TextureHandle, TextureOptions, Vec2, ViewportCommand,
};
use loader::Loader;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc::{channel, Receiver, Sender},
    time::{Duration, Instant},
};

const MIN_ZOOM: f32 = 0.02;
const MAX_ZOOM: f32 = 40.0;
const BAR_HEIGHT: f32 = 30.0;
const NOTICE_TIME: Duration = Duration::from_millis(2500);

struct Picture {
    frames: Vec<(TextureHandle, Duration)>,
    size: Vec2,
}

#[derive(Clone, Copy)]
enum Action {
    CopyImage,
    CopyPath,
    StartCrop,
}

/// Режим «обрезать и копировать»: ждём, пока пользователь обведёт область.
#[derive(Default)]
struct Crop {
    /// Угол, с которого начали тянуть, в долях картинки (не сбивается при зуме).
    from: Option<Vec2>,
}

struct Viewer {
    loader: Loader,
    files: Vec<PathBuf>,
    index: usize,
    cache: HashMap<PathBuf, Result<Picture, String>>,
    /// None — вписать в окно; иначе экранных пикселей на пиксель картинки.
    zoom: Option<f32>,
    pan: Vec2,
    /// Четверти оборота по часовой, только для показа: файл не меняется.
    turns: u8,
    shown_at: Instant,
    title: String,
    message: Option<String>,
    crop: Option<Crop>,
    menu_open: bool,
    /// Короткое сообщение поверх картинки.
    notice: Option<(String, Instant)>,
    copied: (Sender<String>, Receiver<String>),
}

impl Viewer {
    fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.set_visuals(egui::Visuals::dark());
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        use_system_font(ctx);
        let max_side = cc.gl.as_ref().map_or(8192, |gl| {
            use eframe::glow::HasContext;
            // SAFETY: контекст OpenGL текущий во время создания приложения.
            unsafe { gl.get_parameter_i32(eframe::glow::MAX_TEXTURE_SIZE) }.clamp(2048, 16384) as u32
        });
        Self::with_limit(ctx, max_side, start)
    }

    fn with_limit(ctx: &egui::Context, max_side: u32, start: Option<PathBuf>) -> Self {
        let mut viewer = Self {
            loader: Loader::new(ctx.clone(), max_side),
            files: Vec::new(),
            index: 0,
            cache: HashMap::new(),
            zoom: None,
            pan: Vec2::ZERO,
            turns: 0,
            shown_at: Instant::now(),
            title: String::new(),
            message: None,
            crop: None,
            menu_open: false,
            notice: None,
            copied: channel(),
        };
        if let Some(path) = start {
            viewer.open(&path);
        }
        viewer
    }

    fn open(&mut self, path: &Path) {
        // Не canonicalize: он превращает путь в \\?\C:\…
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.message = None;
        self.cache.clear();
        if path.is_dir() {
            self.files = files::list_dir(&path);
            self.index = 0;
            if self.files.is_empty() {
                self.message = Some("В этой папке нет картинок".into());
            }
        } else {
            self.files = path.parent().map(files::list_dir).unwrap_or_default();
            let wanted = files::name(&path).to_lowercase();
            let found = self.files.iter().position(|f| files::name(f).to_lowercase() == wanted);
            self.index = found.unwrap_or_else(|| {
                // Незнакомое расширение: всё равно пробуем, формат определится по содержимому.
                self.files.insert(0, path.clone());
                0
            });
        }
        self.show_current();
    }

    fn go(&mut self, index: usize) {
        if index != self.index && index < self.files.len() {
            self.index = index;
            self.show_current();
        }
    }

    fn step(&mut self, delta: isize) {
        let n = self.files.len() as isize;
        if n > 0 {
            self.go((self.index as isize + delta).rem_euclid(n) as usize);
        }
    }

    fn show_current(&mut self) {
        self.zoom = None;
        self.pan = Vec2::ZERO;
        self.turns = 0;
        self.crop = None;
        self.shown_at = Instant::now();
        let near = self.nearby();
        self.cache.retain(|p, _| near.contains(p));
        self.loader.request(near.into_iter().filter(|p| !self.cache.contains_key(p)).collect());
    }

    /// Текущая, следующая, предыдущая и ещё одна вперёд — в порядке важности.
    fn nearby(&self) -> Vec<PathBuf> {
        let n = self.files.len() as isize;
        let mut out: Vec<PathBuf> = Vec::new();
        for d in [0, 1, -1, 2] {
            if n > 0 {
                let p = &self.files[(self.index as isize + d).rem_euclid(n) as usize];
                if !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
        out
    }

    fn receive(&mut self, ctx: &egui::Context) {
        while let Ok((path, result)) = self.loader.results.try_recv() {
            if !self.nearby().contains(&path) {
                continue;
            }
            let options = TextureOptions {
                magnification: TextureFilter::Linear,
                minification: TextureFilter::Linear,
                mipmap_mode: Some(TextureFilter::Linear),
                ..Default::default()
            };
            let entry = result.map(|d| Picture {
                size: vec2(d.size[0] as f32, d.size[1] as f32),
                frames: d
                    .frames
                    .into_iter()
                    .map(|(img, delay)| (ctx.load_texture("picture", img, options), delay))
                    .collect(),
            });
            if self.files.get(self.index) == Some(&path) {
                self.shown_at = Instant::now();
            }
            self.cache.insert(path, entry);
        }
        // Файл мог выпасть из очереди, пока декодировался для прошлой позиции.
        if let Some(current) = self.files.get(self.index) {
            if !self.cache.contains_key(current) {
                let missing = self.nearby().into_iter().filter(|p| !self.cache.contains_key(p));
                self.loader.request(missing.collect());
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    fn run(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::CopyImage => self.copy_image(ctx, None),
            Action::CopyPath => {
                if let Some(path) = self.files.get(self.index) {
                    let text = copy::copy_path(path)
                        .unwrap_or_else(|e| format!("Не удалось скопировать: {e}"));
                    self.notice = Some((text, Instant::now()));
                }
            }
            Action::StartCrop => {
                if self.picture().is_some() {
                    self.crop = Some(Crop::default());
                }
            }
        }
    }

    fn picture(&self) -> Option<&Picture> {
        self.cache.get(self.files.get(self.index)?)?.as_ref().ok()
    }

    /// Чтение большого файла занимает время, поэтому окно его не ждёт.
    fn copy_image(&mut self, ctx: &egui::Context, area: Option<copy::Area>) {
        let Some(pic) = self.picture() else { return };
        let frame = current_frame(&pic.frames, self.shown_at.elapsed()).0;
        let (path, turns) = (self.files[self.index].clone(), self.turns);
        let (done, ctx) = (self.copied.0.clone(), ctx.clone());
        self.notice = Some(("Копирую…".into(), Instant::now()));
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(|| copy::copy_image(&path, frame, turns, area))
                .unwrap_or_else(|_| Err("файл повреждён".into()));
            let _ = done.send(result.unwrap_or_else(|e| format!("Не удалось скопировать: {e}")));
            ctx.request_repaint();
        });
    }

    fn show_notice(&mut self, ctx: &egui::Context, view: Rect, painter: &egui::Painter) {
        while let Ok(text) = self.copied.1.try_recv() {
            self.notice = Some((text, Instant::now()));
        }
        let text = match &self.notice {
            Some((text, at)) if at.elapsed() < NOTICE_TIME => {
                ctx.request_repaint_after(NOTICE_TIME - at.elapsed());
                text.clone()
            }
            _ if self.crop.is_some() => "Обведите область — она скопируется.  Esc — отмена".into(),
            _ => return,
        };
        let galley = painter.layout_no_wrap(text, FontId::proportional(15.0), Color32::WHITE);
        let center = view.center_bottom() - vec2(0.0, 40.0);
        let rect = Rect::from_center_size(center, galley.size());
        painter.rect_filled(rect.expand2(vec2(14.0, 8.0)), 8.0, Color32::from_black_alpha(200));
        painter.galley(rect.min, galley, Color32::WHITE);
    }

    fn pick_file(&mut self) {
        let picked =
            rfd::FileDialog::new().add_filter("Изображения", files::EXTENSIONS).pick_file();
        if let Some(path) = picked {
            self.open(&path);
        }
    }

    fn make_default(&mut self) {
        self.message = Some(match register::install() {
            Ok(_) => {
                register::open_default_apps_settings();
                "Готово. В открывшихся Параметрах назначьте Kadr нужным форматам".into()
            }
            Err(e) => format!("Не удалось зарегистрировать: {e}"),
        });
    }

    fn keys(&mut self, ctx: &egui::Context) {
        let pressed = |k: Key| ctx.input(|i| i.key_pressed(k));
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if pressed(Key::ArrowRight) || pressed(Key::PageDown) || pressed(Key::Space) {
            self.step(1);
        }
        if pressed(Key::ArrowLeft) || pressed(Key::PageUp) || pressed(Key::Backspace) {
            self.step(-1);
        }
        if pressed(Key::Home) {
            self.go(0);
        }
        if pressed(Key::End) {
            self.go(self.files.len().saturating_sub(1));
        }
        if pressed(Key::R) {
            self.turns = (self.turns + 1) % 4;
            self.crop = None;
            self.pan = Vec2::ZERO;
        }
        if pressed(Key::O) {
            self.pick_file();
        }
        if pressed(Key::F11) || pressed(Key::F) || pressed(Key::Enter) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
        }
        // Ctrl+C приходит отдельным событием, а не нажатием клавиши C.
        if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
            let path_only = ctx.input(|i| i.modifiers.shift);
            self.run(ctx, if path_only { Action::CopyPath } else { Action::CopyImage });
        }
        if pressed(Key::C) {
            self.run(ctx, Action::StartCrop);
        }
        if pressed(Key::Escape) && self.crop.is_some() {
            self.crop = None;
        } else if pressed(Key::Escape) && !self.menu_open {
            ctx.send_viewport_cmd(if fullscreen {
                ViewportCommand::Fullscreen(false)
            } else {
                ViewportCommand::Close
            });
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()));
        if let Some(path) = dropped {
            self.open(&path);
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let response = ui.allocate_rect(full, Sense::click_and_drag());
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let view = if fullscreen {
            full
        } else {
            Rect::from_min_max(full.min, full.max - vec2(0.0, BAR_HEIGHT))
        };
        let painter = ui.painter_at(full);

        let Some(path) = self.files.get(self.index).cloned() else {
            self.welcome(ui, view);
            return;
        };

        let mut action = None;
        if self.crop.is_none() {
            response.context_menu(|ui| {
                let ready = matches!(self.cache.get(&path), Some(Ok(_)));
                for (label, keys, needs_picture, chosen) in [
                    ("Копировать изображение", "Ctrl+C", true, Action::CopyImage),
                    ("Обрезать и копировать", "C", true, Action::StartCrop),
                    ("Копировать путь", "Ctrl+Shift+C", false, Action::CopyPath),
                ] {
                    let button = egui::Button::new(label).shortcut_text(keys);
                    if ui.add_enabled(ready || !needs_picture, button).clicked() {
                        action = Some(chosen);
                        ui.close_menu();
                    }
                }
            });
        }
        self.menu_open = response.context_menu_opened();
        let mut cropped = None;

        let mut status = String::new();
        match self.cache.get(&path) {
            None => {
                painter.text(
                    view.center(),
                    Align2::CENTER_CENTER,
                    "Загрузка…",
                    FontId::proportional(18.0),
                    Color32::GRAY,
                );
            }
            Some(Err(e)) => {
                painter.text(
                    view.center(),
                    Align2::CENTER_CENTER,
                    format!("Не удалось открыть файл\n{e}"),
                    FontId::proportional(18.0),
                    Color32::LIGHT_RED,
                );
            }
            Some(Ok(pic)) => {
                let ppp = ctx.pixels_per_point();
                let size = if self.turns % 2 == 1 { pic.size.yx() } else { pic.size };
                let fit = (view.width() * ppp / size.x).min(view.height() * ppp / size.y).min(1.0);
                let mut zoom = self.zoom.unwrap_or(fit);

                let (scroll, pinch, pointer) =
                    ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
                let mut factor = (scroll * 0.004).exp() * pinch;
                let mut anchor = pointer.filter(|p| view.contains(*p)).unwrap_or(view.center());
                let key = |k: Key| ctx.input(|i| i.key_pressed(k));
                if key(Key::Plus) || key(Key::Equals) {
                    (factor, anchor) = (1.25, view.center());
                }
                if key(Key::Minus) {
                    (factor, anchor) = (0.8, view.center());
                }
                if key(Key::Num0) {
                    self.zoom = None;
                    self.pan = Vec2::ZERO;
                    zoom = fit;
                    factor = 1.0;
                }
                let mut target = zoom * factor;
                if key(Key::Num1) {
                    target = 1.0;
                }
                if response.double_clicked() && self.crop.is_none() {
                    // Двойной щелчок: вписать ↔ 100 %.
                    if self.zoom.is_some() {
                        self.zoom = None;
                        self.pan = Vec2::ZERO;
                        zoom = fit;
                        target = fit;
                    } else {
                        target = if fit < 1.0 { 1.0 } else { 2.0 };
                    }
                }
                if target != zoom {
                    let target = target.clamp(MIN_ZOOM.min(fit), MAX_ZOOM);
                    // Точка под курсором остаётся на месте.
                    let from_center = anchor - view.center() - self.pan;
                    self.pan += from_center * (1.0 - target / zoom);
                    self.zoom = Some(target);
                    zoom = target;
                }
                let panning =
                    self.crop.is_none() && response.dragged_by(egui::PointerButton::Primary);
                if panning {
                    self.pan += response.drag_delta();
                }
                let shown = size * zoom / ppp;
                let slack = ((shown - view.size()) / 2.0).max(Vec2::ZERO);
                self.pan = self.pan.clamp(-slack, slack);
                if self.crop.is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
                } else if slack != Vec2::ZERO {
                    ctx.set_cursor_icon(if panning {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }

                let (frame, next) = current_frame(&pic.frames, self.shown_at.elapsed());
                if let Some(wait) = next {
                    ctx.request_repaint_after(wait);
                }
                let rect = Rect::from_center_size(view.center() + self.pan, shown);
                ui.painter_at(view).add(rotated_image(&pic.frames[frame].0, rect, self.turns));
                if let Some(crop) = &mut self.crop {
                    cropped = select_area(&ctx, &response, crop, rect, size, &ui.painter_at(view));
                }
                status = format!(
                    "{} × {}   {:.0} %",
                    pic.size.x,
                    pic.size.y,
                    (zoom * 100.0).max(1.0)
                );
            }
        }

        if let Some(area) = cropped {
            self.crop = None;
            self.copy_image(&ctx, Some(area));
        }
        if self.crop.is_none() && !self.menu_open {
            self.arrows(&ctx, &response, view, &painter);
        }
        self.show_notice(&ctx, view, &painter);
        if let Some(action) = action {
            self.run(&ctx, action);
            ctx.request_repaint();
        }
        if !fullscreen {
            let bar = Rect::from_min_max(pos2(full.min.x, view.max.y), full.max);
            painter.rect_filled(bar, 0.0, Color32::from_gray(28));
            let font = FontId::proportional(13.0);
            let left = format!("{} / {}   {}", self.index + 1, self.files.len(), files::name(&path));
            painter.with_clip_rect(bar.with_max_x(bar.max.x - 170.0)).text(
                bar.left_center() + vec2(12.0, 0.0),
                Align2::LEFT_CENTER,
                left,
                font.clone(),
                Color32::from_gray(210),
            );
            painter.text(
                bar.right_center() - vec2(12.0, 0.0),
                Align2::RIGHT_CENTER,
                status,
                font,
                Color32::from_gray(160),
            );
        }
    }

    /// Стрелки у краёв окна: видны при наведении, щелчок листает.
    fn arrows(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        view: Rect,
        painter: &egui::Painter,
    ) {
        if self.files.len() < 2 {
            return;
        }
        let width = (view.width() * 0.12).clamp(40.0, 90.0);
        let left = view.with_max_x(view.min.x + width);
        let right = view.with_min_x(view.max.x - width);
        let Some(pos) = response.hover_pos() else { return };
        for (zone, delta, dir) in [(left, -1, -1.0), (right, 1, 1.0)] {
            if !zone.contains(pos) {
                continue;
            }
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            let c = zone.center();
            painter.circle_filled(c, 24.0, Color32::from_black_alpha(150));
            let tip = |x: f32, y: f32| c + vec2(x * dir, y);
            painter.add(Shape::line(
                vec![tip(-4.0, -10.0), tip(6.0, 0.0), tip(-4.0, 10.0)],
                egui::Stroke::new(3.0_f32, Color32::WHITE),
            ));
            if response.clicked() {
                self.step(delta);
            }
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui, view: Rect) {
        let area = Rect::from_center_size(view.center(), vec2(460.0, 230.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            ui.vertical_centered(|ui| {
                ui.heading("Kadr");
                ui.add_space(8.0);
                ui.label("Перетащите сюда картинку или папку");
                ui.add_space(14.0);
                if ui.button("Открыть файл…  (O)").clicked() {
                    self.pick_file();
                }
                ui.add_space(6.0);
                if ui.button("Сделать просмотрщиком по умолчанию").clicked() {
                    self.make_default();
                }
                ui.add_space(14.0);
                ui.weak("← → листать · колесо — зум · 0 вписать · 1 — 100 % · R повернуть · C обрезать · F11");
                if let Some(m) = &self.message {
                    ui.add_space(10.0);
                    ui.colored_label(Color32::LIGHT_YELLOW, m);
                }
            });
        });
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ui(ctx);
    }
}

impl Viewer {
    fn ui(&mut self, ctx: &egui::Context) {
        self.keys(ctx);
        self.receive(ctx);
        let title = match self.files.get(self.index) {
            Some(p) => format!("{} — Kadr", files::name(p)),
            None => "Kadr".into(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_gray(18)))
            .show(ctx, |ui| self.canvas(ui));
    }
}

/// Номер кадра анимации на момент `elapsed` и сколько ждать следующего.
fn current_frame(
    frames: &[(TextureHandle, Duration)],
    elapsed: Duration,
) -> (usize, Option<Duration>) {
    let total: Duration = frames.iter().map(|f| f.1).sum();
    if frames.len() < 2 || total.is_zero() {
        return (0, None);
    }
    let mut t = Duration::from_nanos((elapsed.as_nanos() % total.as_nanos()) as u64);
    for (i, (_, delay)) in frames.iter().enumerate() {
        if t < *delay {
            return (i, Some(*delay - t));
        }
        t -= *delay;
    }
    (0, Some(frames[0].1))
}

/// Рисует выделение; возвращает область, когда пользователь отпустил кнопку.
fn select_area(
    ctx: &egui::Context,
    response: &egui::Response,
    crop: &mut Crop,
    image: Rect,
    size: Vec2,
    painter: &egui::Painter,
) -> Option<copy::Area> {
    let shade = Color32::from_black_alpha(140);
    let to_part = |p: Pos2| ((p - image.min) / image.size()).clamp(Vec2::ZERO, Vec2::splat(1.0));
    let button = egui::PointerButton::Primary;
    if response.drag_started_by(button) {
        // Не текущее место курсора: до начала «перетаскивания» он уже успел сдвинуться.
        crop.from = ctx.input(|i| i.pointer.press_origin()).map(to_part);
    }
    let (Some(from), Some(pos)) = (crop.from, response.interact_pointer_pos()) else {
        crop.from = None;
        painter.rect_filled(image, 0.0, Color32::from_black_alpha(70));
        return None;
    };
    let part = Rect::from_two_pos(from.to_pos2(), to_part(pos).to_pos2());
    let area = copy::to_pixels(part, size);
    let on_screen = |p: Pos2| image.min + p.to_vec2() * image.size();
    let sel = Rect::from_min_max(on_screen(part.min), on_screen(part.max));
    for dark in [
        image.with_max_y(sel.min.y),
        image.with_min_y(sel.max.y),
        Rect::from_min_max(pos2(image.min.x, sel.min.y), pos2(sel.min.x, sel.max.y)),
        Rect::from_min_max(pos2(sel.max.x, sel.min.y), pos2(image.max.x, sel.max.y)),
    ] {
        painter.rect_filled(dark, 0.0, shade);
    }
    let line = egui::Stroke::new(1.5_f32, Color32::WHITE);
    painter.rect_stroke(sel, 0.0, line, egui::StrokeKind::Outside);
    if let Some([_, _, w, h]) = area {
        let at = sel.min + vec2(6.0, 6.0);
        let font = FontId::proportional(13.0);
        let galley = painter.layout_no_wrap(format!("{w} × {h}"), font, Color32::WHITE);
        let back = Rect::from_min_size(at, galley.size()).expand(3.0);
        painter.rect_filled(back, 3.0, Color32::from_black_alpha(170));
        painter.galley(at, galley, Color32::WHITE);
    }
    if response.drag_stopped_by(button) {
        crop.from = None;
        return area;
    }
    None
}

fn rotated_image(texture: &TextureHandle, rect: Rect, turns: u8) -> Shape {
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let uv = [pos2(0.0, 0.0), pos2(1.0, 0.0), pos2(1.0, 1.0), pos2(0.0, 1.0)];
    let mut mesh = Mesh::with_texture(texture.id());
    for (i, pos) in corners.into_iter().enumerate() {
        let uv: Pos2 = uv[(i + 4 - turns as usize) % 4];
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: Color32::WHITE });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    Shape::mesh(mesh)
}

/// Segoe UI знает больше письменностей, чем встроенный шрифт (имена файлов бывают любыми).
fn use_system_font(ctx: &egui::Context) {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    if let Ok(bytes) = std::fs::read(Path::new(&windir).join(r"Fonts\segoeui.ttf")) {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("segoe".into(), egui::FontData::from_owned(bytes).into());
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".into());
        ctx.set_fonts(fonts);
    }
}

fn main() -> eframe::Result {
    let arg = std::env::args_os().nth(1);
    match arg.as_ref().and_then(|a| a.to_str()) {
        Some("--install") => std::process::exit(register::install().is_err() as i32),
        Some("--uninstall") => std::process::exit(register::uninstall().is_err() as i32),
        _ => {}
    }
    let icon = image::load_from_memory(include_bytes!("../kadr.ico")).map(|i| i.into_rgba8());
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 800.0])
        .with_min_inner_size([360.0, 240.0])
        .with_drag_and_drop(true);
    if let Ok(i) = icon {
        let (width, height) = i.dimensions();
        viewport = viewport.with_icon(egui::IconData { rgba: i.into_raw(), width, height });
    }
    eframe::run_native(
        "Kadr",
        eframe::NativeOptions { viewport, centered: true, ..Default::default() },
        Box::new(move |cc| Ok(Box::new(Viewer::new(cc, arg.map(PathBuf::from))))),
    )
}
