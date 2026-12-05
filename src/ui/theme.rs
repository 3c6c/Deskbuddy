//! Theme tab: wallpaper grid, base toggle, palette strip. A click runs the engine
//! in-process; thumbnails decode on background threads so the grid stays responsive.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;
use rusqlite::Connection;

use crate::engine::{self, Colors};
use crate::tasks;
use crate::ui::backdrop::cover_uv;
use crate::ui::{card, color32, eyebrow, segmented};

/// A wallpaper tile: 16:10, the file name overlaid on a scrim at its foot.
const TILE: egui::Vec2 = egui::vec2(200.0, 125.0);
const GAP: f32 = 12.0;

type Decoded = (PathBuf, egui::ColorImage);
/// `(text, is_error)`: engine warnings in yellow, a failed apply in red.
type Status = Option<(String, bool)>;

pub struct ThemeTab {
    dir: PathBuf,
    walls: Vec<PathBuf>,
    thumbs: HashMap<PathBuf, egui::TextureHandle>,
    pending: Arc<Mutex<Vec<Decoded>>>,
    loading: Arc<Mutex<HashSet<PathBuf>>>,
    picked_dir: Arc<Mutex<Option<PathBuf>>>,
    result: Arc<Mutex<Option<Result<engine::Report, String>>>>,
    current: Option<PathBuf>,
    colors: Colors,
    light: bool,
    applying: Option<PathBuf>,
    just_applied: Option<Colors>,
    status: Status,
}

impl ThemeTab {
    pub fn new(db: &Connection) -> ThemeTab {
        let dir = wallpaper_dir(db);
        let light = match tasks::get_setting(db, "theme_base") {
            Some(base) => base == "light",
            // first run: the theme in effect was applied by thm, if at all
            None => engine::current().map(|(_, light)| light).unwrap_or(false),
        };
        ThemeTab {
            walls: scan(&dir),
            dir,
            thumbs: HashMap::new(),
            pending: Arc::new(Mutex::new(Vec::new())),
            loading: Arc::new(Mutex::new(HashSet::new())),
            picked_dir: Arc::new(Mutex::new(None)),
            result: Arc::new(Mutex::new(None)),
            current: engine::current().map(|(wp, _)| canonical(&wp)),
            colors: engine::current_colors().unwrap_or_default(),
            light,
            applying: None,
            just_applied: None,
            status: None,
        }
    }

    /// Draw the tab. Returns the palette of a theme that was just applied.
    pub fn show(&mut self, ui: &mut egui::Ui, db: &Connection, colors: (egui::Color32, egui::Color32)) -> Option<Colors> {
        let ctx = ui.ctx().clone();
        self.drain(&ctx, db);
        // the whole page scrolls: nothing is cut off when the window is tiled short
        egui::ScrollArea::vertical().id_salt("scroll-theme").auto_shrink([false, false]).show(ui, |ui| {
        card(ui, |ui| {
            // one header row: the theme's name, then base switch, Change… and Refresh
            ui.horizontal(|ui| {
                let name = self.current.as_deref().map(file_stem).unwrap_or_else(|| "No theme applied".into());
                eyebrow(ui, "Theme");
                let response = ui.label(egui::RichText::new(name).size(18.0).strong());
                response.on_hover_text(self.dir.display().to_string());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Refresh").clicked() {
                        self.rescan();
                    }
                    if ui.small_button("Change…").clicked() {
                        let (picked, ctx) = (self.picked_dir.clone(), ctx.clone());
                        std::thread::spawn(move || {
                            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                *picked.lock().unwrap() = Some(dir);
                            }
                            ctx.request_repaint();
                        });
                    }
                    if let Some(i) = segmented(ui, &["Dark", "Light"], usize::from(self.light)) {
                        if (i == 1) != self.light {
                            self.set_base(i == 1, db, &ctx);
                        }
                    }
                });
            });
            ui.add_space(4.0);
            self.strip(ui);
            let mut dismiss = false;
            if let Some((text, is_error)) = &self.status {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        for line in text.lines() {
                            ui.colored_label(if *is_error { colors.1 } else { colors.0 }, line);
                        }
                    });
                    dismiss = ui.add(egui::Button::new("Dismiss").frame(false)).clicked();
                });
            }
            if dismiss {
                self.status = None;
            }
        });
        ui.add_space(12.0);
        self.grid(ui);
        });
        self.just_applied.take()
    }

    /// Collect what the background threads finished since the last frame.
    fn drain(&mut self, ctx: &egui::Context, db: &Connection) {
        while let Some((path, image)) = self.pending.lock().unwrap().pop() {
            let texture = ctx.load_texture(format!("wall-{}", path.display()), image, egui::TextureOptions::default());
            self.thumbs.insert(path.clone(), texture);
            self.loading.lock().unwrap().remove(&path);
        }
        if let Some(result) = self.result.lock().unwrap().take() {
            match result {
                Ok(report) => {
                    self.current = engine::current().map(|(wp, _)| canonical(&wp));
                    self.colors = engine::current_colors().unwrap_or_default();
                    self.just_applied = Some(self.colors.clone());
                    self.status = (!report.warnings.is_empty()).then(|| (report.warnings.join("\n"), false));
                }
                Err(e) => self.status = Some((e, true)),
            }
            self.applying = None;
        }
        let picked = self.picked_dir.lock().unwrap().take();
        if let Some(dir) = picked {
            self.dir = dir.clone();
            if let Err(e) = tasks::set_setting(db, "wallpaper_dir", &dir.to_string_lossy()) {
                self.status = Some((e.to_string(), true));
            }
            self.rescan();
        }
    }

    fn rescan(&mut self) {
        self.walls = scan(&self.dir);
        self.current = engine::current().map(|(wp, _)| canonical(&wp));
    }

    /// Switching base re-applies the current wallpaper under the other one, like
    /// `thm set <current> --light`. Nothing to re-apply: only the setting is saved.
    fn set_base(&mut self, light: bool, db: &Connection, ctx: &egui::Context) {
        self.light = light;
        let _ = tasks::set_setting(db, "theme_base", if light { "light" } else { "dark" });
        if let Some(wp) = self.current.clone() {
            self.apply(ctx.clone(), wp);
        }
    }

    fn apply(&mut self, ctx: egui::Context, wp: PathBuf) {
        if self.applying.is_some() {
            return;
        }
        self.applying = Some(wp.clone());
        let result = self.result.clone();
        let light = self.light;
        std::thread::spawn(move || {
            let outcome = engine::apply(&wp, light);
            *result.lock().unwrap() = Some(outcome);
            ctx.request_repaint();
        });
    }

    fn strip(&self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for key in [
                "bg", "fg", "muted", "border", "surface", "accent", "on_accent", "accent_bright",
                "red", "yellow", "green", "cyan", "blue", "magenta",
            ] {
                if let Some(hex) = self.colors.get(key) {
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 9.0, color32(hex));
                    ui.painter().circle_stroke(rect.center(), 9.0, egui::Stroke::new(1.0_f32, ui.visuals().text_color().gamma_multiply(0.2)));
                    response.on_hover_text(format!("{key} · {hex}"));
                }
            }
        });
    }

    fn grid(&mut self, ui: &mut egui::Ui) {
        if self.walls.is_empty() {
            ui.centered_and_justified(|ui| ui.label(egui::RichText::new("No wallpapers in this folder. Pick another with Change….").weak()));
            return;
        }
        let walls = self.walls.clone(); // snapshot: the loop body mutates self
        let columns = (((ui.available_width() + GAP) / (TILE.x + GAP)).floor() as usize).max(1);
        for row in walls.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for path in row {
                    self.tile(ui, path.clone());
                }
            });
            ui.add_space(GAP);
        }
    }

    /// One wallpaper: cover-cropped thumbnail with the file name on a scrim at its foot;
    /// lifts on hover, carries the "Applied" badge when current, a spinner while applying.
    fn tile(&mut self, ui: &mut egui::Ui, path: PathBuf) {
        let ctx = ui.ctx().clone();
        self.request_thumb(&ctx, path.clone());
        let is_current = self.current.as_deref() == Some(path.as_path());
        let is_applying = self.applying.as_deref() == Some(path.as_path());
        let name = file_stem(&path);
        let (rect, response) = ui.allocate_exact_size(TILE, egui::Sense::click());
        let lift = ctx.animate_bool_with_time(response.id, response.hovered(), 0.12);
        let image = rect.expand(3.0 * lift);
        let v = ui.visuals().clone();
        match self.thumbs.get(&path) {
            Some(t) => egui::Image::from_texture(t)
                .uv(cover_uv(t.size_vec2(), TILE))
                .rounding(10.0)
                .tint(if is_applying { egui::Color32::from_gray(140) } else { egui::Color32::WHITE })
                .paint_at(ui, image),
            None => {
                ui.painter().rect_filled(image, 10.0, v.extreme_bg_color);
            }
        }
        let border = if is_current {
            egui::Stroke::new(2.0_f32, v.selection.bg_fill)
        } else {
            egui::Stroke::new(1.0_f32, v.text_color().gamma_multiply(0.1 + 0.3 * lift))
        };
        ui.painter().rect_stroke(image, 10.0, border);
        if is_current {
            let badge = egui::Rect::from_min_size(image.min + egui::vec2(8.0, 8.0), egui::vec2(62.0, 20.0));
            ui.painter().rect_filled(badge, 10.0, v.selection.bg_fill);
            ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, "Applied", egui::FontId::proportional(12.0), v.selection.stroke.color);
        }
        if is_applying {
            egui::Spinner::new().size(28.0).paint_at(ui, egui::Rect::from_center_size(image.center(), egui::Vec2::splat(28.0)));
        }
        // the name over a scrim at the tile's foot, elided to the tile's width
        let scrim_h = 26.0;
        let scrim = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - scrim_h), rect.right_bottom());
        ui.painter().rect_filled(scrim, 10.0, egui::Color32::from_black_alpha(130));
        let (font, ink) = (egui::FontId::proportional(12.0), egui::Color32::WHITE);
        let painter = ui.painter_at(rect);
        let mut shown = name.clone();
        while painter.layout_no_wrap(shown.clone(), font.clone(), ink).size().x > TILE.x - 16.0 && shown.chars().count() > 5 {
            shown = elide(&shown, shown.chars().count() - 1);
        }
        painter.text(egui::pos2(rect.left() + 8.0, scrim.center().y), egui::Align2::LEFT_CENTER, &shown, font, ink);
        // the full name only when the tile cut it: a tooltip always on covers the grid
        let response = if shown != name { response.on_hover_text(&name) } else { response };
        if response.clicked() {
            self.apply(ctx, path);
        }
    }

    fn request_thumb(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.thumbs.contains_key(&path) || self.loading.lock().unwrap().contains(&path) {
            return;
        }
        self.loading.lock().unwrap().insert(path.clone());
        let queue = self.pending.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let image = match image::open(&path) {
                // a failed decode becomes a dark placeholder, so the file stays clickable
                Ok(img) => {
                    let t = img.thumbnail(440, 248).to_rgb8();
                    egui::ColorImage::from_rgb([t.width() as usize, t.height() as usize], &t.into_raw())
                }
                Err(_) => egui::ColorImage::from_rgb([8, 8], &[40u8; 8 * 8 * 3]),
            };
            queue.lock().unwrap().push((path, image));
            ctx.request_repaint();
        });
    }
}

/// The folder to show: the saved one, else thm-picker's if it still exists, else the default.
fn wallpaper_dir(db: &Connection) -> PathBuf {
    if let Some(saved) = tasks::get_setting(db, "wallpaper_dir") {
        let saved = PathBuf::from(saved);
        if saved.is_dir() {
            return saved;
        }
    }
    read_picker_dir().filter(|d| d.is_dir()).unwrap_or_else(|| engine::state::home().join("Pictures/wallpapers"))
}

fn read_picker_dir() -> Option<PathBuf> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| engine::state::home().join(".config"));
    parse_picker_dir(&std::fs::read_to_string(base.join("thm").join("picker.toml")).ok()?)
}

/// The `dir = "…"` line of thm-picker's config.
fn parse_picker_dir(text: &str) -> Option<PathBuf> {
    let line = text.lines().find(|l| l.starts_with("dir = \""))?;
    Some(PathBuf::from(line.strip_prefix("dir = \"")?.strip_suffix('"')?))
}

/// Image files of `dir`, sorted by name, as canonical paths: the form the engine stores
/// in `current`, so the outline survives a symlinked folder.
fn scan(dir: &Path) -> Vec<PathBuf> {
    let mut walls = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let image = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| ["png", "jpg", "jpeg", "webp", "bmp"].contains(&e.to_ascii_lowercase().as_str()))
                .unwrap_or(false);
            if path.is_file() && image {
                walls.push(canonical(&path));
            }
        }
    }
    walls.sort_by_key(|p| p.file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default());
    walls
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// At most `max` characters, the last one an ellipsis when cut.
fn elide(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max - 1).chain(['…']).collect()
}

fn file_stem(path: &Path) -> String {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or("?").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("desk-buddy-theme-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn scan_lists_images_only_sorted_by_name() {
        let d = tmp();
        for name in ["b.png", "a.jpg", "c.txt", "d.webp", "e.PNG"] {
            std::fs::write(d.join(name), b"x").unwrap();
        }
        std::fs::create_dir(d.join("subdir.png")).unwrap();
        let names: Vec<String> = scan(&d).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["a.jpg", "b.png", "d.webp", "e.PNG"]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn long_names_are_cut_with_an_ellipsis() {
        assert_eq!(elide("short", 8), "short");
        assert_eq!(elide("exactly8", 8), "exactly8");
        assert_eq!(elide("much-too-long", 8), "much-to…");
    }

    #[test]
    fn the_picker_folder_comes_from_its_toml_line() {
        assert_eq!(parse_picker_dir("dir = \"/walls/main\"\n"), Some(PathBuf::from("/walls/main")));
        assert_eq!(parse_picker_dir("other = 1\n"), None);
    }
}
