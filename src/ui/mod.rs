//! The three tabs, the mapping from the engine's palette onto egui, and the shared look:
//! style pass, glass cards, buttons, segmented switches and painted icons.

pub mod backdrop;
pub mod fonts;
pub mod pomodoro;
pub mod stats;
pub mod tasks;
pub mod theme;
pub mod themes;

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
    pub sidebar: egui::Color32,
    pub fg: egui::Color32,
    pub text_secondary: egui::Color32,
    pub muted: egui::Color32,
    pub border: egui::Color32,
    pub border_subtle: egui::Color32,
    pub surface: egui::Color32,
    pub elevated: egui::Color32,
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
        let bg = get("bg")?;
        let fg = get("fg")?;
        let surface = get("surface")?;
        let border = get("border")?;
        Some(Palette {
            light: engine::color::lum(engine::color::hex(c.get("bg")?)) > 0.5,
            bg,
            sidebar: bg.lerp_to_gamma(fg, 0.03),
            fg,
            text_secondary: fg.lerp_to_gamma(bg, 0.25),
            muted: get("muted")?,
            border,
            border_subtle: border.gamma_multiply(0.7),
            surface,
            elevated: surface.lerp_to_gamma(fg, 0.06),
            accent: get("accent")?,
            on_accent: get("on_accent")?,
            green: get("green")?,
            blue: get("blue")?,
            yellow: get("yellow")?,
            red: get("red")?,
        })
    }
}

/// Dress the window in the palette it applies: flat matte surfaces, crisp 1 px borders,
/// zero drop-shadow glow. Called at startup and after each palette change.
pub fn apply_palette(ctx: &egui::Context, p: &Palette) {
    let mut v = if p.light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.faint_bg_color = p.elevated;
    v.code_bg_color = p.elevated;
    v.extreme_bg_color = if p.light { p.elevated } else { p.bg };
    v.hyperlink_color = p.accent;
    v.override_text_color = Some(p.fg);
    v.selection.bg_fill = p.accent;
    v.selection.stroke = egui::Stroke::new(1.0_f32, p.on_accent);
    v.window_stroke = egui::Stroke::new(1.0_f32, p.border);
    v.widgets.noninteractive.weak_bg_fill = p.bg;
    v.widgets.noninteractive.bg_fill = p.bg;
    v.widgets.inactive.weak_bg_fill = p.surface;
    v.widgets.inactive.bg_fill = p.surface;
    for w in [
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.weak_bg_fill = p.elevated;
        w.bg_fill = p.elevated;
    }
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.fg_stroke.color = p.fg;
        w.bg_stroke = egui::Stroke::new(1.0_f32, p.border);
        w.rounding = egui::Rounding::same(5.0);
        w.expansion = 0.0;
    }
    v.widgets.hovered.bg_stroke.color = p.accent.gamma_multiply(0.75);
    v.widgets.active.bg_stroke.color = p.accent;
    v.window_rounding = egui::Rounding::same(8.0);
    v.menu_rounding = egui::Rounding::same(6.0);
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;
    // both themes, so nothing flips back to the stock palette
    ctx.all_styles_mut(|s| s.visuals = v.clone());
}

/// Type sizes, spacing and the bundled UI/monospace fonts. Called once at startup.
pub fn apply_style(ctx: &egui::Context) {
    use egui::TextStyle;
    fonts::install(ctx);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, fonts::sans(700, 20.0)),
            (TextStyle::Body, fonts::sans(400, 13.5)),
            (TextStyle::Button, fonts::sans(600, 13.0)),
            (TextStyle::Small, fonts::mono(400, 11.0)),
            (TextStyle::Monospace, fonts::mono(400, 12.5)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        // tight buttons: padded text, not slabs
        s.spacing.button_padding = egui::vec2(8.0, 2.0);
        s.spacing.interact_size.y = 20.0;
    });
}

/// White at `alpha` of 255, blended as it reads. egui's `from_white_alpha` and
/// `from_rgba_unmultiplied` premultiply in linear light: white at 14 comes out as 66 grey
/// over 14 alpha, which turns a faint veil into a grey slab.
pub fn white(alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_premultiplied(alpha, alpha, alpha, alpha)
}

/// A raised, opaque surface and its hairline edge: the one card treatment every tab
/// uses. Solid on purpose — nothing here shows through to whatever is behind the window.
pub fn surface(v: &egui::Visuals) -> (egui::Color32, egui::Color32) {
    if v.dark_mode {
        (
            v.window_fill.lerp_to_gamma(v.text_color(), 0.05),
            v.text_color().gamma_multiply(0.14),
        )
    } else {
        (
            v.window_fill.lerp_to_gamma(egui::Color32::BLACK, 0.035),
            egui::Color32::from_black_alpha(26),
        )
    }
}

/// A card: raised surface, hairline edge, generous rounding and padding.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let (fill, edge) = surface(ui.visuals());
    egui::Frame::none()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0_f32, edge))
        .rounding(12.0)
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
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ui.available_height().min(24.0)),
        egui::Sense::hover(),
    );
    ui.painter().text(
        rect.right_center(),
        egui::Align2::RIGHT_CENTER,
        text,
        egui::FontId::proportional(size),
        color,
    );
}

/// Paints a crisp 1.5 px accent focus ring 2 px outside `rect`.
pub fn focus_ring(painter: &egui::Painter, rect: egui::Rect, rounding: f32, accent: egui::Color32) {
    let outer_rounding = if rounding > 0.0 { rounding + 2.0 } else { 0.0 };
    painter.rect_stroke(
        rect.expand(2.0),
        outer_rounding,
        egui::Stroke::new(1.5_f32, accent),
    );
}

/// The accent-filled button for a screen's main action.
pub fn primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let v = ui.visuals();
    let (fill, on) = (v.selection.bg_fill, v.selection.stroke.color);
    let response = ui.add(
        egui::Button::new(
            egui::RichText::new(text)
                .font(fonts::sans(600, 13.0))
                .color(on),
        )
        .fill(fill)
        .stroke(egui::Stroke::NONE)
        .rounding(5.0)
        .min_size(egui::vec2(78.0, 30.0)),
    );
    if response.has_focus() {
        focus_ring(ui.painter(), response.rect, 5.0, fill);
    }
    response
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
    let x = if *on {
        rect.right() - 11.0
    } else {
        rect.left() + 11.0
    };
    ui.painter()
        .circle_filled(egui::pos2(x, rect.center().y), 8.0, knob);
    if response.has_focus() {
        focus_ring(ui.painter(), rect, 10.0, v.selection.bg_fill);
    }
    response.on_hover_text(if *on { "On" } else { "Off" })
}

/// Joined toggle buttons; the selected one is accent-filled. Returns the clicked index.
pub fn segmented(ui: &mut egui::Ui, options: &[&str], selected: usize) -> Option<usize> {
    let on = ui.visuals().selection.stroke.color;
    let mut clicked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (i, label) in options.iter().enumerate() {
            let text = if i == selected {
                egui::RichText::new(*label).color(on)
            } else {
                egui::RichText::new(*label)
            };
            if ui
                .add(
                    egui::Button::new(text)
                        .selected(i == selected)
                        .rounding(5.0)
                        .min_size(egui::vec2(0.0, 21.0)),
                )
                .clicked()
            {
                clicked = Some(i);
            }
        }
    });
    clicked
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Power,
    Grid,
    Palette,
    Clock,
    Check,
    Bell,
    ArrowUpRight,
    Play,
    Pause,
    ChevronDown,
    Close,
    CollapseLeft,
    CollapseRight,
    Settings,
}

/// Small line icons, drawn instead of emoji: egui's emoji fonts lack most of them.
/// `scale` shrinks the glyphs for tighter spots (1.0 is the full size).
pub fn icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    icon: Icon,
    color: egui::Color32,
    scale: f32,
) {
    let stroke = egui::Stroke::new(1.6 * scale, color);
    let at = |x: f32, y: f32| center + egui::vec2(x * scale, y * scale);
    let r = |v: f32| v * scale;
    match icon {
        Icon::Power => {
            // an open arc, the gap at twelve o'clock, the stub crossing it
            let pts = (0..=20)
                .map(|i| {
                    let a = (-45.0 + i as f32 * 270.0 / 20.0).to_radians();
                    center + egui::vec2(a.cos(), a.sin()) * r(7.5)
                })
                .collect();
            painter.add(egui::Shape::Path(egui::epaint::PathShape::line(
                pts, stroke,
            )));
            painter.line_segment([at(0.0, -9.5), at(0.0, -2.0)], stroke);
        }
        Icon::Grid => {
            for (x, y) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                painter.rect_stroke(
                    egui::Rect::from_center_size(at(x, y), egui::Vec2::splat(r(5.0))),
                    r(1.0),
                    stroke,
                );
            }
        }
        Icon::Palette => {
            // a framed picture: a sun over the mountains
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(r(14.0), r(12.0))),
                r(2.0),
                stroke,
            );
            painter.circle_filled(at(3.5, -2.5), r(1.4), color);
            painter.add(egui::Shape::line(
                vec![at(-5.5, 3.5), at(-2.0, -0.5), at(1.0, 2.5), at(2.5, 1.0)],
                stroke,
            ));
        }
        Icon::Clock => {
            painter.circle_stroke(center, r(7.0), stroke);
            painter.line_segment([center, at(0.0, -4.5)], stroke);
            painter.line_segment([center, at(3.5, 0.0)], stroke);
        }
        Icon::Check => {
            painter.add(egui::Shape::line(
                vec![at(-6.0, 0.0), at(-2.0, 4.5), at(6.0, -5.0)],
                stroke,
            ));
        }
        Icon::Bell => {
            painter.add(egui::Shape::line(
                vec![
                    at(-5.0, 3.0),
                    at(-4.0, -2.0),
                    at(0.0, -5.0),
                    at(4.0, -2.0),
                    at(5.0, 3.0),
                    at(-5.0, 3.0),
                ],
                stroke,
            ));
            painter.circle_filled(at(0.0, 5.0), r(1.3), color);
        }
        _ => paint_control_icon(painter, center, icon, color, scale),
    }
}

fn paint_control_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    icon: Icon,
    color: egui::Color32,
    scale: f32,
) {
    let stroke = egui::Stroke::new(1.6 * scale, color);
    let at = |x: f32, y: f32| center + egui::vec2(x * scale, y * scale);
    let r = |v: f32| v * scale;
    match icon {
        Icon::ArrowUpRight => {
            painter.line_segment([at(-4.5, 4.5), at(4.5, -4.5)], stroke);
            painter.add(egui::Shape::line(
                vec![at(-1.0, -4.5), at(4.5, -4.5), at(4.5, 1.0)],
                stroke,
            ));
        }
        Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![at(-4.0, -5.5), at(6.0, 0.0), at(-4.0, 5.5)],
                color,
                egui::Stroke::NONE,
            ));
        }
        Icon::Pause => {
            painter.rect_filled(
                egui::Rect::from_center_size(at(-3.0, 0.0), egui::vec2(r(2.4), r(10.5))),
                r(0.8),
                color,
            );
            painter.rect_filled(
                egui::Rect::from_center_size(at(3.0, 0.0), egui::vec2(r(2.4), r(10.5))),
                r(0.8),
                color,
            );
        }
        Icon::ChevronDown => {
            painter.add(egui::Shape::line(
                vec![at(-4.5, -2.0), at(0.0, 3.0), at(4.5, -2.0)],
                stroke,
            ));
        }
        Icon::Close => {
            painter.line_segment([at(-4.5, -4.5), at(4.5, 4.5)], stroke);
            painter.line_segment([at(4.5, -4.5), at(-4.5, 4.5)], stroke);
        }
        Icon::CollapseLeft => {
            painter.line_segment([at(-5.0, -5.0), at(-5.0, 5.0)], stroke);
            painter.add(egui::Shape::line(
                vec![at(3.5, -4.0), at(-1.0, 0.0), at(3.5, 4.0)],
                stroke,
            ));
        }
        Icon::CollapseRight => {
            painter.line_segment([at(5.0, -5.0), at(5.0, 5.0)], stroke);
            painter.add(egui::Shape::line(
                vec![at(-3.5, -4.0), at(1.0, 0.0), at(-3.5, 4.0)],
                stroke,
            ));
        }
        Icon::Settings => {
            painter.circle_stroke(center, r(4.2), stroke);
            painter.circle_stroke(center, r(1.6), stroke);
            for i in 0..8 {
                let a = (i as f32 * 45.0).to_radians();
                let dir = egui::vec2(a.cos(), a.sin());
                painter.line_segment([center + dir * r(4.5), center + dir * r(6.8)], stroke);
            }
        }
        Icon::Power | Icon::Grid | Icon::Palette | Icon::Clock | Icon::Check | Icon::Bell => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors(bg: &str) -> engine::Colors {
        let mut c = engine::Colors::new();
        for k in [
            "bg",
            "fg",
            "muted",
            "border",
            "surface",
            "accent",
            "on_accent",
            "green",
            "blue",
            "yellow",
            "red",
        ] {
            c.insert(
                k.into(),
                if k == "bg" {
                    bg.into()
                } else {
                    "#5294e2".into()
                },
            );
        }
        c
    }

    #[test]
    fn color32_reads_hex() {
        assert_eq!(
            color32("#5294e2"),
            egui::Color32::from_rgb(0x52, 0x94, 0xe2)
        );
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

    #[test]
    fn from_colors_derives_matte_tokens() {
        let p = Palette::from_colors(&colors("#101014")).unwrap();
        assert_eq!(p.sidebar, p.bg.lerp_to_gamma(p.fg, 0.03));
        assert_eq!(p.elevated, p.surface.lerp_to_gamma(p.fg, 0.06));
        assert_eq!(p.border_subtle, p.border.gamma_multiply(0.7));
        assert_eq!(p.text_secondary, p.fg.lerp_to_gamma(p.bg, 0.25));
    }

    #[test]
    fn matte_palette_style_widgets_and_icons_render_cleanly() {
        let ctx = egui::Context::default();
        let p = themes::preset(themes::ThemeId::SignalMatte, None);
        apply_style(&ctx);
        apply_palette(&ctx, &p);

        let v = &ctx.style().visuals;
        assert_eq!(v.panel_fill, p.bg);
        assert_eq!(v.window_fill, p.surface);
        assert_eq!(v.faint_bg_color, p.elevated);
        assert_eq!(v.window_shadow, egui::Shadow::NONE);
        assert_eq!(v.popup_shadow, egui::Shadow::NONE);
        assert_eq!(v.window_rounding, egui::Rounding::same(8.0));
        assert_eq!(v.menu_rounding, egui::Rounding::same(6.0));
        assert_eq!(v.widgets.inactive.rounding, egui::Rounding::same(5.0));

        let mut toggle = true;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(480.0, 320.0),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = primary(ui, "Start");
                let sw = switch(ui, &mut toggle);
                sw.request_focus();
                let _ = switch(ui, &mut toggle);
                let _ = segmented(ui, &["One", "Two"], 0);
                focus_ring(
                    ui.painter(),
                    egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(20.0, 20.0)),
                    5.0,
                    p.accent,
                );
                for (idx, ic) in [
                    Icon::Power,
                    Icon::Grid,
                    Icon::Palette,
                    Icon::Clock,
                    Icon::Check,
                    Icon::Bell,
                    Icon::ArrowUpRight,
                    Icon::Play,
                    Icon::Pause,
                    Icon::ChevronDown,
                    Icon::Close,
                    Icon::CollapseLeft,
                    Icon::CollapseRight,
                    Icon::Settings,
                ]
                .into_iter()
                .enumerate()
                {
                    icon(
                        ui.painter(),
                        egui::pos2(20.0 + idx as f32 * 24.0, 120.0),
                        ic,
                        p.fg,
                        1.0,
                    );
                }
            });
        });
        assert!(!out.shapes.is_empty());
    }
}
