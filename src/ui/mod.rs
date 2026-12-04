//! The three tabs, the mapping from the engine's palette onto egui, and the shared look:
//! style pass, glass cards, buttons, segmented switches and painted icons.

pub mod backdrop;
pub mod pomodoro;
pub mod stats;
pub mod tasks;
pub mod theme;

use eframe::egui;

use crate::engine;

/// "#rrggbb" from the palette as an egui colour.
pub fn color32(s: &str) -> egui::Color32 {
    let (r, g, b) = engine::color::hex(s);
    let byte = |v: f64| (v * 255.0).round() as u8;
    egui::Color32::from_rgb(byte(r), byte(g), byte(b))
}

/// The colours the window takes from the palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Whether the base is light, i.e. which stock visuals to start from.
    pub light: bool,
    pub bg: egui::Color32,
    pub fg: egui::Color32,
    pub muted: egui::Color32,
    pub border: egui::Color32,
    pub surface: egui::Color32,
    pub accent: egui::Color32,
    pub on_accent: egui::Color32,
    pub green: egui::Color32,
    pub blue: egui::Color32,
    pub yellow: egui::Color32,
    pub red: egui::Color32,
}

impl Palette {
    /// None when the map lacks any of the colours.
    pub fn from_colors(c: &engine::Colors) -> Option<Palette> {
        let get = |k: &str| c.get(k).map(|s| color32(s));
        Some(Palette {
            light: engine::color::lum(engine::color::hex(c.get("bg")?)) > 0.5,
            bg: get("bg")?,
            fg: get("fg")?,
            muted: get("muted")?,
            border: get("border")?,
            surface: get("surface")?,
            accent: get("accent")?,
            on_accent: get("on_accent")?,
            green: get("green")?,
            blue: get("blue")?,
            yellow: get("yellow")?,
            red: get("red")?,
        })
    }
}

/// Dress the window in the palette it applies: a theme manager that stays grey while it
/// repaints the desktop reads as broken. Called at startup and after each apply.
pub fn apply_palette(ctx: &egui::Context, p: &Palette) {
    let mut v = if p.light { egui::Visuals::light() } else { egui::Visuals::dark() };
    // panels are see-through: the backdrop and the glass cards carry the background
    v.panel_fill = egui::Color32::TRANSPARENT;
    // dialogs, popups and the cards' base: opaque theme background
    v.window_fill = p.bg;
    v.window_rounding = egui::Rounding::same(12.0);
    v.extreme_bg_color = p.surface;
    v.faint_bg_color = p.border;
    v.code_bg_color = p.surface;
    v.hyperlink_color = p.accent;
    v.override_text_color = Some(p.fg);
    v.selection.bg_fill = p.accent;
    v.selection.stroke = egui::Stroke::new(1.0_f32, p.on_accent);
    v.window_stroke = egui::Stroke::new(1.0_f32, p.border);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.fg_stroke.color = p.fg;
        w.bg_stroke.color = p.border;
    }
    v.widgets.noninteractive.weak_bg_fill = p.bg;
    v.widgets.noninteractive.bg_fill = p.bg;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.weak_bg_fill = p.surface;
        w.bg_fill = p.surface;
    }
    v.widgets.hovered.weak_bg_fill = p.surface.lerp_to_gamma(p.accent, 0.25);
    v.widgets.active.weak_bg_fill = p.surface.lerp_to_gamma(p.accent, 0.4);
    v.widgets.hovered.bg_stroke.color = p.accent;
    v.widgets.active.bg_stroke.color = p.accent;
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.rounding = egui::Rounding::same(8.0);
    }
    // both themes, so nothing flips back to the stock palette
    ctx.all_styles_mut(|s| s.visuals = v.clone());
}

/// Type sizes and spacing, palette or not. Called once at startup.
pub fn apply_style(ctx: &egui::Context) {
    use egui::{FontFamily::Proportional, FontId, TextStyle};
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(22.0, Proportional)),
            (TextStyle::Body, FontId::new(14.0, Proportional)),
            (TextStyle::Button, FontId::new(14.0, Proportional)),
            (TextStyle::Small, FontId::new(12.0, Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, egui::FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
    });
}

/// A glass card: the theme background, mostly opaque, over the blurred backdrop.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let v = ui.visuals();
    egui::Frame::none()
        .fill(v.window_fill.gamma_multiply(0.78))
        .stroke(egui::Stroke::new(1.0_f32, v.text_color().gamma_multiply(0.1)))
        .rounding(12.0)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The accent-filled button for a screen's main action.
pub fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let v = ui.visuals();
    let (fill, on) = (v.selection.bg_fill, v.selection.stroke.color);
    ui.add(egui::Button::new(egui::RichText::new(text).size(16.0).color(on)).fill(fill).min_size(egui::vec2(120.0, 36.0)))
}

/// Joined toggle buttons; the selected one is accent-filled. Returns the clicked index.
pub fn segmented(ui: &mut egui::Ui, options: &[&str], selected: usize) -> Option<usize> {
    let on = ui.visuals().selection.stroke.color;
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (i, label) in options.iter().enumerate() {
            let text = if i == selected { egui::RichText::new(*label).color(on) } else { egui::RichText::new(*label) };
            if ui.add(egui::Button::new(text).selected(i == selected).min_size(egui::vec2(0.0, 28.0))).clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Grid,
    Palette,
    Clock,
    Check,
    Bell,
}

/// Small line icons, drawn instead of emoji: egui's emoji fonts lack most of them.
pub fn icon(painter: &egui::Painter, center: egui::Pos2, icon: Icon, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.6_f32, color);
    let at = |x: f32, y: f32| center + egui::vec2(x, y);
    match icon {
        Icon::Grid => {
            for (x, y) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                painter.rect_stroke(egui::Rect::from_center_size(at(x, y), egui::vec2(5.0, 5.0)), 1.0, stroke);
            }
        }
        Icon::Palette => {
            painter.circle_stroke(center, 7.0, stroke);
            for (x, y) in [(-3.0, -2.5), (2.5, -3.0), (3.5, 2.0)] {
                painter.circle_filled(at(x, y), 1.4, color);
            }
        }
        Icon::Clock => {
            painter.circle_stroke(center, 7.0, stroke);
            painter.line_segment([center, at(0.0, -4.5)], stroke);
            painter.line_segment([center, at(3.5, 0.0)], stroke);
        }
        Icon::Check => {
            painter.add(egui::Shape::line(vec![at(-6.0, 0.0), at(-2.0, 4.5), at(6.0, -5.0)], stroke));
        }
        Icon::Bell => {
            painter.add(egui::Shape::line(vec![at(-5.0, 3.0), at(-4.0, -2.0), at(0.0, -5.0), at(4.0, -2.0), at(5.0, 3.0), at(-5.0, 3.0)], stroke));
            painter.circle_filled(at(0.0, 5.0), 1.3, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors(bg: &str) -> engine::Colors {
        let mut c = engine::Colors::new();
        for k in ["bg", "fg", "muted", "border", "surface", "accent", "on_accent", "green", "blue", "yellow", "red"] {
            c.insert(k.into(), if k == "bg" { bg.into() } else { "#5294e2".into() });
        }
        c
    }

    #[test]
    fn color32_reads_hex() {
        assert_eq!(color32("#5294e2"), egui::Color32::from_rgb(0x52, 0x94, 0xe2));
        assert_eq!(color32("#ffffff"), egui::Color32::WHITE);
    }

    #[test]
    fn a_palette_needs_every_colour() {
        assert!(Palette::from_colors(&colors("#101014")).is_some());
        let mut c = colors("#101014");
        c.remove("accent");
        assert!(Palette::from_colors(&c).is_none());
    }

    #[test]
    fn the_base_follows_the_brightness_of_bg() {
        assert!(!Palette::from_colors(&colors("#101014")).unwrap().light);
        assert!(Palette::from_colors(&colors("#f2f0ea")).unwrap().light);
    }
}
