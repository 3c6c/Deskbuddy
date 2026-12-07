//! Theme tab: preset cards, backdrop selector, and wallpaper grid (`thm`) with
//! bounded thumbnail workers, delayed skeletons, and background blur generation.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use rusqlite::Connection;

use crate::engine::{self, Colors};
use crate::tasks;
use crate::ui::backdrop::cover_uv;
use crate::ui::themes::{self, BackdropMode, ThemeId};
use crate::ui::{color32, focus_ring, fonts, icon, segmented, Icon, Palette};

const MAX_THUMB_WORKERS: usize = 2;
const SKELETON_DELAY: Duration = Duration::from_millis(300);
const BLUR_W: u32 = 96;
const BLUR_H: u32 = 60;
const BLUR_RADIUS: usize = 6;
const PRESET_MIN_W: f32 = 156.0;
const BACKDROP_MIN_W: f32 = 132.0;
const WALL_MIN_W: f32 = 176.0;
const GAP: f32 = 10.0;

const ALL_THEMES: [ThemeId; 5] = [
    ThemeId::SignalMatte,
    ThemeId::WarmIvory,
    ThemeId::CobaltNight,
    ThemeId::Terminal,
    ThemeId::WallpaperAuto,
];

const ALL_BACKDROPS: [BackdropMode; 4] = [
    BackdropMode::Solid,
    BackdropMode::Amoled,
    BackdropMode::AmbientBlue,
    BackdropMode::WallpaperBlur,
];

type Decoded = (PathBuf, egui::ColorImage);
type Status = Option<(String, bool)>;

/// Actions emitted by [`ThemeTab::show`] for the main shell to apply and persist.
#[derive(Clone, Debug, PartialEq)]
pub enum ThemeAction {
    SelectTheme(ThemeId),
    SelectBackdrop(BackdropMode),
    WallpaperApplied(Colors),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileVisual {
    Ready,
    Blank,
    Skeleton,
}

struct TileState<'a> {
    name: &'a str,
    is_current: bool,
    is_applying: bool,
    reduced_motion: bool,
}

/// Theme configuration tab: matte preset cards, backdrop selector, and wallpaper grid.
pub struct ThemeTab {
    dir: PathBuf,
    walls: Vec<PathBuf>,
    thumbs: HashMap<PathBuf, egui::TextureHandle>,
    queued: VecDeque<PathBuf>,
    in_flight: HashMap<PathBuf, Instant>,
    requested_at: HashMap<PathBuf, Instant>,
    pending_thumbs: Arc<Mutex<Vec<Decoded>>>,
    blur_tex: Option<(PathBuf, egui::TextureHandle)>,
    blur_requested_for: Option<PathBuf>,
    pending_blur: Arc<Mutex<Option<Decoded>>>,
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
    /// Creates a new theme tab initialized from persisted settings and current `thm` state.
    pub fn new(db: &Connection) -> ThemeTab {
        let dir = wallpaper_dir(db);
        let light = match tasks::get_setting(db, "theme_base") {
            Some(base) => base == "light",
            None => engine::current().map(|(_, light)| light).unwrap_or(false),
        };
        ThemeTab {
            walls: scan(&dir),
            dir,
            thumbs: HashMap::new(),
            queued: VecDeque::new(),
            in_flight: HashMap::new(),
            requested_at: HashMap::new(),
            pending_thumbs: Arc::new(Mutex::new(Vec::new())),
            blur_tex: None,
            blur_requested_for: None,
            pending_blur: Arc::new(Mutex::new(None)),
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

    /// Returns the cached downsampled blurred wallpaper texture when available.
    pub fn blur_texture(&self) -> Option<&egui::TextureHandle> {
        self.blur_tex.as_ref().map(|(_, tex)| tex)
    }

    /// Lazily loads the blurred wallpaper texture for the current wallpaper in the background.
    pub fn ensure_blur_loaded(&mut self, ctx: &egui::Context) {
        self.drain_blur(ctx);
        let Some(path) = self.current.clone() else {
            return;
        };
        if self.blur_requested_for.as_ref() == Some(&path) {
            return;
        }
        self.blur_requested_for = Some(path.clone());
        let pending = Arc::clone(&self.pending_blur);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Some(image) = build_blur_image(&path) {
                if let Ok(mut guard) = pending.lock() {
                    *guard = Some((path, image));
                }
                ctx.request_repaint();
            }
        });
    }

    /// Renders the Theme tab and returns any theme, backdrop, or wallpaper action triggered.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        palette: &Palette,
        active_theme: ThemeId,
        active_backdrop: BackdropMode,
        reduced_motion: bool,
    ) -> Option<ThemeAction> {
        let ctx = ui.ctx().clone();
        self.drain(&ctx, db);
        let mut action: Option<ThemeAction> = None;

        egui::ScrollArea::vertical()
            .id_salt("scroll-theme")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::none()
                    .inner_margin(egui::Margin {
                        left: 0.0,
                        right: 8.0,
                        top: 0.0,
                        bottom: 0.0,
                    })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if let Some(id) = self.render_theme_presets(ui, palette, active_theme) {
                            action = Some(ThemeAction::SelectTheme(id));
                        }
                        ui.add_space(16.0);
                        if let Some(mode) =
                            self.render_backdrop_section(ui, palette, active_backdrop)
                        {
                            action = Some(ThemeAction::SelectBackdrop(mode));
                        }
                        ui.add_space(16.0);
                        self.render_wallpaper_header(ui, db, palette);
                        ui.add_space(12.0);
                        self.grid(ui, palette, reduced_motion);
                    });
            });

        if let Some(colors) = self.just_applied.take() {
            return Some(ThemeAction::WallpaperApplied(colors));
        }
        action
    }

    fn render_theme_presets(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        active_theme: ThemeId,
    ) -> Option<ThemeId> {
        ui.label(fonts::kicker_job("COLOR THEME", p.muted));
        ui.add_space(8.0);
        let avail = ui.available_width().max(1.0);
        let cols = if avail >= 660.0 {
            ALL_THEMES.len()
        } else {
            (((avail + GAP) / (PRESET_MIN_W + GAP)).floor() as usize).clamp(1, 3)
        };
        let card_w = ((avail - GAP * (cols - 1) as f32) / cols as f32).max(1.0);
        let size = egui::vec2(card_w, 112.0);
        let mut clicked = None;

        for row in ALL_THEMES.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for &id in row {
                    if self.render_preset_card(ui, p, id, id == active_theme, size) {
                        clicked = Some(id);
                    }
                }
            });
            ui.add_space(GAP);
        }
        clicked
    }

    fn render_preset_card(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        id: ThemeId,
        selected: bool,
        size: egui::Vec2,
    ) -> bool {
        let preview = themes::preset(id, (!self.colors.is_empty()).then_some(&self.colors));
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let stroke = card_border(p, selected, response.hovered());
        ui.painter().rect_filled(rect, 8.0, p.surface);
        ui.painter().rect_stroke(rect, 8.0, stroke);
        if response.has_focus() {
            focus_ring(ui.painter(), rect, 8.0, p.accent);
        }

        let preview_rect = egui::Rect::from_min_max(
            rect.min + egui::vec2(8.0, 8.0),
            egui::pos2(rect.right() - 8.0, rect.bottom() - 32.0),
        );
        paint_mini_app_preview(ui.painter(), preview_rect, &preview);

        let footer_y = (rect.bottom() - 16.0).max(preview_rect.bottom() + 12.0);
        let ink = if selected { p.fg } else { p.text_secondary };
        ui.painter().text(
            egui::pos2(rect.left() + 10.0, footer_y),
            egui::Align2::LEFT_CENTER,
            id.label(),
            fonts::sans(600, 12.5),
            ink,
        );
        if selected {
            paint_check_badge(ui.painter(), egui::pos2(rect.right() - 16.0, footer_y), p);
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    fn render_backdrop_section(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        active_backdrop: BackdropMode,
    ) -> Option<BackdropMode> {
        ui.label(fonts::kicker_job("BACKDROP", p.muted));
        ui.add_space(8.0);
        let avail = ui.available_width().max(1.0);
        let cols = (((avail + GAP) / (BACKDROP_MIN_W + GAP)).floor() as usize)
            .clamp(1, ALL_BACKDROPS.len());
        let card_w = ((avail - GAP * (cols - 1) as f32) / cols as f32).max(1.0);
        let size = egui::vec2(card_w, 84.0);
        let mut clicked = None;

        for row in ALL_BACKDROPS.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for &mode in row {
                    if render_backdrop_card(ui, p, mode, mode == active_backdrop, size) {
                        clicked = Some(mode);
                    }
                }
            });
            ui.add_space(GAP);
        }
        clicked
    }

    fn render_wallpaper_header(&mut self, ui: &mut egui::Ui, db: &Connection, p: &Palette) {
        let ctx = ui.ctx().clone();
        let name = self
            .current
            .as_deref()
            .map(file_stem)
            .unwrap_or_else(|| "No theme applied".into());

        egui::Frame::none()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(8.0)
            .inner_margin(14.0)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(fonts::kicker_job("THM DESKTOP THEME", p.muted));
                ui.add_space(6.0);
                self.render_wallpaper_controls(ui, db, &ctx, p, &name);
                ui.add_space(8.0);
                self.strip(ui, p);
                self.render_status(ui, p);
            });
    }

    fn render_wallpaper_controls(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        ctx: &egui::Context,
        p: &Palette,
        name: &str,
    ) {
        let narrow = ui.available_width() < 460.0;
        if narrow {
            let label = ui.label(
                egui::RichText::new(name)
                    .font(fonts::sans(700, 16.0))
                    .color(p.fg),
            );
            label.on_hover_text(self.dir.display().to_string());
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                self.render_wallpaper_buttons(ui, db, ctx);
            });
        } else {
            ui.horizontal(|ui| {
                let label = ui.label(
                    egui::RichText::new(name)
                        .font(fonts::sans(700, 16.0))
                        .color(p.fg),
                );
                label.on_hover_text(self.dir.display().to_string());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.render_wallpaper_buttons(ui, db, ctx);
                });
            });
        }
    }

    fn render_wallpaper_buttons(
        &mut self,
        ui: &mut egui::Ui,
        db: &Connection,
        ctx: &egui::Context,
    ) {
        if ui.small_button("Refresh").clicked() {
            self.rescan();
        }
        if ui.small_button("Change…").clicked() {
            let picked = Arc::clone(&self.picked_dir);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    if let Ok(mut guard) = picked.lock() {
                        *guard = Some(dir);
                    }
                }
                ctx.request_repaint();
            });
        }
        if let Some(i) = segmented(ui, &["Dark", "Light"], usize::from(self.light)) {
            if (i == 1) != self.light {
                self.set_base(i == 1, db, ctx);
            }
        }
    }

    fn render_status(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut dismiss = false;
        if let Some((text, is_error)) = &self.status {
            ui.add_space(6.0);
            let color = if *is_error { p.red } else { p.yellow };
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    for line in text.lines() {
                        ui.colored_label(color, line);
                    }
                });
                dismiss = ui.add(egui::Button::new("Dismiss").frame(false)).clicked();
            });
        }
        if dismiss {
            self.status = None;
        }
    }

    fn drain(&mut self, ctx: &egui::Context, db: &Connection) {
        self.drain_thumbs(ctx);
        self.drain_blur(ctx);
        self.drain_apply_result();
        self.drain_picked_dir(db);
        self.dispatch_thumbs(ctx);
    }

    fn drain_thumbs(&mut self, ctx: &egui::Context) {
        let finished = if let Ok(mut guard) = self.pending_thumbs.lock() {
            std::mem::take(&mut *guard)
        } else {
            Vec::new()
        };
        for (path, image) in finished {
            let tex = ctx.load_texture(
                format!("wall-{}", path.display()),
                image,
                egui::TextureOptions::default(),
            );
            self.thumbs.insert(path.clone(), tex);
            self.in_flight.remove(&path);
            self.requested_at.remove(&path);
        }
    }

    fn drain_blur(&mut self, ctx: &egui::Context) {
        let decoded = self
            .pending_blur
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some((path, image)) = decoded {
            if self.current.as_ref() == Some(&path) {
                let tex = ctx.load_texture(
                    format!("wall-blur-{}", path.display()),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                self.blur_tex = Some((path, tex));
            }
        }
    }

    fn drain_apply_result(&mut self) {
        let outcome = self.result.lock().ok().and_then(|mut guard| guard.take());
        if let Some(result) = outcome {
            match result {
                Ok(report) => {
                    self.current = engine::current().map(|(wp, _)| canonical(&wp));
                    self.colors = engine::current_colors().unwrap_or_default();
                    self.just_applied = Some(self.colors.clone());
                    self.status =
                        (!report.warnings.is_empty()).then(|| (report.warnings.join("\n"), false));
                }
                Err(err) => self.status = Some((err, true)),
            }
            self.applying = None;
        }
    }

    fn drain_picked_dir(&mut self, db: &Connection) {
        let picked = self
            .picked_dir
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(dir) = picked {
            self.dir = dir.clone();
            if let Err(err) = tasks::set_setting(db, "wallpaper_dir", &dir.to_string_lossy()) {
                self.status = Some((err.to_string(), true));
            }
            self.rescan();
        }
    }

    fn rescan(&mut self) {
        self.walls = scan(&self.dir);
        self.queued.clear();
        self.current = engine::current().map(|(wp, _)| canonical(&wp));
    }

    fn set_base(&mut self, light: bool, db: &Connection, ctx: &egui::Context) {
        self.light = light;
        if let Err(err) = tasks::set_setting(db, "theme_base", if light { "light" } else { "dark" })
        {
            self.status = Some((err.to_string(), true));
        }
        if let Some(wp) = self.current.clone() {
            self.apply(ctx.clone(), wp);
        }
    }

    fn apply(&mut self, ctx: egui::Context, wp: PathBuf) {
        if self.applying.is_some() {
            return;
        }
        self.applying = Some(wp.clone());
        let result = Arc::clone(&self.result);
        let light = self.light;
        std::thread::spawn(move || {
            let outcome = engine::apply(&wp, light);
            if let Ok(mut guard) = result.lock() {
                *guard = Some(outcome);
            }
            ctx.request_repaint();
        });
    }

    fn strip(&self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal_wrapped(|ui| {
            for key in [
                "bg",
                "fg",
                "muted",
                "border",
                "surface",
                "accent",
                "on_accent",
                "accent_bright",
                "red",
                "yellow",
                "green",
                "cyan",
                "blue",
                "magenta",
            ] {
                if let Some(hex) = self.colors.get(key) {
                    let (rect, response) =
                        ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 9.0, color32(hex));
                    ui.painter().circle_stroke(
                        rect.center(),
                        9.0,
                        egui::Stroke::new(1.0_f32, p.border),
                    );
                    response.on_hover_text(format!("{key} · {hex}"));
                }
            }
        });
    }

    fn grid(&mut self, ui: &mut egui::Ui, p: &Palette, reduced_motion: bool) {
        if self.walls.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new("No wallpapers in this folder. Pick another with Change….")
                        .font(fonts::sans(400, 13.0))
                        .color(p.muted),
                );
            });
            return;
        }
        let walls = self.walls.clone();
        let avail = ui.available_width().max(1.0);
        let columns = (((avail + GAP) / (WALL_MIN_W + GAP)).floor() as usize).max(1);
        let tile_w = ((avail - GAP * (columns - 1) as f32) / columns as f32).min(240.0);
        let tile_size = egui::vec2(tile_w, (tile_w * 10.0 / 16.0).round());

        for row in walls.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for path in row {
                    self.tile(ui, path.clone(), p, tile_size, reduced_motion);
                }
            });
            ui.add_space(GAP);
        }
    }

    fn tile(
        &mut self,
        ui: &mut egui::Ui,
        path: PathBuf,
        p: &Palette,
        tile_size: egui::Vec2,
        reduced_motion: bool,
    ) {
        let ctx = ui.ctx().clone();
        self.enqueue_thumb(&ctx, path.clone());
        let is_current = self.current.as_deref() == Some(path.as_path());
        let is_applying = self.applying.as_deref() == Some(path.as_path());
        let name = file_stem(&path);
        let (rect, response) = ui.allocate_exact_size(tile_size, egui::Sense::click());
        let lift = if reduced_motion {
            0.0
        } else {
            ctx.animate_bool_with_time(response.id, response.hovered(), 0.12)
        };
        let image_rect = rect.expand(2.5 * lift);
        let state = TileState {
            name: &name,
            is_current,
            is_applying,
            reduced_motion,
        };
        self.paint_tile_body(ui, &path, p, image_rect, tile_size, &state);
        let response = paint_tile_chrome(ui, p, rect, image_rect, &state, response);
        if response.clicked() {
            self.apply(ctx, path);
        }
    }

    fn paint_tile_body(
        &self,
        ui: &mut egui::Ui,
        path: &Path,
        p: &Palette,
        image_rect: egui::Rect,
        tile_size: egui::Vec2,
        state: &TileState<'_>,
    ) {
        match self.tile_visual(path, Instant::now()) {
            TileVisual::Ready => {
                if let Some(tex) = self.thumbs.get(path) {
                    let tint = if state.is_applying {
                        egui::Color32::from_gray(140)
                    } else {
                        egui::Color32::WHITE
                    };
                    egui::Image::from_texture(tex)
                        .uv(cover_uv(tex.size_vec2(), tile_size))
                        .rounding(8.0)
                        .tint(tint)
                        .paint_at(ui, image_rect);
                }
            }
            TileVisual::Blank => {
                ui.painter().rect_filled(image_rect, 8.0, p.surface);
                let elapsed = self
                    .requested_at
                    .get(path)
                    .map(|t| t.elapsed())
                    .unwrap_or_default();
                let wait = SKELETON_DELAY
                    .saturating_sub(elapsed)
                    .max(Duration::from_millis(50));
                ui.ctx().request_repaint_after(wait);
            }
            TileVisual::Skeleton => {
                paint_skeleton_tile(ui, p, image_rect, state.reduced_motion);
            }
        }
    }

    fn tile_visual(&self, path: &Path, now: Instant) -> TileVisual {
        if self.thumbs.contains_key(path) {
            return TileVisual::Ready;
        }
        let elapsed = self
            .requested_at
            .get(path)
            .map(|started| now.saturating_duration_since(*started))
            .unwrap_or_default();
        if elapsed >= SKELETON_DELAY {
            TileVisual::Skeleton
        } else {
            TileVisual::Blank
        }
    }

    fn enqueue_thumb(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.thumbs.contains_key(&path)
            || self.in_flight.contains_key(&path)
            || self.queued.iter().any(|p| p == &path)
        {
            return;
        }
        self.requested_at
            .entry(path.clone())
            .or_insert_with(Instant::now);
        self.queued.push_back(path);
        self.dispatch_thumbs(ctx);
    }

    fn dispatch_thumbs(&mut self, ctx: &egui::Context) {
        let queue = Arc::clone(&self.pending_thumbs);
        let ctx_clone = ctx.clone();
        self.dispatch_thumbs_with(|path| {
            let queue = Arc::clone(&queue);
            let ctx = ctx_clone.clone();
            std::thread::spawn(move || {
                let image = decode_thumb_image(&path);
                if let Ok(mut guard) = queue.lock() {
                    guard.push((path, image));
                }
                ctx.request_repaint();
            });
        });
    }

    fn dispatch_thumbs_with(&mut self, mut spawn: impl FnMut(PathBuf)) {
        while self.in_flight.len() < MAX_THUMB_WORKERS {
            let Some(path) = self.queued.pop_front() else {
                break;
            };
            if self.thumbs.contains_key(&path) || self.in_flight.contains_key(&path) {
                continue;
            }
            self.in_flight.insert(path.clone(), Instant::now());
            spawn(path);
        }
    }
}

/// Applies a separable horizontal and vertical box blur to an RGBA8 pixel buffer.
#[must_use]
pub fn box_blur_rgba(width: usize, height: usize, pixels: &[u8], radius: usize) -> Vec<u8> {
    let expected = width.saturating_mul(height).saturating_mul(4);
    if width == 0 || height == 0 || expected == 0 || pixels.len() < expected {
        return pixels.to_vec();
    }
    if radius == 0 {
        return pixels[..expected].to_vec();
    }
    let horiz = blur_horizontal(width, height, &pixels[..expected], radius);
    blur_vertical(width, height, &horiz, radius)
}

fn blur_horizontal(width: usize, height: usize, pixels: &[u8], radius: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        let row = y * width * 4;
        for x in 0..width {
            let x0 = x.saturating_sub(radius);
            let x1 = (x + radius).min(width - 1);
            let count = (x1 - x0 + 1) as u32;
            let mut sum = [0u32; 4];
            for xi in x0..=x1 {
                let idx = row + xi * 4;
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += u32::from(pixels[idx + c]);
                }
            }
            let dst = row + x * 4;
            for (c, s) in sum.iter().enumerate() {
                out[dst + c] = ((s + count / 2) / count) as u8;
            }
        }
    }
    out
}

fn blur_vertical(width: usize, height: usize, pixels: &[u8], radius: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        let y0 = y.saturating_sub(radius);
        let y1 = (y + radius).min(height - 1);
        let count = (y1 - y0 + 1) as u32;
        for x in 0..width {
            let mut sum = [0u32; 4];
            for yi in y0..=y1 {
                let idx = (yi * width + x) * 4;
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += u32::from(pixels[idx + c]);
                }
            }
            let dst = (y * width + x) * 4;
            for (c, s) in sum.iter().enumerate() {
                out[dst + c] = ((s + count / 2) / count) as u8;
            }
        }
    }
    out
}

fn build_blur_image(path: &Path) -> Option<egui::ColorImage> {
    let img = image::open(path).ok()?;
    let rgba = img.thumbnail(BLUR_W, BLUR_H).to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    let blurred = box_blur_rgba(w, h, rgba.as_raw(), BLUR_RADIUS);
    Some(egui::ColorImage::from_rgba_unmultiplied([w, h], &blurred))
}

fn decode_thumb_image(path: &Path) -> egui::ColorImage {
    match image::open(path) {
        Ok(img) => {
            let t = img.thumbnail(440, 248).to_rgb8();
            egui::ColorImage::from_rgb([t.width() as usize, t.height() as usize], &t.into_raw())
        }
        Err(_) => egui::ColorImage::from_rgb([8, 8], &[40u8; 8 * 8 * 3]),
    }
}

fn card_border(p: &Palette, selected: bool, hovered: bool) -> egui::Stroke {
    if selected {
        egui::Stroke::new(2.0_f32, p.accent)
    } else if hovered {
        egui::Stroke::new(1.0_f32, p.accent.gamma_multiply(0.6))
    } else {
        egui::Stroke::new(1.0_f32, p.border)
    }
}

fn paint_check_badge(painter: &egui::Painter, center: egui::Pos2, p: &Palette) {
    painter.circle_filled(center, 8.0, p.accent);
    icon(painter, center, Icon::Check, p.on_accent, 0.72);
}

fn paint_mini_app_preview(painter: &egui::Painter, rect: egui::Rect, preview: &Palette) {
    painter.rect_filled(rect, 5.0, preview.bg);
    painter.rect_stroke(rect, 5.0, egui::Stroke::new(1.0_f32, preview.border));

    let side_w = (rect.width() * 0.27).round();
    let side_rect = egui::Rect::from_min_max(
        rect.min + egui::vec2(1.0, 1.0),
        egui::pos2(rect.left() + side_w, rect.bottom() - 1.0),
    );
    painter.rect_filled(
        side_rect,
        egui::Rounding {
            nw: 4.0,
            sw: 4.0,
            ne: 0.0,
            se: 0.0,
        },
        preview.sidebar,
    );
    painter.line_segment(
        [
            egui::pos2(side_rect.right(), side_rect.top()),
            egui::pos2(side_rect.right(), side_rect.bottom()),
        ],
        egui::Stroke::new(1.0_f32, preview.border_subtle),
    );

    let buddy_rect =
        egui::Rect::from_min_size(side_rect.min + egui::vec2(6.0, 6.0), egui::vec2(10.0, 10.0));
    painter.rect_filled(buddy_rect, 2.5, preview.accent);
    for dx in [3.2, 6.8] {
        painter.circle_filled(buddy_rect.min + egui::vec2(dx, 4.5), 0.9, preview.on_accent);
    }
    for (idx, frac) in [(0, 0.65), (1, 0.5)] {
        let y = buddy_rect.bottom() + 6.0 + idx as f32 * 6.0;
        let line_w = (side_rect.width() - 12.0) * frac;
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(side_rect.left() + 6.0, y),
                egui::vec2(line_w.max(4.0), 2.5),
            ),
            1.0,
            preview.muted.gamma_multiply(0.55),
        );
    }

    let card_rect = egui::Rect::from_min_max(
        egui::pos2(side_rect.right() + 6.0, rect.top() + 6.0),
        rect.max - egui::vec2(6.0, 6.0),
    );
    painter.rect_filled(card_rect, 4.0, preview.surface);
    painter.rect_stroke(
        card_rect,
        4.0,
        egui::Stroke::new(1.0_f32, preview.border_subtle),
    );

    let inner_w = (card_rect.width() - 12.0).max(8.0);
    let title_bar = egui::Rect::from_min_size(
        card_rect.min + egui::vec2(6.0, 7.0),
        egui::vec2(inner_w * 0.48, 3.0),
    );
    painter.rect_filled(title_bar, 1.5, preview.fg.gamma_multiply(0.75));
    paint_mini_bar(
        painter,
        card_rect.min + egui::vec2(6.0, 16.0),
        inner_w,
        0.7,
        preview.elevated,
        preview.accent,
    );
    paint_mini_bar(
        painter,
        card_rect.min + egui::vec2(6.0, 26.0),
        inner_w,
        0.45,
        preview.elevated,
        preview.green,
    );
}

fn paint_mini_bar(
    painter: &egui::Painter,
    pos: egui::Pos2,
    width: f32,
    ratio: f32,
    track: egui::Color32,
    fill: egui::Color32,
) {
    let track_rect = egui::Rect::from_min_size(pos, egui::vec2(width, 4.5));
    painter.rect_filled(track_rect, 2.0, track);
    let fill_rect = egui::Rect::from_min_size(pos, egui::vec2((width * ratio).max(3.0), 4.5));
    painter.rect_filled(fill_rect, 2.0, fill);
}

fn render_backdrop_card(
    ui: &mut egui::Ui,
    p: &Palette,
    mode: BackdropMode,
    selected: bool,
    size: egui::Vec2,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    ui.painter().rect_filled(rect, 8.0, p.surface);
    ui.painter()
        .rect_stroke(rect, 8.0, card_border(p, selected, response.hovered()));
    if response.has_focus() {
        focus_ring(ui.painter(), rect, 8.0, p.accent);
    }

    let swatch = egui::Rect::from_min_max(
        rect.min + egui::vec2(8.0, 8.0),
        egui::pos2(rect.right() - 8.0, rect.bottom() - 28.0),
    );
    paint_backdrop_swatch(ui.painter(), swatch, p, mode);

    let footer_y = rect.bottom() - 14.0;
    let ink = if selected { p.fg } else { p.text_secondary };
    ui.painter().text(
        egui::pos2(rect.left() + 10.0, footer_y),
        egui::Align2::LEFT_CENTER,
        mode.label(),
        fonts::sans(600, 12.0),
        ink,
    );
    if selected {
        paint_check_badge(ui.painter(), egui::pos2(rect.right() - 15.0, footer_y), p);
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn paint_backdrop_swatch(
    painter: &egui::Painter,
    rect: egui::Rect,
    p: &Palette,
    mode: BackdropMode,
) {
    let base = match mode {
        BackdropMode::Solid => p.bg,
        BackdropMode::Amoled => {
            if p.light {
                egui::Color32::from_rgb(0xEF, 0xEC, 0xE3)
            } else {
                egui::Color32::BLACK
            }
        }
        BackdropMode::AmbientBlue => {
            if p.light {
                egui::Color32::from_rgb(0xE8, 0xED, 0xF5)
            } else {
                egui::Color32::from_rgb(0x0E, 0x14, 0x1D)
            }
        }
        BackdropMode::WallpaperBlur => p.bg,
    };
    painter.rect_filled(rect, 5.0, base);
    if mode == BackdropMode::WallpaperBlur {
        let clip = painter.with_clip_rect(rect);
        for (idx, color) in [
            p.accent.gamma_multiply(0.28),
            p.blue.gamma_multiply(0.26),
            p.green.gamma_multiply(0.20),
        ]
        .into_iter()
        .enumerate()
        {
            let shift = (idx as f32 - 1.0) * (rect.width() * 0.24);
            let p1 = egui::pos2(rect.left() + shift, rect.bottom());
            let p2 = egui::pos2(rect.center().x + shift + 16.0, rect.top());
            clip.line_segment([p1, p2], egui::Stroke::new(14.0_f32, color));
        }
        clip.rect_filled(
            rect,
            5.0,
            egui::Color32::from_rgba_unmultiplied(p.bg.r(), p.bg.g(), p.bg.b(), 145),
        );
    }
    painter.rect_stroke(rect, 5.0, egui::Stroke::new(1.0_f32, p.border_subtle));
    let mini = egui::Rect::from_center_size(rect.center(), egui::vec2(rect.width() * 0.44, 18.0));
    painter.rect_filled(mini, 3.0, p.surface);
    painter.rect_stroke(mini, 3.0, egui::Stroke::new(1.0_f32, p.border));
}

fn paint_skeleton_tile(ui: &mut egui::Ui, p: &Palette, rect: egui::Rect, reduced_motion: bool) {
    let fill = if reduced_motion {
        p.elevated
    } else {
        let t = ui.input(|i| i.time);
        let phase = ((t * 2.4).sin() as f32 + 1.0) * 0.5;
        ui.ctx().request_repaint_after(Duration::from_millis(100));
        p.elevated.lerp_to_gamma(p.border, phase * 0.35)
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    ui.painter()
        .rect_stroke(rect, 8.0, egui::Stroke::new(1.0_f32, p.border_subtle));
    let bar_fill = p.border.gamma_multiply(0.65);
    let w = (rect.width() - 28.0).max(20.0);
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min + egui::vec2(14.0, 18.0), egui::vec2(w * 0.65, 8.0)),
        4.0,
        bar_fill,
    );
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min + egui::vec2(14.0, 34.0), egui::vec2(w * 0.42, 8.0)),
        4.0,
        bar_fill,
    );
}

fn paint_tile_chrome(
    ui: &mut egui::Ui,
    p: &Palette,
    rect: egui::Rect,
    image_rect: egui::Rect,
    state: &TileState<'_>,
    response: egui::Response,
) -> egui::Response {
    let border = if state.is_current {
        egui::Stroke::new(2.0_f32, p.accent)
    } else if response.hovered() {
        egui::Stroke::new(1.0_f32, p.accent.gamma_multiply(0.6))
    } else {
        egui::Stroke::new(1.0_f32, p.border)
    };
    ui.painter().rect_stroke(image_rect, 8.0, border);
    if response.has_focus() {
        focus_ring(ui.painter(), image_rect, 8.0, p.accent);
    }
    if state.is_current {
        let badge = egui::Rect::from_min_size(
            image_rect.min + egui::vec2(8.0, 8.0),
            egui::vec2(62.0, 20.0),
        );
        ui.painter().rect_filled(badge, 6.0, p.accent);
        ui.painter().text(
            badge.center(),
            egui::Align2::CENTER_CENTER,
            "Applied",
            fonts::sans(600, 11.5),
            p.on_accent,
        );
    }
    if state.is_applying {
        egui::Spinner::new().size(28.0).paint_at(
            ui,
            egui::Rect::from_center_size(image_rect.center(), egui::Vec2::splat(28.0)),
        );
    }
    let scrim_h = 26.0;
    let scrim = egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - scrim_h),
        rect.right_bottom(),
    );
    ui.painter().rect_filled(
        scrim,
        egui::Rounding {
            nw: 0.0,
            ne: 0.0,
            sw: 8.0,
            se: 8.0,
        },
        egui::Color32::from_black_alpha(150),
    );
    let (font, ink) = (fonts::sans(500, 12.0), egui::Color32::WHITE);
    let painter = ui.painter_at(rect);
    let mut shown = state.name.to_owned();
    while painter
        .layout_no_wrap(shown.clone(), font.clone(), ink)
        .size()
        .x
        > rect.width() - 16.0
        && shown.chars().count() > 5
    {
        shown = elide(&shown, shown.chars().count() - 1);
    }
    painter.text(
        egui::pos2(rect.left() + 8.0, scrim.center().y),
        egui::Align2::LEFT_CENTER,
        &shown,
        font,
        ink,
    );
    if shown != state.name {
        response.on_hover_text(state.name)
    } else {
        response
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
    read_picker_dir()
        .filter(|d| d.is_dir())
        .unwrap_or_else(|| engine::state::home().join("Pictures/wallpapers"))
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
    Some(PathBuf::from(
        line.strip_prefix("dir = \"")?.strip_suffix('"')?,
    ))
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
                .map(|e| {
                    ["png", "jpg", "jpeg", "webp", "bmp"].contains(&e.to_ascii_lowercase().as_str())
                })
                .unwrap_or(false);
            if path.is_file() && image {
                walls.push(canonical(&path));
            }
        }
    }
    walls.sort_by_key(|p| {
        p.file_name()
            .map(|f| f.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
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
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("?")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "desk-buddy-theme-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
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
        let names: Vec<String> = scan(&d)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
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
        assert_eq!(
            parse_picker_dir("dir = \"/walls/main\"\n"),
            Some(PathBuf::from("/walls/main"))
        );
        assert_eq!(parse_picker_dir("other = 1\n"), None);
    }

    #[test]
    fn mini_app_preview_cards_and_backdrops_fit_640x440_and_960x600() {
        let db = tasks::open_in_memory().unwrap();
        let mut tab = ThemeTab::new(&db);
        tab.walls.clear();
        let p = crate::ui::themes::preset(ThemeId::SignalMatte, None);

        for (w, h) in [(640.0_f32, 440.0_f32), (960.0, 600.0)] {
            let ctx = egui::Context::default();
            crate::ui::apply_style(&ctx);
            crate::ui::apply_palette(&ctx, &p);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w, h),
                )),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let action = tab.show(
                        ui,
                        &db,
                        &p,
                        ThemeId::SignalMatte,
                        BackdropMode::Solid,
                        false,
                    );
                    assert!(action.is_none());
                });
            });

            let mut texts = Vec::new();
            for clipped in &out.shapes {
                let shape_rect = clipped.shape.visual_bounding_rect();
                assert!(
                    shape_rect.left() >= -0.5 && shape_rect.right() <= w + 0.5,
                    "shape overflowed horizontally at {w}x{h}: {shape_rect:?}"
                );
                if let egui::Shape::Text(t) = &clipped.shape {
                    texts.push(t.galley.text().to_owned());
                }
            }
            for id in ALL_THEMES {
                assert!(
                    texts.iter().any(|s| s == id.label()),
                    "missing theme label {} at {w}x{h}",
                    id.label()
                );
            }
            for mode in ALL_BACKDROPS {
                assert!(
                    texts.iter().any(|s| s == mode.label()),
                    "missing backdrop label {} at {w}x{h}",
                    mode.label()
                );
            }
        }
    }

    #[test]
    fn skeleton_shows_only_after_300ms_and_worker_limit_caps_in_flight_at_two() {
        let db = tasks::open_in_memory().unwrap();
        let mut tab = ThemeTab::new(&db);
        let paths: Vec<PathBuf> = (0..5)
            .map(|i| PathBuf::from(format!("/nonexistent/wall-{i}.png")))
            .collect();

        for path in &paths {
            tab.queued.push_back(path.clone());
            tab.requested_at.insert(path.clone(), Instant::now());
        }
        let mut spawned = Vec::new();
        tab.dispatch_thumbs_with(|p| spawned.push(p));
        assert_eq!(tab.in_flight.len(), 2);
        assert_eq!(spawned.len(), 2);
        assert_eq!(tab.queued.len(), 3);

        // Completing one in-flight item allows exactly one more to start (still capped at 2).
        let done = spawned[0].clone();
        tab.in_flight.remove(&done);
        tab.dispatch_thumbs_with(|p| spawned.push(p));
        assert_eq!(tab.in_flight.len(), 2);
        assert_eq!(spawned.len(), 3);
        assert_eq!(tab.queued.len(), 2);

        // Under 300ms -> Blank; >= 300ms -> Skeleton.
        let now = Instant::now();
        let fresh = &paths[3];
        let stale = &paths[4];
        tab.requested_at
            .insert(fresh.clone(), now - Duration::from_millis(120));
        tab.requested_at
            .insert(stale.clone(), now - Duration::from_millis(350));
        assert_eq!(tab.tile_visual(fresh, now), TileVisual::Blank);
        assert_eq!(tab.tile_visual(stale, now), TileVisual::Skeleton);
    }

    #[test]
    fn box_blur_rgba_preserves_dimensions_and_smooths_impulse() {
        let (w, h) = (16_usize, 12_usize);
        let mut pixels = vec![0u8; w * h * 4];
        let center = (6 * w + 8) * 4;
        pixels[center] = 255;
        pixels[center + 1] = 255;
        pixels[center + 2] = 255;
        pixels[center + 3] = 255;

        let blurred = box_blur_rgba(w, h, &pixels, 2);
        assert_eq!(blurred.len(), pixels.len());
        assert!(blurred[center] > 0 && blurred[center] < 255);
        let neighbor = (6 * w + 9) * 4;
        assert!(blurred[neighbor] > 0);
        assert_eq!(box_blur_rgba(w, h, &pixels, 0), pixels);
    }

    #[test]
    fn five_preset_cards_fit_on_one_row_at_960x600_and_wrap_at_640x440() {
        let db = tasks::open_in_memory().unwrap();
        let mut tab = ThemeTab::new(&db);
        tab.walls.clear();
        let p = crate::ui::themes::preset(ThemeId::SignalMatte, None);

        let mut run_at = |panel_w: f32, panel_h: f32| -> Vec<(String, f32)> {
            let ctx = egui::Context::default();
            crate::ui::apply_style(&ctx);
            crate::ui::apply_palette(&ctx, &p);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(panel_w, panel_h),
                )),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().inner_margin(16.0))
                    .show(ctx, |ui| {
                        tab.show(
                            ui,
                            &db,
                            &p,
                            ThemeId::SignalMatte,
                            BackdropMode::Solid,
                            false,
                        );
                    });
            });
            out.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos.y)),
                    _ => None,
                })
                .collect()
        };

        // 960x600 with 208px sidebar leaves 752px for CentralPanel (>= 660px inner width).
        let wide_ys: Vec<f32> = {
            let texts = run_at(752.0, 600.0);
            ALL_THEMES
                .iter()
                .map(|id| texts.iter().find(|(s, _)| s == id.label()).unwrap().1)
                .collect()
        };
        for &y in &wide_ys {
            assert!(
                (y - wide_ys[0]).abs() < 1.0,
                "expected single row: {wide_ys:?}"
            );
        }

        // 640x440 with 62px compact sidebar leaves 578px for CentralPanel (< 660px inner width).
        let narrow_ys: Vec<f32> = {
            let texts = run_at(578.0, 440.0);
            ALL_THEMES
                .iter()
                .map(|id| texts.iter().find(|(s, _)| s == id.label()).unwrap().1)
                .collect()
        };
        assert!(
            (narrow_ys[4] - narrow_ys[0]).abs() > 20.0,
            "expected wrap to second row at 640x440: {narrow_ys:?}"
        );
    }
}
