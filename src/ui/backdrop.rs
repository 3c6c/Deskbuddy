//! The window's matte background: flat solid, AMOLED, ambient blue, or cover-cropped
//! blurred wallpaper with a high-opacity scrim.

use eframe::egui;

use crate::ui::themes::BackdropMode;
use crate::ui::Palette;

/// Paint behind every panel with a flat matte fill.
pub fn paint(ctx: &egui::Context, bg: egui::Color32, _bottom: egui::Color32) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    painter.rect_filled(ctx.screen_rect(), 0.0, bg);
}

/// Paint the selected matte [`BackdropMode`] behind the window panels.
pub fn paint_mode(
    ctx: &egui::Context,
    p: &Palette,
    mode: BackdropMode,
    wallpaper_blur: Option<&egui::TextureHandle>,
) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    let rect = ctx.screen_rect();
    match mode {
        BackdropMode::Solid => {
            painter.rect_filled(rect, 0.0, p.bg);
        }
        BackdropMode::Amoled => {
            let fill = if p.light {
                egui::Color32::from_rgb(0xEF, 0xEC, 0xE3)
            } else {
                egui::Color32::BLACK
            };
            painter.rect_filled(rect, 0.0, fill);
        }
        BackdropMode::AmbientBlue => {
            let tint = if p.light {
                egui::Color32::from_rgb(0xE8, 0xED, 0xF5)
            } else {
                egui::Color32::from_rgb(0x0E, 0x14, 0x1D)
            };
            painter.rect_filled(rect, 0.0, tint);
        }
        BackdropMode::WallpaperBlur => {
            painter.rect_filled(rect, 0.0, p.bg);
            if let Some(tex) = wallpaper_blur {
                let uv = cover_uv(tex.size_vec2(), rect.size());
                painter.image(tex.id(), rect, uv, egui::Color32::WHITE);
                let scrim =
                    egui::Color32::from_rgba_unmultiplied(p.bg.r(), p.bg.g(), p.bg.b(), 215);
                painter.rect_filled(rect, 0.0, scrim);
            }
        }
    }
}

/// The bottom shade: the background darkened a step, whichever base it is.
pub fn shade_of(bg: egui::Color32, dark_mode: bool) -> egui::Color32 {
    bg.lerp_to_gamma(egui::Color32::BLACK, if dark_mode { 0.22 } else { 0.07 })
}

/// The part of an image of size `image` that fills `area` without distortion ("cover"),
/// as a UV rect: the image is cropped evenly on the long side. (The theme tab's
/// thumbnails cover-crop the same way.)
pub fn cover_uv(image: egui::Vec2, area: egui::Vec2) -> egui::Rect {
    let (ir, ar) = (image.x / image.y.max(1.0), area.x / area.y.max(1.0));
    let (w, h) = if ir > ar {
        (ar / ir, 1.0)
    } else {
        (1.0, ir / ar)
    };
    egui::Rect::from_center_size(egui::pos2(0.5, 0.5), egui::vec2(w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::themes::{preset, ThemeId};

    fn near(a: egui::Rect, b: egui::Rect) -> bool {
        (a.min - b.min).length() < 1e-4 && (a.max - b.max).length() < 1e-4
    }

    #[test]
    fn cover_crops_the_long_side_evenly() {
        let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        assert!(
            near(
                cover_uv(egui::vec2(160.0, 100.0), egui::vec2(16.0, 10.0)),
                full
            ),
            "same ratio: no crop"
        );
        // a wide image in a square: the middle half of its width
        let wide = cover_uv(egui::vec2(200.0, 100.0), egui::vec2(50.0, 50.0));
        assert!(near(
            wide,
            egui::Rect::from_min_max(egui::pos2(0.25, 0.0), egui::pos2(0.75, 1.0))
        ));
        // a portrait image in a 2:1 tile: the middle quarter of its height
        let tall = cover_uv(egui::vec2(100.0, 200.0), egui::vec2(100.0, 50.0));
        assert!(near(
            tall,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.375), egui::pos2(1.0, 0.625))
        ));
    }

    #[test]
    fn the_shade_darkens_either_base() {
        let bg = egui::Color32::from_rgb(16, 16, 20);
        assert!(shade_of(bg, true).r() < bg.r(), "dark themes darken");
        let light = egui::Color32::from_rgb(242, 240, 234);
        assert!(
            shade_of(light, false).r() < light.r(),
            "light themes darken too"
        );
        assert!(
            shade_of(bg, true).r() < shade_of(light, false).r(),
            "darker base darkens more"
        );
    }

    #[test]
    fn all_backdrop_modes_paint_without_panicking() {
        let ctx = egui::Context::default();
        let tex = ctx.load_texture(
            "test-wallpaper",
            egui::ColorImage::new([4, 2], egui::Color32::from_rgb(60, 80, 110)),
            egui::TextureOptions::LINEAR,
        );
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 400.0),
            )),
            ..Default::default()
        };

        for theme in [ThemeId::SignalMatte, ThemeId::WarmIvory] {
            let p = preset(theme, None);
            for (mode, handle) in [
                (BackdropMode::Solid, None),
                (BackdropMode::Amoled, None),
                (BackdropMode::AmbientBlue, None),
                (BackdropMode::WallpaperBlur, None),
                (BackdropMode::WallpaperBlur, Some(&tex)),
            ] {
                let out = ctx.run(input.clone(), |ctx| {
                    paint_mode(ctx, &p, mode, handle);
                });
                assert!(
                    !out.shapes.is_empty(),
                    "{theme:?} / {mode:?} should emit backdrop shapes"
                );
            }
        }
    }
}
