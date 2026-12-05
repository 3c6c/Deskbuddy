//! The window's background: the current wallpaper, small and heavily blurred, under a
//! dimming layer of the theme's background so text stays readable. Built on a thread at
//! startup and after each apply; the new one cross-fades over the old.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui;

const WIDTH: u32 = 480;
const FADE_SECS: f64 = 0.4;

#[derive(Default)]
pub struct Backdrop {
    texture: Option<egui::TextureHandle>,
    previous: Option<egui::TextureHandle>,
    /// When the current texture arrived, in egui's input time.
    since: f64,
    pending: Arc<Mutex<Option<egui::ColorImage>>>,
}

impl Backdrop {
    /// Blur `wallpaper` in the background; a missing or unreadable file keeps the old one.
    pub fn load(&self, ctx: &egui::Context, wallpaper: Option<PathBuf>) {
        let Some(path) = wallpaper else { return };
        let (pending, ctx) = (self.pending.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Some(image) = blurred(&path) {
                *pending.lock().unwrap() = Some(image);
                ctx.request_repaint();
            }
        });
    }

    /// Paint behind every panel. `bg` is the theme background: the fallback and the dimmer.
    pub fn paint(&mut self, ctx: &egui::Context, bg: egui::Color32) {
        let now = ctx.input(|i| i.time);
        if let Some(image) = self.pending.lock().unwrap().take() {
            self.previous = self.texture.take();
            self.texture = Some(ctx.load_texture("backdrop", image, egui::TextureOptions::LINEAR));
            self.since = now;
        }
        let fade = (((now - self.since) / FADE_SECS) as f32).clamp(0.0, 1.0);
        if fade < 1.0 {
            ctx.request_repaint();
        } else {
            self.previous = None;
        }
        let painter = ctx.layer_painter(egui::LayerId::background());
        let rect = ctx.screen_rect();
        painter.rect_filled(rect, 0.0, bg);
        for (texture, alpha) in [(&self.previous, 1.0), (&self.texture, fade)] {
            if let Some(t) = texture {
                let uv = cover_uv(t.size_vec2(), rect.size());
                painter.image(t.id(), rect, uv, egui::Color32::WHITE.gamma_multiply(alpha));
            }
        }
        // a light veil of the theme background, deeper towards the bottom: the wallpaper
        // reads as coloured light, and the lower half (where most text is) stays calm
        let mut veil = egui::Mesh::default();
        let (top, bottom) = (bg.gamma_multiply(0.32), bg.gamma_multiply(0.5));
        veil.colored_vertex(rect.left_top(), top);
        veil.colored_vertex(rect.right_top(), top);
        veil.colored_vertex(rect.right_bottom(), bottom);
        veil.colored_vertex(rect.left_bottom(), bottom);
        veil.add_triangle(0, 1, 2);
        veil.add_triangle(0, 2, 3);
        painter.add(veil);
    }
}

/// The wallpaper scaled to `WIDTH` wide and blurred; None if it can't be decoded.
pub fn blurred(path: &Path) -> Option<egui::ColorImage> {
    let img = image::open(path).ok()?;
    let height = (WIDTH as f32 * img.height() as f32 / img.width().max(1) as f32).round().max(1.0) as u32;
    let small = img.resize_exact(WIDTH, height, image::imageops::FilterType::Triangle).to_rgb8();
    // heavy: shapes dissolve into colour fields, the frosted-glass look
    let soft = image::imageops::blur(&small, 18.0);
    Some(egui::ColorImage::from_rgb([soft.width() as usize, soft.height() as usize], &soft.into_raw()))
}

/// The part of an image of size `image` that fills `area` without distortion ("cover"),
/// as a UV rect: the image is cropped evenly on the long side.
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
    fn a_wallpaper_blurs_to_the_backdrop_width_keeping_its_ratio() {
        let path = std::env::temp_dir().join(format!("desk-buddy-backdrop-{}.png", std::process::id()));
        image::RgbImage::from_pixel(1920, 1080, image::Rgb([200, 30, 30])).save(&path).unwrap();
        let out = blurred(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(out.size, [480, 270]);
        assert!(blurred(Path::new("/nonexistent.png")).is_none());
    }
}
