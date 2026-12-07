//! Palette extraction: deterministic k-means over a thumbnail, hue-snapped ANSI
//! slots, contrast-fixed accent, neutral fallback for monochrome wallpapers.

use std::collections::BTreeMap;
use std::path::Path;

use crate::engine::color::*;

pub type Colors = BTreeMap<String, String>;

/// Canonical ANSI slots with their hue.
const SLOTS: [(&str, f64); 6] = [
    ("red", 0.0),
    ("yellow", 60.0),
    ("green", 120.0),
    ("cyan", 180.0),
    ("blue", 240.0),
    ("magenta", 300.0),
];

/// Fixed dark / light base: bg + fg own the look, the rest is derived elevation.
pub fn base_colors(light: bool) -> Vec<(&'static str, Rgb)> {
    let (bg, fg) = if light {
        ((0.949, 0.941, 0.918), (0.149, 0.137, 0.165))
    } else {
        ((0.063, 0.063, 0.078), (0.902, 0.902, 0.902))
    };
    vec![
        ("bg", bg),
        ("fg", fg),
        ("muted", mix(bg, fg, 0.45)),
        ("border", mix(bg, fg, 0.16)),
        ("surface", mix(bg, fg, 0.05)),
    ]
}

#[derive(Clone, Copy)]
struct Cluster {
    c: Rgb,
    w: f64, // fraction of pixels
}

/// Deterministic k-means: seeds are pixels evenly spaced through the array, no RNG.
fn kmeans(px: &[Rgb], k: usize, iters: u32) -> Vec<Cluster> {
    let n = px.len();
    let mut cent: Vec<Rgb> = (0..k).map(|i| px[i * n / k]).collect();
    let mut assign = vec![0usize; n];
    for _ in 0..iters {
        let mut changed = false;
        for (i, p) in px.iter().enumerate() {
            let mut best = 0usize;
            let mut bd = f64::INFINITY;
            for (j, c) in cent.iter().enumerate() {
                let d = (c.0 - p.0).powi(2) + (c.1 - p.1).powi(2) + (c.2 - p.2).powi(2);
                if d < bd {
                    bd = d;
                    best = j;
                }
            }
            if assign[i] != best {
                assign[i] = best;
                changed = true;
            }
        }
        let mut sum = vec![(0.0, 0.0, 0.0, 0.0f64); k];
        for (p, a) in px.iter().zip(&assign) {
            let s = &mut sum[*a];
            s.0 += p.0;
            s.1 += p.1;
            s.2 += p.2;
            s.3 += 1.0;
        }
        for (c, s) in cent.iter_mut().zip(&sum) {
            if s.3 > 0.0 {
                *c = (s.0 / s.3, s.1 / s.3, s.2 / s.3);
            }
        }
        if !changed {
            break;
        }
    }
    let mut w = vec![0.0f64; k];
    for a in &assign {
        w[*a] += 1.0;
    }
    let tot = n.max(1) as f64;
    cent.into_iter().zip(w).map(|(c, w)| Cluster { c, w: w / tot }).collect()
}

fn hue_dist(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// Emphasis variant: lean toward fg (white on dark base, ink on light base), re-floored.
fn bright(c: Rgb, fg: Rgb, bg: Rgb) -> Rgb {
    let (h, s, v) = to_hsv(mix(c, fg, 0.28));
    readable(h, s, v, bg, 4.5)
}

/// Build the full scheme from clusters; monochrome input takes the neutral fallback.
fn build(clusters: &[Cluster], light: bool) -> Colors {
    let base = base_colors(light);
    let get = |k: &str| base.iter().find(|x| x.0 == k).map_or((0.0, 0.0, 0.0), |x| x.1);
    let (bg, fg) = (get("bg"), get("fg"));
    let mut m = Colors::new();
    for (k, v) in &base {
        m.insert((*k).to_string(), to_hex(*v));
    }

    // accent candidates: saturated enough, best first (weight × saturation)
    let mut elig: Vec<&Cluster> = clusters
        .iter()
        .filter(|c| {
            let (_, s, v) = to_hsv(c.c);
            s >= 0.28 && v >= 0.16
        })
        .collect();
    elig.sort_by(|a, b| {
        let sa = to_hsv(a.c).1;
        let sb = to_hsv(b.c).1;
        (b.w * sb).partial_cmp(&(a.w * sa)).unwrap_or(std::cmp::Ordering::Equal)
    });

    let accent = match elig.first() {
        Some(c) => {
            let (h, s, v) = to_hsv(c.c);
            readable(h, s.max(0.7), v.max(0.75), bg, 3.4)
        }
        None => {
            // neutral fallback: desaturated, fg-derived accent keeps gray wallpapers coherent
            let (h, _, _) = to_hsv(fg);
            readable(h, 0.08, 0.55, bg, 3.4)
        }
    };
    let (white, ink) = ((1.0, 1.0, 1.0), (0.04, 0.045, 0.06));
    let on_accent = if contrast(white, accent) >= contrast(ink, accent) { white } else { ink };

    // ANSI slots: hue-snap eligible clusters (after the accent) to their nearest slot
    let mut slot: [Option<Rgb>; 6] = [None; 6];
    for c in elig.iter().skip(1) {
        let (h, s, v) = to_hsv(c.c);
        if let Some((i, _)) = SLOTS
            .iter()
            .enumerate()
            .min_by(|a, b| hue_dist(h, a.1 .1).partial_cmp(&hue_dist(h, b.1 .1)).unwrap_or(std::cmp::Ordering::Equal))
        {
            if slot[i].is_none() {
                slot[i] = Some(readable(h, s.max(0.55), v.max(0.55), bg, 3.4));
            }
        }
    }
    // empty slots: rotate the accent's hue onto the slot hue (keeps green green)
    let (ah, _, _) = to_hsv(accent);
    for (i, s) in slot.iter_mut().enumerate() {
        if s.is_none() {
            *s = Some(readable(ah + (SLOTS[i].1 - ah), 0.55, 0.6, bg, 3.4));
        }
    }

    m.insert("accent".into(), to_hex(accent));
    m.insert("on_accent".into(), to_hex(on_accent));
    m.insert("accent_bright".into(), to_hex(bright(accent, fg, bg)));
    for (i, (name, _)) in SLOTS.iter().enumerate() {
        let c = slot[i].unwrap_or_else(|| readable(ah + (SLOTS[i].1 - ah), 0.55, 0.6, bg, 3.4));
        m.insert((*name).to_string(), to_hex(c));
        m.insert(format!("bright_{name}"), to_hex(bright(c, fg, bg)));
    }
    m
}

/// Decode, thumbnail, k-means, build.
pub fn extract(path: &Path, light: bool) -> Result<Colors, String> {
    let img = image::open(path).map_err(|e| format!("cannot decode {}: {e}", path.display()))?;
    let img = img.thumbnail(256, 256).to_rgb8();
    let px: Vec<Rgb> = img
        .pixels()
        .map(|p| (p[0] as f64 / 255.0, p[1] as f64 / 255.0, p[2] as f64 / 255.0))
        .collect();
    Ok(build(&kmeans(&px, 6, 16), light))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::color::{hex, to_hsv};

    #[test]
    fn kmeans_deterministic_and_separates_two_colors() {
        let mut px = vec![(0.9, 0.2, 0.2); 500];
        px.extend(vec![(0.2, 0.4, 0.9); 500]);
        let a = kmeans(&px, 2, 16);
        let b = kmeans(&px, 2, 16);
        assert_eq!(a.len(), 2);
        a.iter().zip(&b).for_each(|(x, y)| assert!((x.c.0 - y.c.0).abs() < 1e-9, "nondeterministic"));
        let mut hues = a.iter().map(|c| to_hsv(c.c).0.rem_euclid(360.0)).collect::<Vec<_>>();
        hues.sort_by(|x, y| x.partial_cmp(y).unwrap());
        assert!((hues[0] - 0.0).abs() < 5.0 && (hues[1] - 225.0).abs() < 10.0, "hues {hues:?}");
    }

    #[test]
    fn red_wallpaper_yields_red_accent_and_blue_slot() {
        let img = image::RgbImage::from_fn(64, 64, |x, _| if x < 48 { image::Rgb([225u8, 45, 45]) } else { image::Rgb([45, 60, 205]) });
        let path = std::env::temp_dir().join(format!("thm-test-red-{}.png", std::process::id()));
        img.save(&path).unwrap();
        let colors = extract(&path, false).unwrap();
        std::fs::remove_file(&path).ok();
        let (h, s, _) = to_hsv(hex(&colors["accent"]));
        assert!(hue_dist(h, 0.0) < 30.0 && s > 0.5, "accent hue {h} s={s}");
        let bh = to_hsv(hex(&colors["blue"])).0;
        assert!(hue_dist(bh.rem_euclid(360.0), 240.0) < 40.0, "blue slot hue {bh}");
    }

    #[test]
    fn grayscale_wallpaper_falls_back_to_neutral() {
        let img = image::RgbImage::from_fn(64, 64, |_, _| image::Rgb([128u8, 128, 128]));
        let path = std::env::temp_dir().join(format!("thm-test-gray-{}.png", std::process::id()));
        img.save(&path).unwrap();
        let colors = extract(&path, false).unwrap();
        std::fs::remove_file(&path).ok();
        let (_, s, _) = to_hsv(hex(&colors["accent"]));
        assert!(s < 0.25, "expected neutral accent, got s={s}");
        for k in ["red", "yellow", "green", "cyan", "blue", "magenta"] {
            assert!(colors.contains_key(k), "missing {k}");
        }
    }

    #[test]
    fn single_hue_clusters_still_fill_all_six_slots() {
        let m = build(&[Cluster { c: (0.85, 0.3, 0.25), w: 1.0 }], false);
        for k in ["red", "yellow", "green", "cyan", "blue", "magenta"] {
            assert!(m.contains_key(k), "missing {k}");
        }
        assert!(m.contains_key("accent") && m.contains_key("on_accent") && m.contains_key("bg"));
    }

    #[test]
    fn light_base_contrast_holds() {
        let m = build(&[Cluster { c: (0.3, 0.6, 0.85), w: 1.0 }], true);
        for k in ["accent", "red", "green", "yellow", "cyan", "blue", "magenta"] {
            assert!(crate::engine::color::contrast(crate::engine::color::hex(&m[k]), crate::engine::color::hex(&m["bg"])) >= 3.4, "{k} too dim on light bg");
        }
    }
}
