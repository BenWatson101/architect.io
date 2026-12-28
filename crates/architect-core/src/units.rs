//! Canonical-meter unit formatting and parsing (INV7).
//!
//! All geometry is stored canonically in f64 meters; unit conversion happens
//! strictly at the display and numeric-input boundaries.

use serde::{Deserialize, Serialize};
use std::fmt;

pub const METERS_PER_FOOT: f64 = 0.3048;
pub const METERS_PER_INCH: f64 = 0.0254;
pub const SQ_FEET_PER_SQ_METER: f64 = 1.0 / (METERS_PER_FOOT * METERS_PER_FOOT);

pub const GRID_PRESETS_METERS: &[f64] = &[0.5, 1.0, 2.0, 5.0];
pub const MIN_GRID_STEP_M: f64 = 0.001; // 1 mm
pub const MAX_GRID_STEP_M: f64 = 100.0; // 100 m

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnitSystem {
    #[default]
    Meters,
    Centimeters,
    Millimeters,
    FeetInches,
}

impl UnitSystem {
    pub const ALL: &'static [UnitSystem] = &[
        UnitSystem::Meters,
        UnitSystem::Centimeters,
        UnitSystem::Millimeters,
        UnitSystem::FeetInches,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UnitSystem::Meters => "Meters (m)",
            UnitSystem::Centimeters => "Centimeters (cm)",
            UnitSystem::Millimeters => "Millimeters (mm)",
            UnitSystem::FeetInches => "Feet + Inches (ft)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            UnitSystem::Meters => "m",
            UnitSystem::Centimeters => "cm",
            UnitSystem::Millimeters => "mm",
            UnitSystem::FeetInches => "ft+in",
        }
    }

    /// Areas remain m² for metric units (m, cm, mm) and ft² for ft+in.
    pub fn area_suffix(self) -> &'static str {
        match self {
            UnitSystem::FeetInches => "ft²",
            _ => "m²",
        }
    }
}

impl fmt::Display for UnitSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

fn format_feet_inches_parts(meters: f64, unicode: bool) -> String {
    let neg = meters < -1e-9;
    let total_eighths = ((meters.abs() / METERS_PER_INCH) * 8.0).round() as i64;
    let total_inches = total_eighths / 8;
    let rem_eighths = (total_eighths % 8) as usize;
    let feet = total_inches / 12;
    let inches = total_inches % 12;

    let frac_str = if unicode {
        match rem_eighths {
            1 => "⅛",
            2 => "¼",
            3 => "⅜",
            4 => "½",
            5 => "⅝",
            6 => "¾",
            7 => "⅞",
            _ => "",
        }
    } else {
        match rem_eighths {
            1 => " 1/8",
            2 => " 1/4",
            3 => " 3/8",
            4 => " 1/2",
            5 => " 5/8",
            6 => " 3/4",
            7 => " 7/8",
            _ => "",
        }
    };

    let sign = if neg { "-" } else { "" };
    if unicode {
        format!("{sign}{feet}′-{inches}{frac_str}″")
    } else {
        format!("{sign}{feet}' {inches}{frac_str}\"")
    }
}

/// Human-readable formatted length with unit suffix (for UI panels/status chrome).
pub fn format_length(meters: f64, unit: UnitSystem) -> String {
    match unit {
        UnitSystem::Meters => format!("{meters:.2} m"),
        UnitSystem::Centimeters => {
            let cm = meters * 100.0;
            if (cm - cm.round()).abs() < 0.05 {
                format!("{:.0} cm", cm.round())
            } else {
                format!("{cm:.1} cm")
            }
        }
        UnitSystem::Millimeters => {
            let mm = (meters * 1000.0).round();
            format!("{mm:.0} mm")
        }
        UnitSystem::FeetInches => format_feet_inches_parts(meters, true),
    }
}

/// Compact length with no space between number and unit (for canvas & exports).
pub fn format_length_compact(meters: f64, unit: UnitSystem) -> String {
    match unit {
        UnitSystem::Meters => format!("{meters:.2}m"),
        UnitSystem::Centimeters => {
            let cm = meters * 100.0;
            if (cm - cm.round()).abs() < 0.05 {
                format!("{:.0}cm", cm.round())
            } else {
                format!("{cm:.1}cm")
            }
        }
        UnitSystem::Millimeters => {
            let mm = (meters * 1000.0).round();
            format!("{mm:.0}mm")
        }
        UnitSystem::FeetInches => format_feet_inches_parts(meters, true),
    }
}

/// Editable length text for inspector numeric fields.
pub fn format_length_input(meters: f64, unit: UnitSystem) -> String {
    match unit {
        UnitSystem::Meters => format!("{meters:.2}"),
        UnitSystem::Centimeters => {
            let cm = meters * 100.0;
            if (cm - cm.round()).abs() < 0.05 {
                format!("{:.0}", cm.round())
            } else {
                format!("{cm:.1}")
            }
        }
        UnitSystem::Millimeters => format!("{:.0}", (meters * 1000.0).round()),
        UnitSystem::FeetInches => format_feet_inches_parts(meters, false),
    }
}

/// Compact grid-step label rendered in the active display unit.
pub fn format_grid_step(meters: f64, unit: UnitSystem) -> String {
    match unit {
        UnitSystem::Meters => {
            if (meters - meters.round()).abs() < 1e-6 {
                format!("{:.0} m", meters.round())
            } else if ((meters * 10.0) - (meters * 10.0).round()).abs() < 1e-6 {
                format!("{meters:.1} m")
            } else if ((meters * 100.0) - (meters * 100.0).round()).abs() < 1e-6 {
                format!("{meters:.2} m")
            } else {
                format!("{meters:.3} m")
            }
        }
        UnitSystem::Centimeters => {
            let cm = meters * 100.0;
            if (cm - cm.round()).abs() < 0.05 {
                format!("{:.0} cm", cm.round())
            } else {
                format!("{cm:.1} cm")
            }
        }
        UnitSystem::Millimeters => format!("{:.0} mm", (meters * 1000.0).round()),
        UnitSystem::FeetInches => format_feet_inches_parts(meters, true),
    }
}

/// Formatted area readout (`m²` for metric, `ft²` for imperial) for UI panels/status chrome.
pub fn format_area(sq_meters: f64, unit: UnitSystem) -> String {
    match unit {
        UnitSystem::FeetInches => format!("{:.2} ft²", sq_meters * SQ_FEET_PER_SQ_METER),
        _ => format!("{sq_meters:.2} m²"),
    }
}

/// Compact area readout with no space between number and unit (for canvas & exports).
pub fn format_area_compact(sq_meters: f64, unit: UnitSystem) -> String {
    match unit {
        UnitSystem::FeetInches => format!("{:.2}ft²", sq_meters * SQ_FEET_PER_SQ_METER),
        _ => format!("{sq_meters:.2}m²"),
    }
}

/// Editable area number for the locked-area field.
pub fn format_area_input(sq_meters: f64, unit: UnitSystem) -> String {
    match unit {
        UnitSystem::FeetInches => format!("{:.2}", sq_meters * SQ_FEET_PER_SQ_METER),
        _ => format!("{sq_meters:.2}"),
    }
}

/// Parse a simple decimal or mixed fraction (e.g. `6`, `6.5`, `6 1/2`, `3/8`).
fn parse_number_or_fraction(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = s.parse::<f64>() {
        return v.is_finite().then_some(v);
    }
    let parts: Vec<&str> = s.split_whitespace().collect();
    match parts.as_slice() {
        [frac] if frac.contains('/') => parse_fraction(frac),
        [whole, frac] if frac.contains('/') => {
            let w: f64 = whole.parse().ok()?;
            let f = parse_fraction(frac)?;
            let sign = if w < 0.0 || whole.starts_with('-') { -1.0 } else { 1.0 };
            let res = sign * (w.abs() + f.abs());
            res.is_finite().then_some(res)
        }
        _ => None,
    }
}

fn parse_fraction(s: &str) -> Option<f64> {
    let (num, den) = s.split_once('/')?;
    let n: f64 = num.trim().parse().ok()?;
    let d: f64 = den.trim().parse().ok()?;
    if !n.is_finite() || !d.is_finite() || d.abs() < 1e-12 {
        return None;
    }
    Some(n / d)
}

/// Parse a length string into canonical meters, honoring explicit suffixes (`m`, `cm`, `mm`,
/// `ft`, `'`, `′`, `in`, `"`, `″`) and feet-and-inches compound syntax (including fractions).
pub fn parse_length(input: &str, unit: UnitSystem) -> Option<f64> {
    let mut s = input.trim().to_string();
    if s.is_empty() {
        return None;
    }

    // Normalize unicode quotes and common unicode fraction glyphs.
    s = s
        .replace(['′', '’'], "'")
        .replace(['″', '”'], "\"")
        .replace('⅛', " 1/8")
        .replace('¼', " 1/4")
        .replace('⅜', " 3/8")
        .replace('½', " 1/2")
        .replace('⅝', " 5/8")
        .replace('¾', " 3/4")
        .replace('⅞', " 7/8");

    let lower = s.to_ascii_lowercase();

    // Check explicit metric suffixes first.
    if let Some(num) = lower.strip_suffix("mm") {
        let v = num.trim().parse::<f64>().ok()?;
        return v.is_finite().then_some(v / 1000.0);
    }
    if let Some(num) = lower.strip_suffix("cm") {
        let v = num.trim().parse::<f64>().ok()?;
        return v.is_finite().then_some(v / 100.0);
    }
    if let Some(num) = lower.strip_suffix('m')
        && !num.ends_with(|c: char| c.is_ascii_alphabetic()) {
            let v = num.trim().parse::<f64>().ok()?;
            return v.is_finite().then_some(v);
        }

    // Check feet / inches syntax: e.g. `12' 6 1/2"`, `12'-6"`, `12ft 6in`, `12.5'`, `18"`, `-3' 4"`.
    let has_ft = lower.contains('\'') || lower.contains("ft");
    let has_in = lower.contains('"') || lower.contains("in");
    if has_ft || has_in {
        let trimmed = lower.trim();
        let (neg, rest) = if let Some(r) = trimmed.strip_prefix('-') {
            (true, r.trim())
        } else if let Some(r) = trimmed.strip_prefix('+') {
            (false, r.trim())
        } else {
            (false, trimmed)
        };

        let normalized = rest.replace("ft", "'").replace("in", "\"");
        let (feet_val, inch_val) = if let Some((ft_part, after_ft)) = normalized.split_once('\'') {
            let ft = if ft_part.trim().is_empty() {
                0.0
            } else {
                parse_number_or_fraction(ft_part)?
            };
            let rem = after_ft
                .trim()
                .trim_start_matches('-')
                .trim()
                .trim_end_matches('"')
                .trim();
            let inches = if rem.is_empty() {
                0.0
            } else {
                parse_number_or_fraction(rem)?
            };
            (ft, inches)
        } else {
            // Inches only
            let in_part = normalized.trim_end_matches('"').trim();
            (0.0, parse_number_or_fraction(in_part)?)
        };

        let meters = feet_val * METERS_PER_FOOT + inch_val * METERS_PER_INCH;
        if !meters.is_finite() {
            return None;
        }
        return Some(if neg { -meters } else { meters });
    }

    // Bare number interpreted in the active display unit.
    let val = parse_number_or_fraction(&lower)?;
    let meters = match unit {
        UnitSystem::Meters => val,
        UnitSystem::Centimeters => val / 100.0,
        UnitSystem::Millimeters => val / 1000.0,
        UnitSystem::FeetInches => val * METERS_PER_FOOT,
    };
    meters.is_finite().then_some(meters)
}

/// Parse a positive area string into canonical square meters.
pub fn parse_area(input: &str, unit: UnitSystem) -> Option<f64> {
    let lower = input
        .trim()
        .to_ascii_lowercase()
        .replace('²', "2");
    if lower.is_empty() {
        return None;
    }

    let (num_str, is_imperial) = if let Some(s) = lower.strip_suffix("sq ft") {
        (s.trim(), true)
    } else if let Some(s) = lower.strip_suffix("sqft") {
        (s.trim(), true)
    } else if let Some(s) = lower.strip_suffix("ft2") {
        (s.trim(), true)
    } else if let Some(s) = lower.strip_suffix("sq m") {
        (s.trim(), false)
    } else if let Some(s) = lower.strip_suffix("sqm") {
        (s.trim(), false)
    } else if let Some(s) = lower.strip_suffix("m2") {
        (s.trim(), false)
    } else {
        (lower.as_str(), matches!(unit, UnitSystem::FeetInches))
    };

    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    let sqm = if is_imperial {
        val / SQ_FEET_PER_SQ_METER
    } else {
        val
    };
    (sqm.is_finite() && sqm > 0.0).then_some(sqm)
}
