//! Colour utilities: hex normalization, HSV<->RGB conversion, WCAG 2.2 contrast checks,
//! and the Drafting Desk default pastel swatch palette.

pub const PAPER_HEX: &str = "#F7F6F1";
pub const INK_HEX: &str = "#1B2530";

pub const MAX_PALETTE: usize = 12;
pub const MAX_RECENTS: usize = 6;

/// WCAG 2.2 non-text / graphic contrast advisory threshold against drafting ink.
pub const LOW_CONTRAST_ENTER: f64 = 3.0;
/// Upper hysteresis threshold to prevent flicker while dragging the custom colour picker.
pub const LOW_CONTRAST_EXIT: f64 = 3.3;

/// Five named pastel swatches (lightness-separated, >= 3:1 against ink).
pub const PRESET_SWATCHES: &[(&str, &str)] = &[
    ("Sage", "#C9D6BF"),
    ("Powder blue", "#BCCFDD"),
    ("Blush", "#E3BFB3"),
    ("Sand", "#E6D3A3"),
    ("Lilac", "#CFC0D9"),
];

/// Validate and normalize a 3-digit or 6-digit hex colour string into uppercase `#RRGGBB`.
pub fn normalize_hex(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let raw = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if raw.len() == 3 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(7);
        out.push('#');
        for ch in raw.chars() {
            let up = ch.to_ascii_uppercase();
            out.push(up);
            out.push(up);
        }
        return Some(out);
    }
    if raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{}", raw.to_ascii_uppercase()));
    }
    None
}

pub fn hex_to_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let norm = normalize_hex(hex)?;
    let bytes = &norm.as_bytes()[1..];
    let r = u8::from_str_radix(std::str::from_utf8(&bytes[0..2]).ok()?, 16).ok()?;
    let g = u8::from_str_radix(std::str::from_utf8(&bytes[2..4]).ok()?, 16).ok()?;
    let b = u8::from_str_radix(std::str::from_utf8(&bytes[4..6]).ok()?, 16).ok()?;
    Some((r, g, b))
}

pub fn rgb_to_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Convert RGB (0..=255) to HSV (`h` in 0.0..360.0, `s` in 0.0..=1.0, `v` in 0.0..=1.0).
pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let h = if delta <= 1e-6 {
        0.0
    } else if (max - rf).abs() <= 1e-6 {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() <= 1e-6 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };

    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.clamp(0.0, 360.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// Convert HSV (`h` in 0.0..=360.0, `s` in 0.0..=1.0, `v` in 0.0..=1.0) to RGB.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;

    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };

    let to_u8 = |ch: f32| ((ch + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    (to_u8(r1), to_u8(g1), to_u8(b1))
}

/// WCAG 2.2 sRGB relative luminance.
pub fn relative_luminance(r: u8, g: u8, b: u8) -> f64 {
    fn channel(c: u8) -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

pub fn contrast_ratio_rgb(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let la = relative_luminance(a.0, a.1, a.2);
    let lb = relative_luminance(b.0, b.1, b.2);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn contrast_against_ink(hex: &str) -> f64 {
    let Some(rgb) = hex_to_rgb(hex) else {
        return 21.0;
    };
    let ink = hex_to_rgb(INK_HEX).unwrap_or((27, 37, 48));
    contrast_ratio_rgb(rgb, ink)
}

pub fn is_low_contrast_against_ink(hex: &str) -> bool {
    contrast_against_ink(hex) < LOW_CONTRAST_ENTER
}

pub fn is_low_contrast_hysteresis(hex: &str, was_low: bool) -> bool {
    let ratio = contrast_against_ink(hex);
    if was_low {
        ratio < LOW_CONTRAST_EXIT
    } else {
        ratio < LOW_CONTRAST_ENTER
    }
}
