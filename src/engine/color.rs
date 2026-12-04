//! Color math: hex/RGB/HSV conversion, WCAG luminance & contrast, mixing, contrast fixing.

pub type Rgb = (f64, f64, f64);

pub fn hex(h: &str) -> Rgb {
    let h = h.trim_start_matches('#');
    let n = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(128) as f64 / 255.0;
    (n(0), n(2), n(4))
}

pub fn to_hex(c: Rgb) -> String {
    let b = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.0), b(c.1), b(c.2))
}

pub fn to_hsv(c: Rgb) -> (f64, f64, f64) {
    let (mx, mn) = (c.0.max(c.1).max(c.2), c.0.min(c.1).min(c.2));
    let d = mx - mn;
    let h = if d == 0.0 {
        0.0
    } else if mx == c.0 {
        60.0 * ((c.1 - c.2) / d).rem_euclid(6.0)
    } else if mx == c.1 {
        60.0 * ((c.2 - c.0) / d + 2.0)
    } else {
        60.0 * ((c.0 - c.1) / d + 4.0)
    };
    (h, if mx == 0.0 { 0.0 } else { d / mx }, mx)
}

pub fn from_hsv(h: f64, s: f64, v: f64) -> Rgb {
    let h = h.rem_euclid(360.0);
    let (c, x) = (v * s, v * s * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs()));
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (r + m, g + m, b + m)
}

fn lin(c: f64) -> f64 {
    if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn lum(c: Rgb) -> f64 {
    0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
}

pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

pub fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

/// Raise (dark bg) or lower (light bg) brightness, then wash toward the opposite
/// pole, until the color reads against `bg`. Callers pass s already raised as needed;
/// no saturation floor here so the neutral fallback stays gray.
pub fn readable(h: f64, s: f64, v: f64, bg: Rgb, min: f64) -> Rgb {
    let (mut s, mut v) = (s.min(0.95), v);
    let light_bg = lum(bg) > 0.5;
    for _ in 0..40 {
        let c = from_hsv(h, s, v);
        if contrast(c, bg) >= min {
            return c;
        }
        if (light_bg && v <= 0.0) || (!light_bg && v >= 1.0) {
            break;
        }
        v = if light_bg { (v - 0.03).max(0.0) } else { (v + 0.03).min(1.0) };
        s = (s - 0.01).max(0.0);
    }
    // pure blues stay dim even at the pole: wash toward it until the contrast is there
    let wash_to = if light_bg { (0.0, 0.0, 0.0) } else { (1.0, 1.0, 1.0) };
    let mut c = from_hsv(h, s, v);
    for _ in 0..20 {
        if contrast(c, bg) >= min {
            break;
        }
        c = mix(c, wash_to, 0.06);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        assert_eq!(hex("#ff0000"), (1.0, 0.0, 0.0));
        assert_eq!(to_hex((1.0, 0.0, 0.0)), "#ff0000");
        assert_eq!(to_hex(hex("#5294e2")), "#5294e2");
    }

    #[test]
    fn hsv_roundtrip() {
        for h in [0.0, 60.0, 137.5, 240.0, 359.0] {
            let c = from_hsv(h, 0.8, 0.7);
            let (h2, s2, v2) = to_hsv(c);
            assert!((h - h2).abs() < 1e-6, "hue {h} -> {h2}");
            assert!((s2 - 0.8).abs() < 1e-6 && (v2 - 0.7).abs() < 1e-6);
        }
    }

    #[test]
    fn contrast_extremes() {
        assert!((contrast((0.0, 0.0, 0.0), (1.0, 1.0, 1.0)) - 21.0).abs() < 0.1);
        assert!(contrast((0.5, 0.5, 0.5), (0.5, 0.5, 0.5)) < 1.01);
    }

    #[test]
    fn pure_blue_reaches_contrast_floor() {
        let bg = hex("#0f1115");
        assert!(contrast(readable(248.0, 0.84, 0.75, bg, 3.4), bg) >= 3.4);
    }
}
