//! The window's background: the theme's own colour, with a shade of itself deepening
//! toward the bottom. No wallpaper — over another app or a bare desktop, borrowed
//! colour reads as noise; the palette is shown by the UI, not poured behind it.

use eframe::egui;

/// Paint behind every panel: `bg`, deepening toward `bottom` down the window.
pub fn paint(ctx: &egui::Context, bg: egui::Color32, bottom: egui::Color32) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    let rect = ctx.screen_rect();
    painter.rect_filled(rect, 0.0, bg);
    let mut shade = egui::Mesh::default();
    shade.colored_vertex(rect.left_top(), bg);
    shade.colored_vertex(rect.right_top(), bg);
    shade.colored_vertex(rect.right_bottom(), bottom);
    shade.colored_vertex(rect.left_bottom(), bottom);
    shade.add_triangle(0, 1, 2);
    shade.add_triangle(0, 2, 3);
    painter.add(shade);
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
    let (w, h) = if ir > ar { (ar / ir, 1.0) } else { (1.0, ir / ar) };
    egui::Rect::from_center_size(egui::pos2(0.5, 0.5), egui::vec2(w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: egui::Rect, b: egui::Rect) -> bool {
        (a.min - b.min).length() < 1e-4 && (a.max - b.max).length() < 1e-4
    }

    #[test]
    fn cover_crops_the_long_side_evenly() {
        let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        assert!(near(cover_uv(egui::vec2(160.0, 100.0), egui::vec2(16.0, 10.0)), full), "same ratio: no crop");
        // a wide image in a square: the middle half of its width
        let wide = cover_uv(egui::vec2(200.0, 100.0), egui::vec2(50.0, 50.0));
        assert!(near(wide, egui::Rect::from_min_max(egui::pos2(0.25, 0.0), egui::pos2(0.75, 1.0))));
        // a portrait image in a 2:1 tile: the middle quarter of its height
        let tall = cover_uv(egui::vec2(100.0, 200.0), egui::vec2(100.0, 50.0));
        assert!(near(tall, egui::Rect::from_min_max(egui::pos2(0.0, 0.375), egui::pos2(1.0, 0.625))));
    }

    #[test]
    fn the_shade_darkens_either_base() {
        let bg = egui::Color32::from_rgb(16, 16, 20);
        assert!(shade_of(bg, true).r() < bg.r(), "dark themes darken");
        let light = egui::Color32::from_rgb(242, 240, 234);
        assert!(shade_of(light, false).r() < light.r(), "light themes darken too");
        assert!(shade_of(bg, true).r() < shade_of(light, false).r(), "darker base darkens more");
    }
}
