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
    // controls are glass too: a veil that thickens on hover and press, a hairline edge
    let veil = |a: u8| if p.light { white(a.saturating_mul(4)) } else { white(a) };
    let edge = if p.light { egui::Color32::from_black_alpha(26) } else { white(24) };
    for (w, a) in [(&mut v.widgets.inactive, 14), (&mut v.widgets.hovered, 26), (&mut v.widgets.active, 36), (&mut v.widgets.open, 26)] {
        w.weak_bg_fill = veil(a);
        w.bg_fill = veil(a);
        w.bg_stroke = egui::Stroke::new(1.0_f32, edge);
        w.expansion = 0.0;
    }
    v.widgets.hovered.bg_stroke.color = p.accent.gamma_multiply(0.6);
    v.widgets.active.bg_stroke.color = p.accent;
    // text fields: a darker well, not a raised surface
    v.extreme_bg_color = if p.light { white(170) } else { egui::Color32::from_black_alpha(70) };
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.rounding = egui::Rounding::same(10.0);
    }
    v.window_rounding = egui::Rounding::same(14.0);
    v.menu_rounding = egui::Rounding::same(10.0);
    v.window_shadow = egui::Shadow { offset: egui::vec2(0.0, 12.0), blur: 32.0, spread: 0.0, color: egui::Color32::from_black_alpha(90) };
    v.popup_shadow = egui::Shadow { offset: egui::vec2(0.0, 6.0), blur: 16.0, spread: 0.0, color: egui::Color32::from_black_alpha(70) };
    // both themes, so nothing flips back to the stock palette
    ctx.all_styles_mut(|s| s.visuals = v.clone());
}

/// Adwaita Sans (an Inter cut) when the system has it: egui's bundled face looks dated.
const UI_FONT: &str = "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf";

/// Type sizes, spacing and the UI font, palette or not. Called once at startup.
pub fn apply_style(ctx: &egui::Context) {
    use egui::{FontFamily::Proportional, FontId, TextStyle};
    if let Ok(bytes) = std::fs::read(UI_FONT) {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("ui".into(), egui::FontData::from_owned(bytes));
        // first choice; the bundled fonts stay behind it for glyphs it lacks
        fonts.families.entry(Proportional).or_default().insert(0, "ui".into());
        ctx.set_fonts(fonts);
    }
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, Proportional)),
            (TextStyle::Body, FontId::new(14.0, Proportional)),
            (TextStyle::Button, FontId::new(14.0, Proportional)),
            (TextStyle::Small, FontId::new(12.0, Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, egui::FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 28.0;
    });
}

/// White at `alpha` of 255, blended as it reads. egui's `from_white_alpha` and
/// `from_rgba_unmultiplied` premultiply in linear light: white at 14 comes out as 66 grey
/// over 14 alpha, which turns a faint veil into a grey slab.
pub fn white(alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

/// Frosted glass over the blurred backdrop, as (fill, edge): dark themes frost with a
/// faint white veil, light ones with a thick white one.
pub fn glass(v: &egui::Visuals) -> (egui::Color32, egui::Color32) {
    if v.dark_mode {
        (white(10), white(30))
    } else {
        (white(140), egui::Color32::from_black_alpha(20))
    }
}

/// A glass card: frosted fill, a bright hairline edge, generous rounding and padding —
/// the one card style every tab uses.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let (fill, edge) = glass(ui.visuals());
    egui::Frame::none()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0_f32, edge))
        .rounding(16.0)
        .inner_margin(16.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Small caps label above a card's hero element: the eyebrow that gives every card one
/// clear hierarchy line.
pub fn eyebrow(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text.to_uppercase()).size(11.0).weak());
}

/// A label pinned to the right edge of the row. `with_layout(right_to_left)` misplaces
/// bare labels in egui 0.29 — they paint one galley-width to the right of their slot —
/// so the tail of a row is painted directly instead.
pub fn right_label(ui: &mut egui::Ui, text: &str, size: f32, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ui.available_height().min(24.0)), egui::Sense::hover());
    ui.painter().text(rect.right_center(), egui::Align2::RIGHT_CENTER, text, egui::FontId::proportional(size), color);
}

/// The accent-filled button for a screen's main action.
pub fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let v = ui.visuals();
    let (fill, on) = (v.selection.bg_fill, v.selection.stroke.color);
    ui.add(egui::Button::new(egui::RichText::new(text).size(16.0).color(on)).fill(fill).min_size(egui::vec2(120.0, 36.0)))
}

/// An on/off switch: a pill with a sliding knob, for the settings forms.
pub fn switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(36.0, 20.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let v = ui.visuals();
    let (fill, knob) = if *on {
        (v.selection.bg_fill, v.selection.stroke.color)
    } else {
        (v.extreme_bg_color, v.text_color().gamma_multiply(0.6))
    };
    ui.painter().rect_filled(rect, 10.0, fill);
    let x = if *on { rect.right() - 11.0 } else { rect.left() + 11.0 };
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), 8.0, knob);
    response.on_hover_text(if *on { "On" } else { "Off" })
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

/// A round, frameless button with a painted icon; the hint shows on hover.
pub fn icon_button(ui: &mut egui::Ui, icon_kind: Icon, hint: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::click());
    let v = ui.visuals();
    if response.hovered() {
        ui.painter().circle_filled(rect.center(), 17.0, v.text_color().gamma_multiply(0.08));
    }
    let ink = if response.hovered() { v.text_color() } else { v.text_color().gamma_multiply(0.65) };
    icon(ui.painter(), rect.center(), icon_kind, ink);
    response.on_hover_text(hint)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Power,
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
        Icon::Power => {
            painter.add(egui::Shape::Path(egui::epaint::PathShape::line(
                (0..=20).map(|i| {
                    // an open arc, the gap at the top
                    let a = (-60.0 + i as f32 * 300.0 / 20.0 - 90.0).to_radians() + std::f32::consts::PI;
                    center + egui::vec2(a.cos(), a.sin()) * 6.5
                }).collect(),
                stroke,
            )));
            painter.line_segment([at(0.0, -8.0), at(0.0, -1.5)], stroke);
        }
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
