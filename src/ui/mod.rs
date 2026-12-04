//! The three tabs, plus the mapping from the engine's palette onto egui.

pub mod pomodoro;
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
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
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
    v.widgets.hovered.bg_stroke.color = p.accent;
    v.widgets.active.bg_stroke.color = p.accent;
    // both themes, so nothing flips back to the stock palette
    ctx.all_styles_mut(|s| s.visuals = v.clone());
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
