//! Architectural sheet exporter: Vector SVG, High-DPI PNG (via resvg/tiny-skia),
//! and Multi-Page Vector PDF 1.4 (pure Rust, zero external runtime dependencies).
//!
//! Supports single-floor sheets, multi-page PDFs, combined multi-floor presentation boards
//! (SVG/PNG at a unified true scale), and batch per-floor file export to a folder.

use crate::color::hex_to_rgb;
use crate::geometry::{
    compute_leader_elbow_box, multiline_text_metrics, symbol_primitives, text_lines,
    SymbolPrimitive, AREA_EPS,
};
use crate::model::{
    Annotation, AnnotationKind, AppSettings, ArrowEnd, BBox, Floor, Footprint, PresenceRole,
    Project, ShapeGeometry, Vec2,
};
use crate::units::{format_area_compact, UnitSystem, METERS_PER_FOOT};
use std::fmt::{self, Write as _};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const SVG_SHEET_W: f64 = 1200.0;
const SVG_SHEET_H: f64 = 850.0;
const SVG_SINGLE_MARGIN: f64 = 28.0;
const SVG_SINGLE_TITLE_H: f64 = 66.0;

const COMBINED_MARGIN: f64 = 28.0;
const COMBINED_GAP: f64 = 20.0;
const COMBINED_CELL_W: f64 = 1120.0;
const COMBINED_CELL_H_TWO: f64 = 760.0;
const COMBINED_CELL_H_GRID: f64 = 680.0;
const COMBINED_PANEL_HEADER_H: f64 = 34.0;
const COMBINED_TITLE_H: f64 = 68.0;
const MAX_PNG_EDGE_PX: f64 = 4800.0;

/// PDF points per real-world meter at 1:1 scale (1 in = 25.4 mm = 72 pt).
pub const PDF_PT_PER_M_AT_1_1: f64 = 72_000.0 / 25.4;
/// CSS SVG pixels per real-world meter at 1:1 scale (96 DPI: 1 in = 25.4 mm = 96 px).
pub const SVG_PX_PER_M_AT_1_1: f64 = 96_000.0 / 25.4;
const MIN_PDF_PAGE_PT: f64 = 144.0; // 2 in (50.8 mm)
const MAX_PDF_PAGE_PT: f64 = 14_400.0; // 200 in (5080 mm, PDF 1.4 limit)
const MIN_CUSTOM_SCALE_DENOM: f64 = 0.1;
const MAX_CUSTOM_SCALE_DENOM: f64 = 100_000.0;

/// Standard architectural scale denominators (`1:N`) offered in the Export dialog.
/// Beyond `1:350` (and beyond `1:500` in Auto mode), standard scales increase in steps of 50.
pub const STANDARD_EXPORT_SCALES: &[u32] = &[
    5, 10, 25, 50, 75, 100, 150, 200, 250, 300, 350, 400, 450, 500,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaperUnit {
    Millimeters,
    Centimeters,
    Inches,
    Feet,
    Meters,
    Points,
}

impl PaperUnit {
    pub const ALL: &'static [PaperUnit] = &[
        PaperUnit::Millimeters,
        PaperUnit::Centimeters,
        PaperUnit::Inches,
        PaperUnit::Feet,
        PaperUnit::Meters,
        PaperUnit::Points,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            PaperUnit::Millimeters => "mm",
            PaperUnit::Centimeters => "cm",
            PaperUnit::Inches => "in",
            PaperUnit::Feet => "ft",
            PaperUnit::Meters => "m",
            PaperUnit::Points => "pt",
        }
    }

    pub fn to_points(self, value: f64) -> f64 {
        match self {
            PaperUnit::Millimeters => value * (72.0 / 25.4),
            PaperUnit::Centimeters => value * (720.0 / 25.4),
            PaperUnit::Inches => value * 72.0,
            PaperUnit::Feet => value * 864.0,
            PaperUnit::Meters => value * (72_000.0 / 25.4),
            PaperUnit::Points => value,
        }
    }

    pub fn from_points(self, pt: f64) -> f64 {
        match self {
            PaperUnit::Millimeters => pt * (25.4 / 72.0),
            PaperUnit::Centimeters => pt * (25.4 / 720.0),
            PaperUnit::Inches => pt / 72.0,
            PaperUnit::Feet => pt / 864.0,
            PaperUnit::Meters => pt * (25.4 / 72_000.0),
            PaperUnit::Points => pt,
        }
    }

    pub fn format_dimension(self, value: f64) -> String {
        let dec = match self {
            PaperUnit::Millimeters | PaperUnit::Points => 1,
            PaperUnit::Centimeters | PaperUnit::Inches => 2,
            PaperUnit::Feet | PaperUnit::Meters => 3,
        };
        format_trimmed(value, dec)
    }
}

impl fmt::Display for PaperUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PaperUnit::Millimeters => f.write_str("Millimetres (mm)"),
            PaperUnit::Centimeters => f.write_str("Centimetres (cm)"),
            PaperUnit::Inches => f.write_str("Inches (in)"),
            PaperUnit::Feet => f.write_str("Feet (ft)"),
            PaperUnit::Meters => f.write_str("Metres (m)"),
            PaperUnit::Points => f.write_str("Points (pt)"),
        }
    }
}

fn format_trimmed(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageOrientation {
    Landscape,
    Portrait,
}

impl PageOrientation {
    pub fn label(self) -> &'static str {
        match self {
            PageOrientation::Landscape => "Landscape",
            PageOrientation::Portrait => "Portrait",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSizePreset {
    AnsiA,
    AnsiB,
    AnsiC,
    AnsiD,
    AnsiE,
    IsoA4,
    IsoA3,
    IsoA2,
    IsoA1,
    IsoA0,
    IsoB4,
    IsoB3,
    IsoB2,
    IsoB1,
    ArchA,
    ArchB,
    ArchC,
    ArchD,
    ArchE,
    ArchE1,
    ArchE2,
    ArchE3,
    Custom,
}

impl PageSizePreset {
    pub const ALL: &'static [PageSizePreset] = &[
        PageSizePreset::AnsiA,
        PageSizePreset::AnsiB,
        PageSizePreset::AnsiC,
        PageSizePreset::AnsiD,
        PageSizePreset::AnsiE,
        PageSizePreset::IsoA4,
        PageSizePreset::IsoA3,
        PageSizePreset::IsoA2,
        PageSizePreset::IsoA1,
        PageSizePreset::IsoA0,
        PageSizePreset::IsoB4,
        PageSizePreset::IsoB3,
        PageSizePreset::IsoB2,
        PageSizePreset::IsoB1,
        PageSizePreset::ArchA,
        PageSizePreset::ArchB,
        PageSizePreset::ArchC,
        PageSizePreset::ArchD,
        PageSizePreset::ArchE,
        PageSizePreset::ArchE1,
        PageSizePreset::ArchE2,
        PageSizePreset::ArchE3,
        PageSizePreset::Custom,
    ];

    pub fn short_name(self) -> &'static str {
        match self {
            PageSizePreset::AnsiA => "ANSI A",
            PageSizePreset::AnsiB => "ANSI B",
            PageSizePreset::AnsiC => "ANSI C",
            PageSizePreset::AnsiD => "ANSI D",
            PageSizePreset::AnsiE => "ANSI E",
            PageSizePreset::IsoA4 => "ISO A4",
            PageSizePreset::IsoA3 => "ISO A3",
            PageSizePreset::IsoA2 => "ISO A2",
            PageSizePreset::IsoA1 => "ISO A1",
            PageSizePreset::IsoA0 => "ISO A0",
            PageSizePreset::IsoB4 => "ISO B4",
            PageSizePreset::IsoB3 => "ISO B3",
            PageSizePreset::IsoB2 => "ISO B2",
            PageSizePreset::IsoB1 => "ISO B1",
            PageSizePreset::ArchA => "ARCH A",
            PageSizePreset::ArchB => "ARCH B",
            PageSizePreset::ArchC => "ARCH C",
            PageSizePreset::ArchD => "ARCH D",
            PageSizePreset::ArchE => "ARCH E",
            PageSizePreset::ArchE1 => "ARCH E1",
            PageSizePreset::ArchE2 => "ARCH E2",
            PageSizePreset::ArchE3 => "ARCH E3",
            PageSizePreset::Custom => "Custom",
        }
    }

    /// Portrait `(short_edge_pt, long_edge_pt)` for standard sheets, or `None` for `Custom`.
    pub fn portrait_dimensions_pt(self) -> Option<(f64, f64)> {
        let mm = |w: f64, h: f64| {
            (
                PaperUnit::Millimeters.to_points(w),
                PaperUnit::Millimeters.to_points(h),
            )
        };
        let inch = |w: f64, h: f64| {
            (
                PaperUnit::Inches.to_points(w),
                PaperUnit::Inches.to_points(h),
            )
        };
        match self {
            PageSizePreset::AnsiA => Some(inch(8.5, 11.0)),
            PageSizePreset::AnsiB => Some(inch(11.0, 17.0)),
            PageSizePreset::AnsiC => Some(inch(17.0, 22.0)),
            PageSizePreset::AnsiD => Some(inch(22.0, 34.0)),
            PageSizePreset::AnsiE => Some(inch(34.0, 44.0)),
            PageSizePreset::IsoA4 => Some(mm(210.0, 297.0)),
            PageSizePreset::IsoA3 => Some(mm(297.0, 420.0)),
            PageSizePreset::IsoA2 => Some(mm(420.0, 594.0)),
            PageSizePreset::IsoA1 => Some(mm(594.0, 841.0)),
            PageSizePreset::IsoA0 => Some(mm(841.0, 1189.0)),
            PageSizePreset::IsoB4 => Some(mm(250.0, 353.0)),
            PageSizePreset::IsoB3 => Some(mm(353.0, 500.0)),
            PageSizePreset::IsoB2 => Some(mm(500.0, 707.0)),
            PageSizePreset::IsoB1 => Some(mm(707.0, 1000.0)),
            PageSizePreset::ArchA => Some(inch(9.0, 12.0)),
            PageSizePreset::ArchB => Some(inch(12.0, 18.0)),
            PageSizePreset::ArchC => Some(inch(18.0, 24.0)),
            PageSizePreset::ArchD => Some(inch(24.0, 36.0)),
            PageSizePreset::ArchE => Some(inch(36.0, 48.0)),
            PageSizePreset::ArchE1 => Some(inch(30.0, 42.0)),
            PageSizePreset::ArchE2 => Some(inch(26.0, 38.0)),
            PageSizePreset::ArchE3 => Some(inch(27.0, 39.0)),
            PageSizePreset::Custom => None,
        }
    }
}

impl fmt::Display for PageSizePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageSizePreset::AnsiA => f.write_str("ANSI A : 8.5 × 11 in"),
            PageSizePreset::AnsiB => f.write_str("ANSI B : 11 × 17 in"),
            PageSizePreset::AnsiC => f.write_str("ANSI C : 17 × 22 in"),
            PageSizePreset::AnsiD => f.write_str("ANSI D : 22 × 34 in"),
            PageSizePreset::AnsiE => f.write_str("ANSI E : 34 × 44 in"),
            PageSizePreset::IsoA4 => f.write_str("ISO A4 : 210 × 297 mm"),
            PageSizePreset::IsoA3 => f.write_str("ISO A3 : 297 × 420 mm"),
            PageSizePreset::IsoA2 => f.write_str("ISO A2 : 420 × 594 mm"),
            PageSizePreset::IsoA1 => f.write_str("ISO A1 : 594 × 841 mm"),
            PageSizePreset::IsoA0 => f.write_str("ISO A0 : 841 × 1189 mm"),
            PageSizePreset::IsoB4 => f.write_str("ISO B4 : 250 × 353 mm"),
            PageSizePreset::IsoB3 => f.write_str("ISO B3 : 353 × 500 mm"),
            PageSizePreset::IsoB2 => f.write_str("ISO B2 : 500 × 707 mm"),
            PageSizePreset::IsoB1 => f.write_str("ISO B1 : 707 × 1000 mm"),
            PageSizePreset::ArchA => f.write_str("ARCH A : 9 × 12 in"),
            PageSizePreset::ArchB => f.write_str("ARCH B : 12 × 18 in"),
            PageSizePreset::ArchC => f.write_str("ARCH C : 18 × 24 in"),
            PageSizePreset::ArchD => f.write_str("ARCH D : 24 × 36 in"),
            PageSizePreset::ArchE => f.write_str("ARCH E : 36 × 48 in"),
            PageSizePreset::ArchE1 => f.write_str("ARCH E1 : 30 × 42 in"),
            PageSizePreset::ArchE2 => f.write_str("ARCH E2 : 26 × 38 in"),
            PageSizePreset::ArchE3 => f.write_str("ARCH E3 : 27 × 39 in"),
            PageSizePreset::Custom => f.write_str("Custom…"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageSizeSpec {
    pub preset: PageSizePreset,
    pub orientation: PageOrientation,
    pub custom_w: f64,
    pub custom_h: f64,
    pub custom_unit: PaperUnit,
}

impl Default for PageSizeSpec {
    fn default() -> Self {
        Self {
            preset: PageSizePreset::IsoA4,
            orientation: PageOrientation::Landscape,
            custom_w: 29.7,
            custom_h: 21.0,
            custom_unit: PaperUnit::Centimeters,
        }
    }
}

impl PageSizeSpec {
    /// Resolve page dimensions `(width_pt, height_pt)` in PDF points (1/72 inch).
    pub fn dimensions_pt(&self) -> Result<(f64, f64), String> {
        if let Some((short, long)) = self.preset.portrait_dimensions_pt() {
            return Ok(match self.orientation {
                PageOrientation::Landscape => (long, short),
                PageOrientation::Portrait => (short, long),
            });
        }
        if !self.custom_w.is_finite()
            || !self.custom_h.is_finite()
            || self.custom_w <= 0.0
            || self.custom_h <= 0.0
        {
            return Err("Custom page width and height must be positive numbers".into());
        }
        let w_pt = self.custom_unit.to_points(self.custom_w);
        let h_pt = self.custom_unit.to_points(self.custom_h);
        if w_pt < MIN_PDF_PAGE_PT || h_pt < MIN_PDF_PAGE_PT {
            let min_val = self.custom_unit.format_dimension(self.custom_unit.from_points(MIN_PDF_PAGE_PT));
            return Err(format!(
                "Custom page dimensions must be at least {min_val} {}",
                self.custom_unit.short_label()
            ));
        }
        if w_pt > MAX_PDF_PAGE_PT || h_pt > MAX_PDF_PAGE_PT {
            let max_val = self.custom_unit.format_dimension(self.custom_unit.from_points(MAX_PDF_PAGE_PT));
            return Err(format!(
                "Custom page dimensions cannot exceed {max_val} {} (PDF 1.4 limit)",
                self.custom_unit.short_label()
            ));
        }
        Ok((w_pt, h_pt))
    }

    /// Compact human-readable sheet label for the spec bar and PDF title block footer.
    pub fn summary_label(&self) -> String {
        if self.preset == PageSizePreset::Custom {
            format!(
                "Custom {} × {} {}",
                self.custom_unit.format_dimension(self.custom_w),
                self.custom_unit.format_dimension(self.custom_h),
                self.custom_unit.short_label()
            )
        } else {
            format!("{} {}", self.preset.short_name(), self.orientation.label())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExportScale {
    /// Automatically choose the smallest standard scale (`1:5, 1:10, 1:25, 1:50, 1:75, 1:100, 1:150, ... +50`)
    /// that fits every floor cleanly on the sheet at one uniform scale.
    Auto,
    /// Fixed standard architectural scale `1:N`.
    Preset(u32),
    /// User-entered custom architectural scale `1:N`.
    Custom(f64),
}

impl ExportScale {
    pub fn is_auto(self) -> bool {
        matches!(self, ExportScale::Auto)
    }

    pub fn manual_denominator(self) -> Option<f64> {
        match self {
            ExportScale::Auto => None,
            ExportScale::Preset(n) => Some(f64::from(n)),
            ExportScale::Custom(n) => Some(n),
        }
    }
}

/// Choose the smallest standard scale denominator (`5, 10, 25, 50, 75, 100, 150, 200, 250, 300, 350, ... +50`)
/// that is `>= min_ratio`.
pub fn pick_auto_scale_denom(min_ratio: f64) -> f64 {
    let target = if min_ratio.is_finite() && min_ratio > 0.0 {
        min_ratio
    } else {
        5.0
    };
    for &s in STANDARD_EXPORT_SCALES {
        if f64::from(s) >= target - 1e-6 {
            return f64::from(s);
        }
    }
    let last = f64::from(*STANDARD_EXPORT_SCALES.last().unwrap_or(&500));
    let steps = ((target - last).max(0.0) / 50.0).ceil();
    last + steps * 50.0
}

/// Parse a user-typed custom scale denominator such as `"50"`, `"1:50"`, `"1 : 12.5"`, or `"48"`.
pub fn parse_scale_denominator(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a custom scale denominator (e.g. 50 or 1:50)".into());
    }
    let num_part = if let Some((lhs, rhs)) = trimmed.split_once(':') {
        let lhs_num: f64 = lhs
            .trim()
            .parse()
            .map_err(|_| "Scale format must be 1:N or a positive number N".to_string())?;
        if (lhs_num - 1.0).abs() > 1e-6 {
            return Err("Custom scale must start with 1: (e.g. 1:40 or 40)".into());
        }
        rhs.trim()
    } else {
        trimmed
    };
    let val: f64 = num_part
        .parse()
        .map_err(|_| "Custom scale must be a positive number (e.g. 40 or 1:40)".to_string())?;
    if !val.is_finite() || val < MIN_CUSTOM_SCALE_DENOM || val > MAX_CUSTOM_SCALE_DENOM {
        return Err(format!(
            "Custom scale denominator must be between {MIN_CUSTOM_SCALE_DENOM} and {MAX_CUSTOM_SCALE_DENOM:.0}"
        ));
    }
    Ok(val)
}

/// Format an architectural scale ratio `1:N` cleanly (`1:50`, `1:12.5`, etc.).
pub fn format_scale_ratio(denom: f64) -> String {
    if !denom.is_finite() || denom <= 0.0 {
        return "1:100".to_string();
    }
    if (denom - denom.round()).abs() < 1e-4 {
        format!("1:{}", denom.round() as u64)
    } else if ((denom * 10.0) - (denom * 10.0).round()).abs() < 1e-4 {
        format!("1:{denom:.1}")
    } else {
        format!("1:{denom:.2}")
    }
}

#[derive(Debug, Clone)]
pub struct FloorOverflowInfo {
    pub floor_name: String,
    pub floor_w_m: f64,
    pub floor_h_m: f64,
    pub needed_w_mm: f64,
    pub needed_h_mm: f64,
    pub avail_w_mm: f64,
    pub avail_h_mm: f64,
}

#[derive(Debug, Clone)]
pub struct ExportLayoutReport {
    /// Final scale denominator `1:N` used across every exported floor.
    pub resolved_scale_denom: f64,
    /// Smallest standard scale denominator (`1:5, 1:10, ..., +50`) that fits all project floors uniformly.
    pub auto_fit_scale_denom: f64,
    /// Smallest standard scale denominator that fits the currently exported floor(s) without clipping.
    pub suggested_fit_scale_denom: f64,
    /// True when user selected a non-automatic scale (`Preset` or `Custom`).
    pub is_manual_scale: bool,
    /// Exported floors that exceed the printable area at `resolved_scale_denom`.
    pub overflowing_floors: Vec<FloorOverflowInfo>,
    /// Validation error (e.g. invalid custom page dimensions or custom scale).
    pub validation_error: Option<String>,
}

impl ExportLayoutReport {
    pub fn has_overflow(&self) -> bool {
        self.is_manual_scale && !self.overflowing_floors.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Pdf,
    Png,
    Svg,
}

impl ExportFormat {
    pub const ALL: &'static [ExportFormat] = &[
        ExportFormat::Pdf,
        ExportFormat::Png,
        ExportFormat::Svg,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Pdf => "PDF (Vector)",
            ExportFormat::Png => "PNG (Image)",
            ExportFormat::Svg => "SVG (Vector)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Pdf => "pdf",
            ExportFormat::Png => "png",
            ExportFormat::Svg => "svg",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    /// Export only the currently active floor into one file.
    CurrentFloor,
    /// Export all floors into one file: multi-page PDF, or a combined presentation board for PNG/SVG.
    AllFloorsCombined,
    /// Export every floor into its own numbered file inside a chosen folder.
    AllFloorsSeparate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngScale {
    X1,
    X2,
    X3,
}

impl PngScale {
    pub fn factor(self) -> f32 {
        match self {
            PngScale::X1 => 1.0,
            PngScale::X2 => 2.0,
            PngScale::X3 => 3.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PngScale::X1 => "1×",
            PngScale::X2 => "2× (Hi-DPI)",
            PngScale::X3 => "3× (Print)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub scope: ExportScope,
    pub include_grid: bool,
    pub include_title_block: bool,
    pub include_trace_below: bool,
    /// Highlight locked room area numbers in bold green inside the room description.
    pub include_lock_badges: bool,
    /// Include per-floor markup annotations (lines, text, scribbles, highlighters, symbols).
    pub include_annotations: bool,
    pub png_scale: PngScale,
    /// Sheet paper size & orientation for PDF exports (presets + custom dimensions/units).
    pub page_size: PageSizeSpec,
    /// Architectural drawing scale (`Auto` fits all floors uniformly, or fixed `Preset`/`Custom`).
    pub scale: ExportScale,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Pdf,
            scope: ExportScope::CurrentFloor,
            include_grid: true,
            include_title_block: true,
            include_trace_below: false,
            include_lock_badges: false,
            include_annotations: true,
            png_scale: PngScale::X2,
            page_size: PageSizeSpec::default(),
            scale: ExportScale::Auto,
        }
    }
}

impl ExportOptions {
    /// Logical SVG dimensions `(w, h)` for the configured scope and floor count.
    pub fn svg_logical_dimensions(&self, floor_count: usize) -> (f64, f64) {
        if self.scope == ExportScope::AllFloorsCombined && floor_count > 1 {
            combined_sheet_dimensions(floor_count, self.include_title_block)
        } else {
            (SVG_SHEET_W, SVG_SHEET_H)
        }
    }

    /// Actual PNG raster dimensions `(w_px, h_px)` respecting the safe maximum edge cap.
    pub fn png_pixel_dimensions(&self, floor_count: usize) -> (u32, u32, f32) {
        let (lw, lh) = self.svg_logical_dimensions(floor_count);
        let desired = f64::from(self.png_scale.factor());
        let max_scale = (MAX_PNG_EDGE_PX / lw.max(lh)).min(desired).max(0.5);
        (
            (lw * max_scale).round() as u32,
            (lh * max_scale).round() as u32,
            max_scale as f32,
        )
    }
}

fn combined_grid_layout(floor_count: usize) -> (usize, usize, f64) {
    let n = floor_count.max(1);
    let cols = if n == 1 { 1 } else { 2 };
    let rows = n.div_ceil(cols);
    let cell_h = if rows == 1 {
        COMBINED_CELL_H_TWO
    } else {
        COMBINED_CELL_H_GRID
    };
    (cols, rows, cell_h)
}

fn combined_sheet_dimensions(floor_count: usize, include_title_block: bool) -> (f64, f64) {
    let (cols, rows, cell_h) = combined_grid_layout(floor_count);
    let title_h = if include_title_block {
        COMBINED_TITLE_H
    } else {
        0.0
    };
    let w = 2.0 * COMBINED_MARGIN
        + cols as f64 * COMBINED_CELL_W
        + (cols.saturating_sub(1)) as f64 * COMBINED_GAP;
    let h = 2.0 * COMBINED_MARGIN
        + rows as f64 * cell_h
        + (rows.saturating_sub(1)) as f64 * COMBINED_GAP
        + title_h
        + if include_title_block { COMBINED_GAP } else { 0.0 };
    (w, h)
}

fn floor_content_bbox(
    project: &Project,
    floor: &Floor,
    include_annotations: bool,
    include_trace_below: bool,
) -> Option<BBox> {
    let mut bounds: Option<BBox> = None;
    let mut push = |bb: BBox| {
        bounds = Some(match bounds {
            None => bb,
            Some(prev) => prev.union(bb),
        });
    };
    for pr in &floor.rooms {
        if let Some(fp) = project.footprint(&pr.fp_id) {
            push(fp.geometry.bbox());
        }
    }
    if include_annotations {
        for an in &floor.annotations {
            push(an.bbox_in_project(project, &floor.id));
        }
    }
    if include_trace_below
        && let Some(below) = project.floor_below(&floor.id)
    {
        for pr in &below.rooms {
            if let Some(fp) = project.footprint(&pr.fp_id) {
                push(fp.geometry.bbox());
            }
        }
    }
    bounds
}

fn floor_bbox_or_default(
    project: &Project,
    floor: &Floor,
    include_annotations: bool,
    include_trace_below: bool,
) -> BBox {
    floor_content_bbox(project, floor, include_annotations, include_trace_below).unwrap_or(BBox {
        x: -5.0,
        y: -3.5,
        w: 10.0,
        h: 7.0,
    })
}

/// Compute `(max_w_m, max_h_m)` across all non-empty floors in `indices`, falling back to `10 × 7 m`.
fn max_floor_envelope(
    project: &Project,
    indices: &[usize],
    include_annotations: bool,
    include_trace_below: bool,
) -> (f64, f64) {
    let mut max_w = 0.0_f64;
    let mut max_h = 0.0_f64;
    let mut any = false;
    for &idx in indices {
        if let Some(fl) = project.floors.get(idx)
            && let Some(bb) = floor_content_bbox(project, fl, include_annotations, include_trace_below)
        {
            max_w = max_w.max(bb.w);
            max_h = max_h.max(bb.h);
            any = true;
        }
    }
    if any {
        (max_w.max(0.5), max_h.max(0.5))
    } else {
        (10.0, 7.0)
    }
}

#[derive(Debug, Clone, Copy)]
struct PdfPageMetrics {
    page_w: f64,
    page_h: f64,
    margin: f64,
    title_h: f64,
    view_w: f64,
    view_h: f64,
}

fn pdf_page_metrics(page_w: f64, page_h: f64, include_title_block: bool) -> PdfPageMetrics {
    let min_dim = page_w.min(page_h);
    let margin = (min_dim * 0.037).clamp(12.0, 28.0);
    let title_h = if include_title_block {
        (min_dim * 0.08).clamp(36.0, 56.0)
    } else {
        0.0
    };
    let view_w = (page_w - 2.0 * margin).max(40.0);
    let view_h = (page_h - 2.0 * margin - title_h).max(40.0);
    PdfPageMetrics {
        page_w,
        page_h,
        margin,
        title_h,
        view_w,
        view_h,
    }
}

/// Drawing viewport dimensions `(view_w, view_h, units_per_m_at_1_1, units_per_mm)` for a single floor panel
/// in the selected export format.
fn format_panel_geometry(
    options: &ExportOptions,
    floor_count: usize,
) -> Result<(f64, f64, f64, f64), String> {
    match options.format {
        ExportFormat::Pdf => {
            let (pw, ph) = options.page_size.dimensions_pt()?;
            let m = pdf_page_metrics(pw, ph, options.include_title_block);
            Ok((m.view_w, m.view_h, PDF_PT_PER_M_AT_1_1, 72.0 / 25.4))
        }
        ExportFormat::Svg | ExportFormat::Png => {
            if options.scope == ExportScope::AllFloorsCombined && floor_count > 1 {
                let (_cols, _rows, cell_h) = combined_grid_layout(floor_count);
                let inner_h = cell_h - COMBINED_PANEL_HEADER_H;
                Ok((COMBINED_CELL_W, inner_h, SVG_PX_PER_M_AT_1_1, 96.0 / 25.4))
            } else {
                let title_h = if options.include_title_block {
                    SVG_SINGLE_TITLE_H
                } else {
                    0.0
                };
                let view_w = SVG_SHEET_W - 2.0 * SVG_SINGLE_MARGIN;
                let view_h = SVG_SHEET_H - 2.0 * SVG_SINGLE_MARGIN - title_h;
                Ok((view_w, view_h, SVG_PX_PER_M_AT_1_1, 96.0 / 25.4))
            }
        }
    }
}

fn auto_scale_for_envelope(
    max_w_m: f64,
    max_h_m: f64,
    view_w: f64,
    view_h: f64,
    units_per_m_1_1: f64,
) -> f64 {
    let pad = (view_w.min(view_h) * 0.06).clamp(16.0, 42.0);
    let avail_w = (view_w - 2.0 * pad).max(40.0);
    let avail_h = (view_h - 2.0 * pad).max(40.0);
    let min_ratio = (max_w_m * units_per_m_1_1 / avail_w).max(max_h_m * units_per_m_1_1 / avail_h);
    pick_auto_scale_denom(min_ratio)
}

/// Analyze export scale, uniform floor sizing, and potential page-overflow warnings.
/// Used identically by both the Export modal UI and the actual PDF/SVG/PNG renderers.
pub fn analyze_export_layout(
    project: &Project,
    active_floor_id: &str,
    options: &ExportOptions,
) -> ExportLayoutReport {
    let all_indices: Vec<usize> = (0..project.floors.len()).collect();
    let target_indices: Vec<usize> = match options.scope {
        ExportScope::CurrentFloor => project
            .floor_index(active_floor_id)
            .map(|i| vec![i])
            .unwrap_or_default(),
        ExportScope::AllFloorsCombined | ExportScope::AllFloorsSeparate => all_indices.clone(),
    };

    let (view_w, view_h, units_per_m_1_1, units_per_mm, validation_error) =
        match format_panel_geometry(options, project.floors.len()) {
            Ok((vw, vh, upm, upmm)) => (vw, vh, upm, upmm, None),
            Err(err) => {
                // Fallback metrics for report fields when custom page dimensions are invalid
                let m = pdf_page_metrics(841.89, 595.28, options.include_title_block);
                (m.view_w, m.view_h, PDF_PT_PER_M_AT_1_1, 72.0 / 25.4, Some(err))
            }
        };

    // Uniform Auto scale fits ALL non-empty floors in the project at one consistent architectural scale.
    let (all_w_m, all_h_m) = max_floor_envelope(
        project,
        &all_indices,
        options.include_annotations,
        options.include_trace_below,
    );
    let auto_fit_scale_denom =
        auto_scale_for_envelope(all_w_m, all_h_m, view_w, view_h, units_per_m_1_1);

    // Suggested scale specifically fits the floor(s) being exported right now.
    let (target_w_m, target_h_m) = max_floor_envelope(
        project,
        &target_indices,
        options.include_annotations,
        options.include_trace_below,
    );
    let suggested_fit_scale_denom =
        auto_scale_for_envelope(target_w_m, target_h_m, view_w, view_h, units_per_m_1_1);

    let (resolved_scale_denom, scale_err) = match options.scale {
        ExportScale::Auto => (auto_fit_scale_denom, None),
        ExportScale::Preset(n) => (f64::from(n.max(1)), None),
        ExportScale::Custom(n) => {
            if n.is_finite() && (MIN_CUSTOM_SCALE_DENOM..=MAX_CUSTOM_SCALE_DENOM).contains(&n) {
                (n, None)
            } else {
                (
                    auto_fit_scale_denom,
                    Some(format!(
                        "Custom scale denominator must be between {MIN_CUSTOM_SCALE_DENOM} and {MAX_CUSTOM_SCALE_DENOM:.0}"
                    )),
                )
            }
        }
    };

    let combined_err = validation_error.or(scale_err);
    let is_manual_scale = !options.scale.is_auto();

    let mut overflowing_floors = Vec::new();
    if combined_err.is_none() && is_manual_scale {
        let usable_w = (view_w - 4.0).max(1.0);
        let usable_h = (view_h - 4.0).max(1.0);
        let avail_w_mm = usable_w / units_per_mm;
        let avail_h_mm = usable_h / units_per_mm;
        let units_per_m = units_per_m_1_1 / resolved_scale_denom;
        for &idx in &target_indices {
            if let Some(fl) = project.floors.get(idx)
                && let Some(bb) = floor_content_bbox(
                    project,
                    fl,
                    options.include_annotations,
                    options.include_trace_below,
                )
            {
                let req_w = bb.w * units_per_m;
                let req_h = bb.h * units_per_m;
                if req_w > usable_w + 0.5 || req_h > usable_h + 0.5 {
                    overflowing_floors.push(FloorOverflowInfo {
                        floor_name: fl.name.clone(),
                        floor_w_m: bb.w,
                        floor_h_m: bb.h,
                        needed_w_mm: req_w / units_per_mm,
                        needed_h_mm: req_h / units_per_mm,
                        avail_w_mm,
                        avail_h_mm,
                    });
                }
            }
        }
    }

    ExportLayoutReport {
        resolved_scale_denom,
        auto_fit_scale_denom,
        suggested_fit_scale_denom,
        is_manual_scale,
        overflowing_floors,
        validation_error: combined_err,
    }
}

struct ViewportTransform {
    view_x: f64,
    view_y: f64,
    view_w: f64,
    view_h: f64,
    scale: f64,
    pan_x: f64,
    pan_y: f64,
}

impl ViewportTransform {
    #[allow(clippy::too_many_arguments)]
    fn fit_floor(
        project: &Project,
        floor: &Floor,
        view_x: f64,
        view_y: f64,
        view_w: f64,
        view_h: f64,
        forced_scale: f64,
        include_annotations: bool,
        include_trace_below: bool,
    ) -> Self {
        let bb = floor_bbox_or_default(project, floor, include_annotations, include_trace_below);
        let center = bb.center();
        let pan_x = view_x + view_w * 0.5 - center.x * forced_scale;
        let pan_y = view_y + view_h * 0.5 - center.y * forced_scale;
        Self {
            view_x,
            view_y,
            view_w,
            view_h,
            scale: forced_scale,
            pan_x,
            pan_y,
        }
    }

    fn w2s(&self, pt: Vec2) -> (f64, f64) {
        (pt.x * self.scale + self.pan_x, pt.y * self.scale + self.pan_y)
    }

    fn s2w(&self, sx: f64, sy: f64) -> Vec2 {
        Vec2::new((sx - self.pan_x) / self.scale, (sy - self.pan_y) / self.scale)
    }
}

/// Choose a clean architectural scale bar total length (in meters) and label matching active units.
fn choose_scale_bar(scale_units_per_m: f64, max_bar_units: f64, unit: UnitSystem) -> (f64, String) {
    match unit {
        UnitSystem::FeetInches => {
            let candidates_ft = [
                0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0,
            ];
            let mut chosen = candidates_ft[0];
            for &ft in &candidates_ft {
                let len_units = ft * METERS_PER_FOOT * scale_units_per_m;
                if len_units <= max_bar_units {
                    chosen = ft;
                }
            }
            let lbl = if chosen < 1.0 {
                format!("{:.0}in", chosen * 12.0)
            } else {
                format!("{chosen:.0}ft")
            };
            (chosen * METERS_PER_FOOT, lbl)
        }
        _ => {
            let candidates_m = [
                0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0,
            ];
            let mut chosen = candidates_m[0];
            for &m in &candidates_m {
                if m * scale_units_per_m <= max_bar_units {
                    chosen = m;
                }
            }
            let lbl = if chosen < 1.0 {
                format!("{:.0}cm", chosen * 100.0)
            } else {
                format!("{chosen:.0}m")
            };
            (chosen, lbl)
        }
    }
}

pub fn export_grid_step(base_step_m: f64, units_per_m: f64, min_cell_units: f64) -> Option<f64> {
    if !base_step_m.is_finite() || base_step_m <= 0.0 || units_per_m <= 0.0 {
        return None;
    }
    let mut step = base_step_m;
    for _ in 0..16 {
        if step * units_per_m >= min_cell_units {
            break;
        }
        step *= 5.0;
    }
    (step * units_per_m >= min_cell_units * 0.5).then_some(step)
}

pub fn is_drifted(fp: &Footprint) -> bool {
    fp.area_lock
        && fp
            .area_target
            .is_some_and(|t| (fp.geometry.area() - t).abs() > AREA_EPS)
}

#[derive(Debug, Clone)]
pub struct ExportPanelHeader {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub title: String,
    pub stats_line: String,
}

#[derive(Debug, Clone)]
pub struct ExportPanelLayout {
    pub floor_idx: usize,
    pub floor_id: String,
    pub floor_name: String,
    pub view_x: f64,
    pub view_y: f64,
    pub view_w: f64,
    pub view_h: f64,
    /// Sheet units (PDF pt or SVG px) per real-world meter.
    pub world_scale: f64,
    pub pan_x: f64,
    pub pan_y: f64,
    pub min_grid_cell: f64,
    pub is_pdf_style: bool,
    pub header: Option<ExportPanelHeader>,
    /// Optional panel frame border `(x, y, w, h)` (used on combined multi-floor SVG/PNG boards).
    pub panel_border: Option<(f64, f64, f64, f64)>,
}

#[derive(Debug, Clone)]
pub struct ExportTitleBlockLayout {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub title: String,
    pub subtitle: String,
    pub stats_line: String,
    pub footer_meta: String,
    pub scale_caption: String,
    pub bar_label: String,
    pub bar_units: f64,
    pub show_bar: bool,
    pub is_pdf_style: bool,
}

#[derive(Debug, Clone)]
pub struct ExportSheetLayout {
    pub sheet_label: String,
    pub spec_badge: String,
    pub sheet_w: f64,
    pub sheet_h: f64,
    pub scale_denom: f64,
    pub outer_border: Option<(f64, f64, f64, f64)>,
    pub panels: Vec<ExportPanelLayout>,
    pub title_block: Option<ExportTitleBlockLayout>,
}

/// Build WYSIWYG sheet layouts for the interactive Export Preview across PDF, PNG, and SVG.
/// Uses the exact same sheet dimensions, margins, viewports, clipping rects, scale bar, and
/// unified floor scale as the actual exporters.
pub fn build_export_preview_sheets(
    project: &Project,
    active_floor_id: &str,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<Vec<ExportSheetLayout>, String> {
    if project.floors.is_empty() {
        return Err("Project has no floors to preview".into());
    }
    let report = analyze_export_layout(project, active_floor_id, options);
    if let Some(err) = report.validation_error {
        return Err(err);
    }
    let scale_denom = report.resolved_scale_denom;
    let scale_ratio_str = format_scale_ratio(scale_denom);

    match options.format {
        ExportFormat::Pdf => {
            let (page_w, page_h) = options.page_size.dimensions_pt()?;
            let metrics = pdf_page_metrics(page_w, page_h, options.include_title_block);
            let pt_per_m = PDF_PT_PER_M_AT_1_1 / scale_denom;
            let sheet_summary = options.page_size.summary_label();
            let target_indices: Vec<usize> = match options.scope {
                ExportScope::CurrentFloor => vec![project
                    .floor_index(active_floor_id)
                    .ok_or_else(|| "Active floor not found".to_string())?],
                ExportScope::AllFloorsCombined | ExportScope::AllFloorsSeparate => {
                    (0..project.floors.len()).collect()
                }
            };
            let total = target_indices.len();
            let mut sheets = Vec::with_capacity(total);
            for (sheet_idx, &floor_idx) in target_indices.iter().enumerate() {
                let floor = &project.floors[floor_idx];
                let vp = ViewportTransform::fit_floor(
                    project,
                    floor,
                    metrics.margin,
                    metrics.margin,
                    metrics.view_w,
                    metrics.view_h,
                    pt_per_m,
                    options.include_annotations,
                    options.include_trace_below,
                );
                let sheet_label = if total > 1 {
                    match options.scope {
                        ExportScope::AllFloorsSeparate => {
                            format!(
                                "File {} of {} — {}",
                                sheet_idx + 1,
                                total,
                                floor.name
                            )
                        }
                        _ => format!(
                            "Page {} of {} — {}",
                            sheet_idx + 1,
                            total,
                            floor.name
                        ),
                    }
                } else {
                    floor.name.clone()
                };
                let subtitle = if total > 1 && options.scope == ExportScope::AllFloorsCombined {
                    format!("{}  (Sheet {} of {})", floor.name, sheet_idx + 1, total)
                } else {
                    floor.name.clone()
                };
                let title_block = options.include_title_block.then(|| {
                    let max_bar_pt = (metrics.view_w * 0.24).clamp(40.0, 140.0);
                    let (bar_m, bar_label) = choose_scale_bar(vp.scale, max_bar_pt, settings.unit);
                    let bar_pt = (bar_m * vp.scale).min(max_bar_pt);
                    let stats = project.floor_stats(&floor.id);
                    ExportTitleBlockLayout {
                        x: metrics.margin,
                        y: metrics.margin + metrics.view_h,
                        w: metrics.view_w,
                        h: metrics.title_h,
                        title: project.name.clone(),
                        subtitle,
                        stats_line: format_floor_stats_line(stats, settings.unit),
                        footer_meta: format!(
                            "{sheet_summary} · Units: {} · Architect.io",
                            settings.unit.label()
                        ),
                        scale_caption: format!("SCALE {scale_ratio_str}"),
                        bar_label,
                        bar_units: bar_pt,
                        show_bar: metrics.view_w >= 380.0 && bar_pt >= 34.0,
                        is_pdf_style: true,
                    }
                });
                sheets.push(ExportSheetLayout {
                    sheet_label,
                    spec_badge: format!("{sheet_summary} · {scale_ratio_str}"),
                    sheet_w: page_w,
                    sheet_h: page_h,
                    scale_denom,
                    outer_border: Some((
                        metrics.margin,
                        metrics.margin,
                        metrics.view_w,
                        metrics.view_h + metrics.title_h,
                    )),
                    panels: vec![ExportPanelLayout {
                        floor_idx,
                        floor_id: floor.id.clone(),
                        floor_name: floor.name.clone(),
                        view_x: vp.view_x,
                        view_y: vp.view_y,
                        view_w: vp.view_w,
                        view_h: vp.view_h,
                        world_scale: vp.scale,
                        pan_x: vp.pan_x,
                        pan_y: vp.pan_y,
                        min_grid_cell: 10.0,
                        is_pdf_style: true,
                        header: None,
                        panel_border: None,
                    }],
                    title_block,
                });
            }
            Ok(sheets)
        }
        ExportFormat::Svg | ExportFormat::Png => {
            let px_per_m = SVG_PX_PER_M_AT_1_1 / scale_denom;
            if options.scope == ExportScope::AllFloorsCombined && project.floors.len() > 1 {
                let n = project.floors.len();
                let (cols, rows, cell_h) = combined_grid_layout(n);
                let (sheet_w, sheet_h) = combined_sheet_dimensions(n, options.include_title_block);
                let inner_h = cell_h - COMBINED_PANEL_HEADER_H;
                let mut panels = Vec::with_capacity(n);
                for (i, fl) in project.floors.iter().enumerate() {
                    let col = i % cols;
                    let row = i / cols;
                    let is_solo_last = i == n - 1 && col == 0 && cols == 2 && rows > 1;
                    let px = if is_solo_last {
                        (sheet_w - COMBINED_CELL_W) * 0.5
                    } else {
                        COMBINED_MARGIN + col as f64 * (COMBINED_CELL_W + COMBINED_GAP)
                    };
                    let py = COMBINED_MARGIN + row as f64 * (cell_h + COMBINED_GAP);
                    let vp = ViewportTransform::fit_floor(
                        project,
                        fl,
                        px,
                        py + COMBINED_PANEL_HEADER_H,
                        COMBINED_CELL_W,
                        inner_h,
                        px_per_m,
                        options.include_annotations,
                        options.include_trace_below,
                    );
                    let stats = project.floor_stats(&fl.id);
                    panels.push(ExportPanelLayout {
                        floor_idx: i,
                        floor_id: fl.id.clone(),
                        floor_name: fl.name.clone(),
                        view_x: vp.view_x,
                        view_y: vp.view_y,
                        view_w: vp.view_w,
                        view_h: vp.view_h,
                        world_scale: vp.scale,
                        pan_x: vp.pan_x,
                        pan_y: vp.pan_y,
                        min_grid_cell: 14.0,
                        is_pdf_style: false,
                        header: Some(ExportPanelHeader {
                            x: px,
                            y: py,
                            w: COMBINED_CELL_W,
                            h: COMBINED_PANEL_HEADER_H,
                            title: fl.name.clone(),
                            stats_line: format_floor_stats_line(stats, settings.unit),
                        }),
                        panel_border: Some((px, py, COMBINED_CELL_W, cell_h)),
                    });
                }
                let title_block = options.include_title_block.then(|| {
                    let pstats = project.project_stats();
                    let room_word = if pstats.total_occupied_presences == 1 {
                        "room"
                    } else {
                        "rooms"
                    };
                    let open_note = if pstats.total_openings > 0 {
                        format!(
                            " · {} {} (not counted)",
                            pstats.total_openings,
                            if pstats.total_openings == 1 {
                                "opening"
                            } else {
                                "openings"
                            }
                        )
                    } else {
                        String::new()
                    };
                    let total_line = format!(
                        "{} floors · {} {room_word} · {}{open_note}",
                        pstats.floor_count,
                        pstats.total_occupied_presences,
                        format_area_compact(pstats.total_occupied_area, settings.unit)
                    );
                    let (bar_m, bar_label) = choose_scale_bar(px_per_m, 180.0, settings.unit);
                    let bar_px = (bar_m * px_per_m).min(180.0);
                    ExportTitleBlockLayout {
                        x: COMBINED_MARGIN,
                        y: sheet_h - COMBINED_MARGIN - COMBINED_TITLE_H,
                        w: sheet_w - 2.0 * COMBINED_MARGIN,
                        h: COMBINED_TITLE_H,
                        title: project.name.clone(),
                        subtitle: format!(
                            "All {} floors · Unified scale ({scale_ratio_str})",
                            pstats.floor_count
                        ),
                        stats_line: total_line,
                        footer_meta: format!("Units: {} · Architect.io", settings.unit.label()),
                        scale_caption: format!("SCALE {scale_ratio_str}"),
                        bar_label,
                        bar_units: bar_px,
                        show_bar: bar_px >= 40.0,
                        is_pdf_style: false,
                    }
                });
                let spec_badge = match options.format {
                    ExportFormat::Png => {
                        let (pw, ph, _) = options.png_pixel_dimensions(n);
                        format!("{pw} × {ph} px · {scale_ratio_str}")
                    }
                    _ => format!("{sheet_w:.0} × {sheet_h:.0} SVG · {scale_ratio_str}"),
                };
                return Ok(vec![ExportSheetLayout {
                    sheet_label: format!("Combined Sheet ({n} floors)"),
                    spec_badge,
                    sheet_w,
                    sheet_h,
                    scale_denom,
                    outer_border: None,
                    panels,
                    title_block,
                }]);
            }

            let target_indices: Vec<usize> = match options.scope {
                ExportScope::CurrentFloor => vec![project
                    .floor_index(active_floor_id)
                    .ok_or_else(|| "Active floor not found".to_string())?],
                ExportScope::AllFloorsCombined | ExportScope::AllFloorsSeparate => {
                    (0..project.floors.len()).collect()
                }
            };
            let title_h = if options.include_title_block {
                SVG_SINGLE_TITLE_H
            } else {
                0.0
            };
            let view_w = SVG_SHEET_W - 2.0 * SVG_SINGLE_MARGIN;
            let view_h = SVG_SHEET_H - 2.0 * SVG_SINGLE_MARGIN - title_h;
            let spec_badge = match options.format {
                ExportFormat::Png => {
                    let (pw, ph, _) = options.png_pixel_dimensions(1);
                    format!("{pw} × {ph} px · {scale_ratio_str}")
                }
                _ => format!("{SVG_SHEET_W:.0} × {SVG_SHEET_H:.0} SVG · {scale_ratio_str}"),
            };
            let total = target_indices.len();
            let mut sheets = Vec::with_capacity(total);
            for (idx, &floor_idx) in target_indices.iter().enumerate() {
                let floor = &project.floors[floor_idx];
                let vp = ViewportTransform::fit_floor(
                    project,
                    floor,
                    SVG_SINGLE_MARGIN,
                    SVG_SINGLE_MARGIN,
                    view_w,
                    view_h,
                    px_per_m,
                    options.include_annotations,
                    options.include_trace_below,
                );
                let title_block = options.include_title_block.then(|| {
                    let stats = project.floor_stats(&floor.id);
                    let (bar_m, bar_label) = choose_scale_bar(px_per_m, 180.0, settings.unit);
                    let bar_px = (bar_m * px_per_m).min(180.0);
                    ExportTitleBlockLayout {
                        x: SVG_SINGLE_MARGIN,
                        y: SVG_SINGLE_MARGIN + view_h,
                        w: view_w,
                        h: title_h,
                        title: project.name.clone(),
                        subtitle: floor.name.clone(),
                        stats_line: format_floor_stats_line(stats, settings.unit),
                        footer_meta: format!("Units: {} · Architect.io", settings.unit.label()),
                        scale_caption: format!("SCALE {scale_ratio_str}"),
                        bar_label,
                        bar_units: bar_px,
                        show_bar: bar_px >= 40.0,
                        is_pdf_style: false,
                    }
                });
                let sheet_label = if total > 1 {
                    format!("File {} of {} — {}", idx + 1, total, floor.name)
                } else {
                    floor.name.clone()
                };
                sheets.push(ExportSheetLayout {
                    sheet_label,
                    spec_badge: spec_badge.clone(),
                    sheet_w: SVG_SHEET_W,
                    sheet_h: SVG_SHEET_H,
                    scale_denom,
                    outer_border: Some((
                        SVG_SINGLE_MARGIN,
                        SVG_SINGLE_MARGIN,
                        view_w,
                        view_h + title_h,
                    )),
                    panels: vec![ExportPanelLayout {
                        floor_idx,
                        floor_id: floor.id.clone(),
                        floor_name: floor.name.clone(),
                        view_x: vp.view_x,
                        view_y: vp.view_y,
                        view_w: vp.view_w,
                        view_h: vp.view_h,
                        world_scale: vp.scale,
                        pan_x: vp.pan_x,
                        pan_y: vp.pan_y,
                        min_grid_cell: 14.0,
                        is_pdf_style: false,
                        header: None,
                        panel_border: None,
                    }],
                    title_block,
                });
            }
            Ok(sheets)
        }
    }
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Export path has no parent directory".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("Could not create export folder: {e}"))?;

    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("export");
    let tmp = parent.join(format!(".{fname}.tmp.{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("Could not create export file: {e}"))?;
        f.write_all(bytes).map_err(|e| format!("Could not write export file: {e}"))?;
        f.sync_all().map_err(|e| format!("Could not flush export file: {e}"))?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Could not finalize export file: {e}")
    })
}

fn slugify(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "plan".into()
    } else {
        trimmed.to_string()
    }
}

/// Export a single target file (`CurrentFloor` or `AllFloorsCombined`).
pub fn export_to_file(
    path: &Path,
    project: &Project,
    active_floor_id: &str,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<(), String> {
    let bytes = match options.format {
        ExportFormat::Svg => {
            render_svg(project, active_floor_id, settings, options)?.into_bytes()
        }
        ExportFormat::Png => render_png(project, active_floor_id, settings, options)?,
        ExportFormat::Pdf => render_pdf(project, active_floor_id, settings, options)?,
    };
    write_bytes_atomic(path, &bytes)
}

/// Export every floor as its own numbered file inside `dir` (for `ExportScope::AllFloorsSeparate`).
pub fn export_separate_files_to_dir(
    dir: &Path,
    project: &Project,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<Vec<PathBuf>, String> {
    if project.floors.is_empty() {
        return Err("Project has no floors to export".into());
    }
    fs::create_dir_all(dir).map_err(|e| format!("Could not access folder: {e}"))?;

    let proj_slug = slugify(&project.name);
    let ext = options.format.extension();
    let single_opts = ExportOptions {
        scope: ExportScope::CurrentFloor,
        ..options.clone()
    };

    let mut written = Vec::with_capacity(project.floors.len());
    for (idx, floor) in project.floors.iter().enumerate() {
        let fl_slug = slugify(&floor.name);
        let filename = format!("{:02}-{proj_slug}-{fl_slug}.{ext}", idx + 1);
        let dest = dir.join(filename);
        export_to_file(&dest, project, &floor.id, settings, &single_opts)?;
        written.push(dest);
    }
    Ok(written)
}

// =============================================================================
// 1. VECTOR SVG EXPORTER (Single Floor & Combined Multi-Floor Board)
// =============================================================================

pub fn render_svg(
    project: &Project,
    active_floor_id: &str,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<String, String> {
    if options.scope == ExportScope::AllFloorsCombined && project.floors.len() > 1 {
        render_combined_svg(project, settings, options)
    } else {
        render_single_floor_svg(project, active_floor_id, settings, options)
    }
}

fn render_single_floor_svg(
    project: &Project,
    floor_id: &str,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<String, String> {
    let floor_idx = project
        .floor_index(floor_id)
        .ok_or_else(|| "Active floor not found".to_string())?;
    let floor = &project.floors[floor_idx];
    let report = analyze_export_layout(project, floor_id, options);
    if let Some(err) = report.validation_error {
        return Err(err);
    }
    let scale_denom = report.resolved_scale_denom;
    let shared_scale = SVG_PX_PER_M_AT_1_1 / scale_denom;

    let margin = SVG_SINGLE_MARGIN;
    let title_h = if options.include_title_block {
        SVG_SINGLE_TITLE_H
    } else {
        0.0
    };
    let view_w = SVG_SHEET_W - 2.0 * margin;
    let view_h = SVG_SHEET_H - 2.0 * margin - title_h;
    let vp = ViewportTransform::fit_floor(
        project,
        floor,
        margin,
        margin,
        view_w,
        view_h,
        shared_scale,
        options.include_annotations,
        options.include_trace_below,
    );

    let mut out = String::with_capacity(16 * 1024);
    let _ = writeln!(
        out,
        r##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="0 0 {w:.0} {h:.0}">
  <defs>
    <clipPath id="vp-0">
      <rect x="{vx:.2}" y="{vy:.2}" width="{vw:.2}" height="{vh:.2}" />
    </clipPath>
  </defs>
  <rect x="0" y="0" width="{w:.0}" height="{h:.0}" fill="#F7F6F1" />"##,
        w = SVG_SHEET_W,
        h = SVG_SHEET_H,
        vx = vp.view_x,
        vy = vp.view_y,
        vw = vp.view_w,
        vh = vp.view_h
    );

    write_svg_floor_viewport(&mut out, "vp-0", project, floor, &vp, settings, options);

    // Outer architectural border frame
    let _ = writeln!(
        out,
        r##"  <rect x="{margin:.2}" y="{margin:.2}" width="{view_w:.2}" height="{th:.2}" fill="none" stroke="#1B2530" stroke-width="1.3" />"##,
        th = view_h + title_h
    );

    if options.include_title_block {
        let stats = project.floor_stats(&floor.id);
        let stats_line = format_floor_stats_line(stats, settings.unit);
        write_svg_title_block(
            &mut out,
            margin,
            margin + view_h,
            view_w,
            title_h,
            &project.name,
            &floor.name,
            &stats_line,
            vp.scale,
            scale_denom,
            settings.unit,
        );
    }

    let _ = writeln!(out, "</svg>");
    Ok(out)
}

/// Render all floors on one expanded architectural board using ONE shared metric scale
/// so rooms and openings match true relative size across floors.
fn render_combined_svg(
    project: &Project,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<String, String> {
    let n = project.floors.len();
    if n == 0 {
        return Err("Project has no floors to export".into());
    }
    let first_id = &project.floors[0].id;
    let report = analyze_export_layout(project, first_id, options);
    if let Some(err) = report.validation_error {
        return Err(err);
    }
    let scale_denom = report.resolved_scale_denom;
    let shared_scale = SVG_PX_PER_M_AT_1_1 / scale_denom;

    let (cols, rows, cell_h) = combined_grid_layout(n);
    let (sheet_w, sheet_h) = combined_sheet_dimensions(n, options.include_title_block);
    let inner_h = cell_h - COMBINED_PANEL_HEADER_H;

    let mut out = String::with_capacity(32 * 1024);
    let _ = writeln!(
        out,
        r##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="{sheet_w:.0}" height="{sheet_h:.0}" viewBox="0 0 {sheet_w:.0} {sheet_h:.0}">
  <defs>"##
    );

    let mut panels: Vec<(f64, f64, ViewportTransform)> = Vec::with_capacity(n);
    for (i, fl) in project.floors.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        // Center an odd last row cleanly if there's only 1 panel on the final row.
        let is_solo_last = i == n - 1 && col == 0 && cols == 2 && rows > 1;
        let px = if is_solo_last {
            (sheet_w - COMBINED_CELL_W) * 0.5
        } else {
            COMBINED_MARGIN + col as f64 * (COMBINED_CELL_W + COMBINED_GAP)
        };
        let py = COMBINED_MARGIN + row as f64 * (cell_h + COMBINED_GAP);
        let vp = ViewportTransform::fit_floor(
            project,
            fl,
            px,
            py + COMBINED_PANEL_HEADER_H,
            COMBINED_CELL_W,
            inner_h,
            shared_scale,
            options.include_annotations,
            options.include_trace_below,
        );
        let _ = writeln!(
            out,
            r#"    <clipPath id="vp-{i}"><rect x="{vx:.2}" y="{vy:.2}" width="{vw:.2}" height="{vh:.2}" /></clipPath>"#,
            vx = vp.view_x,
            vy = vp.view_y,
            vw = vp.view_w,
            vh = vp.view_h
        );
        panels.push((px, py, vp));
    }

    let _ = writeln!(
        out,
        r##"  </defs>
  <rect x="0" y="0" width="{sheet_w:.0}" height="{sheet_h:.0}" fill="#F7F6F1" />"##
    );

    // Draw each floor panel
    for (i, (px, py, vp)) in panels.iter().enumerate() {
        let floor = &project.floors[i];
        let clip_id = format!("vp-{i}");
        write_svg_floor_viewport(&mut out, &clip_id, project, floor, vp, settings, options);

        // Panel header bar + panel border
        let stats = project.floor_stats(&floor.id);
        let stats_line = format_floor_stats_line(stats, settings.unit);
        let _ = writeln!(
            out,
            r##"  <g id="panel-header-{i}">
    <rect x="{px:.2}" y="{py:.2}" width="{cw:.2}" height="{hh:.2}" fill="#F2F0E8" stroke="#1B2530" stroke-width="1.2" />
    <text x="{lx:.2}" y="{ty:.2}" dominant-baseline="central" font-family="Segoe UI, Arial, sans-serif" font-size="13.5" font-weight="700" fill="#1B2530">{fl_name}</text>
    <text x="{rx:.2}" y="{ty:.2}" text-anchor="end" dominant-baseline="central" font-family="Consolas, Courier New, monospace" font-size="11.5" fill="#52616D">{stats}</text>
    <rect x="{px:.2}" y="{py:.2}" width="{cw:.2}" height="{ch:.2}" fill="none" stroke="#1B2530" stroke-width="1.2" />
  </g>"##,
            cw = COMBINED_CELL_W,
            ch = cell_h,
            hh = COMBINED_PANEL_HEADER_H,
            lx = px + 14.0,
            rx = px + COMBINED_CELL_W - 14.0,
            ty = py + COMBINED_PANEL_HEADER_H * 0.5,
            fl_name = xml_escape(&floor.name),
            stats = xml_escape(&stats_line),
        );
    }

    // Unified project Title Block + Shared Scale Bar along the bottom
    if options.include_title_block {
        let pstats = project.project_stats();
        let room_word = if pstats.total_occupied_presences == 1 {
            "room"
        } else {
            "rooms"
        };
        let open_note = if pstats.total_openings > 0 {
            format!(
                " · {} {} (not counted)",
                pstats.total_openings,
                if pstats.total_openings == 1 { "opening" } else { "openings" }
            )
        } else {
            String::new()
        };
        let total_line = format!(
            "{} floors · {} {room_word} · {}{open_note}",
            pstats.floor_count,
            pstats.total_occupied_presences,
            format_area_compact(pstats.total_occupied_area, settings.unit)
        );
        let subtitle = format!(
            "All {} floors · Unified scale ({})",
            pstats.floor_count,
            format_scale_ratio(scale_denom)
        );
        let ty = sheet_h - COMBINED_MARGIN - COMBINED_TITLE_H;
        write_svg_title_block(
            &mut out,
            COMBINED_MARGIN,
            ty,
            sheet_w - 2.0 * COMBINED_MARGIN,
            COMBINED_TITLE_H,
            &project.name,
            &subtitle,
            &total_line,
            shared_scale,
            scale_denom,
            settings.unit,
        );
    }

    let _ = writeln!(out, "</svg>");
    Ok(out)
}

fn format_floor_stats_line(stats: crate::model::FloorStats, unit: UnitSystem) -> String {
    let room_word = if stats.occupied_count == 1 { "room" } else { "rooms" };
    let open_note = if stats.opening_count > 0 {
        format!(
            " · {} {} (not counted)",
            stats.opening_count,
            if stats.opening_count == 1 { "opening" } else { "openings" }
        )
    } else {
        String::new()
    };
    format!(
        "{} {room_word} · {}{open_note}",
        stats.occupied_count,
        format_area_compact(stats.occupied_area, unit)
    )
}

#[allow(clippy::too_many_arguments)]
fn write_svg_title_block(
    out: &mut String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    title: &str,
    subtitle: &str,
    stats_line: &str,
    scale_px_per_m: f64,
    scale_denom: f64,
    unit: UnitSystem,
) {
    let (bar_m, bar_label) = choose_scale_bar(scale_px_per_m, 180.0, unit);
    let bar_px = (bar_m * scale_px_per_m).min(180.0);
    let scale_caption = format!("SCALE {}", format_scale_ratio(scale_denom));
    let bar_x = x + w * 0.5 - bar_px * 0.5;
    let bar_y = y + h * 0.45;

    let _ = writeln!(
        out,
        r##"  <g id="title-block">
    <rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" fill="#F2F0E8" stroke="#1B2530" stroke-width="1.3" />
    <text x="{lx:.2}" y="{ly1:.2}" font-family="Segoe UI, Arial, sans-serif" font-size="16" font-weight="700" fill="#1B2530">{title}</text>
    <text x="{lx:.2}" y="{ly2:.2}" font-family="Segoe UI, Arial, sans-serif" font-size="12" fill="#52616D">{subtitle}</text>"##,
        lx = x + 18.0,
        ly1 = y + 28.0,
        ly2 = y + 48.0,
        title = xml_escape(title),
        subtitle = xml_escape(subtitle),
    );
    if bar_px >= 40.0 {
        let _ = writeln!(
            out,
            r##"    <rect x="{bx:.2}" y="{by:.2}" width="{bhw:.2}" height="6" fill="#1B2530" />
    <rect x="{bx2:.2}" y="{by:.2}" width="{bhw:.2}" height="6" fill="#F7F6F1" stroke="#1B2530" stroke-width="1" />
    <text x="{bmid:.2}" y="{bt_top:.2}" text-anchor="middle" font-family="Consolas, Courier New, monospace" font-size="10" fill="#52616D">{sc_lbl}</text>
    <text x="{bx:.2}" y="{bt_bot:.2}" text-anchor="start" font-family="Consolas, Courier New, monospace" font-size="10" fill="#52616D">0</text>
    <text x="{bend:.2}" y="{bt_bot:.2}" text-anchor="end" font-family="Consolas, Courier New, monospace" font-size="10" fill="#1B2530">{blbl}</text>"##,
            bx = bar_x,
            by = bar_y,
            bhw = bar_px * 0.5,
            bx2 = bar_x + bar_px * 0.5,
            bmid = bar_x + bar_px * 0.5,
            bend = bar_x + bar_px,
            bt_top = bar_y - 6.0,
            bt_bot = bar_y + 18.0,
            sc_lbl = xml_escape(&scale_caption),
            blbl = xml_escape(&bar_label),
        );
    } else {
        let _ = writeln!(
            out,
            r##"    <text x="{cx:.2}" y="{cy:.2}" text-anchor="middle" font-family="Consolas, Courier New, monospace" font-size="11" fill="#1B2530">{sc_lbl}</text>"##,
            cx = x + w * 0.5,
            cy = y + h * 0.55,
            sc_lbl = xml_escape(&scale_caption),
        );
    }
    let _ = writeln!(
        out,
        r##"    <text x="{rx:.2}" y="{ly1:.2}" text-anchor="end" font-family="Consolas, Courier New, monospace" font-size="12.5" fill="#1B2530">{stats}</text>
    <text x="{rx:.2}" y="{ly2:.2}" text-anchor="end" font-family="Segoe UI, Arial, sans-serif" font-size="11" fill="#52616D">Units: {unit_lbl} · Architect.io</text>
  </g>"##,
        ly1 = y + 28.0,
        ly2 = y + 48.0,
        rx = x + w - 18.0,
        stats = xml_escape(stats_line),
        unit_lbl = xml_escape(unit.label()),
    );
}

fn write_svg_floor_viewport(
    out: &mut String,
    clip_id: &str,
    project: &Project,
    floor: &Floor,
    vp: &ViewportTransform,
    settings: &AppSettings,
    options: &ExportOptions,
) {
    let _ = writeln!(out, r#"  <g clip-path="url(#{clip_id})">"#);

    // Drafting grid
    if options.include_grid
        && let Some(step) = export_grid_step(settings.grid_step_m, vp.scale, 14.0)
    {
        let tl = vp.s2w(vp.view_x, vp.view_y);
        let br = vp.s2w(vp.view_x + vp.view_w, vp.view_y + vp.view_h);
        let ix0 = (tl.x / step).floor() as i64 - 1;
        let ix1 = (br.x / step).ceil() as i64 + 1;
        let iy0 = (tl.y / step).floor() as i64 - 1;
        let iy1 = (br.y / step).ceil() as i64 + 1;
        if (ix1 - ix0) <= 500 && (iy1 - iy0) <= 500 {
            let _ = writeln!(out, r#"    <g>"#);
            for ix in ix0..=ix1 {
                let (sx, _) = vp.w2s(Vec2::new(ix as f64 * step, 0.0));
                let major = ix.rem_euclid(5) == 0;
                let (col, sw) = if major { ("#D0CBC0", 1.0) } else { ("#E6E3DA", 0.75) };
                let _ = writeln!(
                    out,
                    r#"      <line x1="{sx:.2}" y1="{y0:.2}" x2="{sx:.2}" y2="{y1:.2}" stroke="{col}" stroke-width="{sw}" />"#,
                    y0 = vp.view_y,
                    y1 = vp.view_y + vp.view_h
                );
            }
            for iy in iy0..=iy1 {
                let (_, sy) = vp.w2s(Vec2::new(0.0, iy as f64 * step));
                let major = iy.rem_euclid(5) == 0;
                let (col, sw) = if major { ("#D0CBC0", 1.0) } else { ("#E6E3DA", 0.75) };
                let _ = writeln!(
                    out,
                    r#"      <line x1="{x0:.2}" y1="{sy:.2}" x2="{x1:.2}" y2="{sy:.2}" stroke="{col}" stroke-width="{sw}" />"#,
                    x0 = vp.view_x,
                    x1 = vp.view_x + vp.view_w
                );
            }
            let _ = writeln!(out, r#"    </g>"#);
        }
    }

    let ts = settings.text_size_scale();

    // Optional lower-floor alignment trace
    if options.include_trace_below
        && let Some(below) = project.floor_below(&floor.id)
    {
        let trace_sz = (11.0 * ts).clamp(5.0, 48.0);
        let _ = writeln!(out, r#"    <g opacity="0.28">"#);
        for pr in &below.rooms {
            if let Some(fp) = project.footprint(&pr.fp_id) {
                write_svg_shape(out, &fp.geometry, vp, "none", "#1B2530", 1.1, Some("4,4"));
                let (cx, cy) = vp.w2s(fp.label_anchor());
                let _ = writeln!(
                    out,
                    r##"      <text x="{cx:.2}" y="{cy:.2}" text-anchor="middle" dominant-baseline="central" font-family="Segoe UI, Arial, sans-serif" font-size="{trace_sz:.1}" fill="#1B2530">{}</text>"##,
                    xml_escape(&fp.label)
                );
            }
        }
        let _ = writeln!(out, r#"    </g>"#);
    }

    // Background imported Media (rendered behind rooms)
    if options.include_annotations {
        let has_bg_media = floor.annotations.iter().any(|a| a.is_background_media());
        if has_bg_media {
            let _ = writeln!(out, r#"    <g id="floor-background-media">"#);
            for an in &floor.annotations {
                if an.is_background_media() {
                    write_svg_annotation(out, project, &floor.id, an, vp, ts);
                }
            }
            let _ = writeln!(out, r#"    </g>"#);
        }
    }

    // Rooms (back-to-front canonical order)
    let _ = writeln!(out, r#"    <g>"#);
    for pr in &floor.rooms {
        let Some(fp) = project.footprint(&pr.fp_id) else {
            continue;
        };
        match pr.role {
            PresenceRole::Occupied => {
                let fill = project.effective_fill(fp);
                write_svg_shape(out, &fp.geometry, vp, fill.hex(), "#1B2530", 1.6, None);
            }
            PresenceRole::OpenToBelow => {
                write_svg_shape(out, &fp.geometry, vp, "none", "#1B2530", 1.5, Some("7,4.5"));
            }
        }
    }
    let _ = writeln!(out, r#"    </g>"#);

    // Annotations & optional lock badges
    let _ = writeln!(out, r#"    <g>"#);
    for pr in &floor.rooms {
        let Some(fp) = project.footprint(&pr.fp_id) else {
            continue;
        };
        let show_label = settings.show_labels && fp.show_label;
        let show_dims = settings.show_dims && fp.show_dims && pr.role == PresenceRole::Occupied;
        let show_area = settings.show_area && fp.show_area && pr.role == PresenceRole::Occupied;
        let (cx, cy) = vp.w2s(fp.label_anchor());

        if pr.role == PresenceRole::OpenToBelow {
            if show_label {
                let open_sz = (12.0 * ts).clamp(5.0, 56.0);
                let _ = writeln!(
                    out,
                    r##"      <text x="{cx:.2}" y="{cy:.2}" text-anchor="middle" dominant-baseline="central" font-family="Segoe UI, Arial, sans-serif" font-size="{open_sz:.1}" fill="#52616D">{} (opening)</text>"##,
                    xml_escape(&fp.label)
                );
            }
            continue;
        }

        let dims_str = fp.geometry.dims_readout_compact(settings.unit);
        let has_dims = show_dims && !dims_str.is_empty();
        if show_label || has_dims || show_area {
            let mut lines: Vec<(String, f64, &str, &str, &str)> = Vec::new();
            if show_label {
                lines.push((
                    fp.label.clone(),
                    (13.0 * ts).clamp(5.0, 64.0),
                    "Segoe UI, Arial, sans-serif",
                    "600",
                    "#1B2530",
                ));
            }
            if has_dims {
                lines.push((
                    dims_str,
                    (11.0 * ts).clamp(4.5, 56.0),
                    "Consolas, Courier New, monospace",
                    "400",
                    "#52616D",
                ));
            }
            if show_area {
                let (area_weight, area_col) = if fp.area_lock && options.include_lock_badges {
                    if is_drifted(fp) {
                        ("700", "#9A6410")
                    } else {
                        ("700", "#2F6B4F")
                    }
                } else {
                    ("400", "#52616D")
                };
                lines.push((
                    format_area_compact(fp.geometry.area(), settings.unit),
                    (11.0 * ts).clamp(4.5, 56.0),
                    "Consolas, Courier New, monospace",
                    area_weight,
                    area_col,
                ));
            }
            let line_h = 15.5 * ts;
            let total_h = lines.len() as f64 * line_h;
            let start_y = cy - total_h * 0.5 + line_h * 0.5;
            for (idx, (content, sz, fam, weight, col)) in lines.into_iter().enumerate() {
                let ly = start_y + idx as f64 * line_h;
                let _ = writeln!(
                    out,
                    r#"      <text x="{cx:.2}" y="{ly:.2}" text-anchor="middle" dominant-baseline="central" font-family="{fam}" font-size="{sz:.1}" font-weight="{weight}" fill="{col}">{}</text>"#,
                    xml_escape(&content)
                );
            }
        }
    }
    let _ = writeln!(out, r#"    </g>"#);

    // Per-floor foreground markup annotations (lines/arrows, text + leaders, scribbles, highlighters, symbols, foreground media)
    if options.include_annotations && !floor.annotations.is_empty() {
        let _ = writeln!(out, r#"    <g id="floor-annotations">"#);
        for an in &floor.annotations {
            if !an.is_background_media() {
                write_svg_annotation(out, project, &floor.id, an, vp, ts);
            }
        }
        let _ = writeln!(out, r#"    </g>"#);
    }

    let _ = writeln!(out, r#"  </g>"#);
}

fn write_svg_arrow_end(
    out: &mut String,
    tip: (f64, f64),
    from: (f64, f64),
    end_style: ArrowEnd,
    color: &str,
    sw: f64,
) {
    if end_style == ArrowEnd::None {
        return;
    }
    let dx = tip.0 - from.0;
    let dy = tip.1 - from.1;
    let len = dx.hypot(dy);
    if len < 1e-4 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;
    let size = (sw * 4.2).clamp(8.5, 22.0);
    match end_style {
        ArrowEnd::None => {}
        ArrowEnd::FilledArrow => {
            let bx = tip.0 - ux * size;
            let by = tip.1 - uy * size;
            let hw = size * 0.45;
            let _ = writeln!(
                out,
                r#"      <polygon points="{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}" fill="{color}" />"#,
                tip.0,
                tip.1,
                bx + px * hw,
                by + py * hw,
                bx - px * hw,
                by - py * hw,
            );
        }
        ArrowEnd::OpenArrow => {
            let bx = tip.0 - ux * size;
            let by = tip.1 - uy * size;
            let hw = size * 0.48;
            let _ = writeln!(
                out,
                r#"      <polyline points="{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}" fill="none" stroke="{color}" stroke-width="{sw:.2}" stroke-linecap="round" stroke-linejoin="round" />"#,
                bx + px * hw,
                by + py * hw,
                tip.0,
                tip.1,
                bx - px * hw,
                by - py * hw,
            );
        }
        ArrowEnd::Dot => {
            let r = (sw * 1.9).clamp(3.5, 9.0);
            let _ = writeln!(
                out,
                r#"      <circle cx="{:.2}" cy="{:.2}" r="{r:.2}" fill="{color}" />"#,
                tip.0, tip.1
            );
        }
        ArrowEnd::Tick => {
            let half = size * 0.55;
            let _ = writeln!(
                out,
                r#"      <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{color}" stroke-width="{sw:.2}" stroke-linecap="round" />"#,
                tip.0 + px * half,
                tip.1 + py * half,
                tip.0 - px * half,
                tip.1 - py * half,
            );
        }
    }
}

fn write_svg_annotation(
    out: &mut String,
    project: &Project,
    floor_id: &str,
    an: &Annotation,
    vp: &ViewportTransform,
    text_scale: f64,
) {
    let col = &an.color;
    let sw = an.stroke_width;
    match &an.kind {
        AnnotationKind::Line {
            pts,
            start_arrow,
            end_arrow,
            dashed,
        } => {
            if pts.len() < 2 {
                return;
            }
            let screen_pts: Vec<(f64, f64)> = pts.iter().map(|p| vp.w2s(*p)).collect();
            let points_str: String = screen_pts
                .iter()
                .map(|(x, y)| format!("{x:.2},{y:.2}"))
                .collect::<Vec<_>>()
                .join(" ");
            let dash = if *dashed {
                r#" stroke-dasharray="7,4.5""#
            } else {
                ""
            };
            let _ = writeln!(
                out,
                r#"      <polyline points="{points_str}" fill="none" stroke="{col}" stroke-width="{sw:.2}" stroke-linecap="round" stroke-linejoin="round"{dash} />"#,
            );
            let n = screen_pts.len();
            write_svg_arrow_end(out, screen_pts[0], screen_pts[1], *start_arrow, col, sw);
            write_svg_arrow_end(out, screen_pts[n - 1], screen_pts[n - 2], *end_arrow, col, sw);
        }
        AnnotationKind::Text {
            pos,
            content,
            font_size,
            bold,
            has_leader,
            leader_arrow,
            leader_gap,
            leader_text_attach,
            ..
        } => {
            let (sx, sy) = vp.w2s(*pos);
            let eff_fs = (*font_size * text_scale).clamp(5.0, 144.0);
            let m = multiline_text_metrics(content, eff_fs, *bold, *leader_text_attach);
            if *has_leader
                && let Some(tip_w) = an.resolved_leader_tip(project, floor_id)
            {
                let tip_s = vp.w2s(tip_w);
                let (p0, elbow, p_tip) = compute_leader_elbow_box(
                    (sx, sy),
                    m.attach_half_w,
                    m.half_h,
                    m.attach_dy,
                    tip_s,
                    14.0,
                    leader_gap.clamp(0.0, 200.0),
                );
                let leader_sw = (sw * 0.85).clamp(1.2, 4.0);
                if let Some(el) = elbow {
                    let _ = writeln!(
                        out,
                        r#"      <polyline points="{:.2},{:.2} {:.2},{:.2} {:.2},{:.2}" fill="none" stroke="{col}" stroke-width="{leader_sw:.2}" stroke-linecap="round" stroke-linejoin="round" />"#,
                        p0.0, p0.1, el.0, el.1, p_tip.0, p_tip.1
                    );
                    write_svg_arrow_end(out, p_tip, el, *leader_arrow, col, leader_sw);
                } else {
                    let _ = writeln!(
                        out,
                        r#"      <line x1="{:.2}" y1="{:.2}" x2="{:.2}" y2="{:.2}" stroke="{col}" stroke-width="{leader_sw:.2}" stroke-linecap="round" />"#,
                        p0.0, p0.1, p_tip.0, p_tip.1
                    );
                    write_svg_arrow_end(out, p_tip, p0, *leader_arrow, col, leader_sw);
                }
            }
            let weight = if *bold { "700" } else { "500" };
            let lines = text_lines(content);
            let start_y = sy + m.first_line_dy;
            for (idx, line) in lines.into_iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let ly = start_y + idx as f64 * m.line_h;
                let _ = writeln!(
                    out,
                    r#"      <text x="{sx:.2}" y="{ly:.2}" text-anchor="middle" dominant-baseline="central" font-family="Segoe UI, Arial, sans-serif" font-size="{eff_fs:.1}" font-weight="{weight}" fill="{col}">{}</text>"#,
                    xml_escape(line)
                );
            }
        }
        AnnotationKind::Scribble { pts, highlighter } => {
            if pts.len() < 2 {
                return;
            }
            let mut s = String::new();
            for (i, p) in pts.iter().enumerate() {
                let (sx, sy) = vp.w2s(*p);
                if i > 0 {
                    s.push(' ');
                }
                let _ = write!(s, "{sx:.2},{sy:.2}");
            }
            let opacity = if *highlighter { "0.38" } else { "1.0" };
            let _ = writeln!(
                out,
                r#"      <polyline points="{s}" fill="none" stroke="{col}" stroke-width="{sw:.2}" stroke-opacity="{opacity}" stroke-linecap="round" stroke-linejoin="round" />"#
            );
        }
        AnnotationKind::Symbol {
            symbol,
            cx,
            cy,
            w,
            h,
            rotation,
            filled,
        } => {
            let prims = symbol_primitives(*symbol, *cx, *cy, *w, *h, *rotation);
            for prim in prims {
                match prim {
                    SymbolPrimitive::Polygon { pts, always_filled } => {
                        let mut s = String::new();
                        for (i, p) in pts.iter().enumerate() {
                            let (sx, sy) = vp.w2s(*p);
                            if i > 0 {
                                s.push(' ');
                            }
                            let _ = write!(s, "{sx:.2},{sy:.2}");
                        }
                        let fill_attr = if always_filled || *filled {
                            col.as_str()
                        } else {
                            "none"
                        };
                        let _ = writeln!(
                            out,
                            r#"      <polygon points="{s}" fill="{fill_attr}" stroke="{col}" stroke-width="{sw:.2}" stroke-linejoin="round" />"#
                        );
                    }
                    SymbolPrimitive::Polyline { pts } => {
                        let mut s = String::new();
                        for (i, p) in pts.iter().enumerate() {
                            let (sx, sy) = vp.w2s(*p);
                            if i > 0 {
                                s.push(' ');
                            }
                            let _ = write!(s, "{sx:.2},{sy:.2}");
                        }
                        let _ = writeln!(
                            out,
                            r#"      <polyline points="{s}" fill="none" stroke="{col}" stroke-width="{sw:.2}" stroke-linecap="round" stroke-linejoin="round" />"#
                        );
                    }
                }
            }
        }
        AnnotationKind::Media {
            png_base64,
            x,
            y,
            w,
            h,
            opacity,
            ..
        } => {
            let (sx, sy) = vp.w2s(Vec2::new(*x, *y));
            let sw = w * vp.scale;
            let sh = h * vp.scale;
            let op = opacity.clamp(0.05, 1.0);
            let _ = writeln!(
                out,
                r#"      <image href="data:image/png;base64,{png_base64}" x="{sx:.2}" y="{sy:.2}" width="{sw:.2}" height="{sh:.2}" opacity="{op:.3}" preserveAspectRatio="none" />"#
            );
        }
    }
}

fn write_svg_shape(
    out: &mut String,
    geom: &ShapeGeometry,
    vp: &ViewportTransform,
    fill: &str,
    stroke: &str,
    stroke_w: f64,
    dash: Option<&str>,
) {
    let dash_attr = dash
        .map(|d| format!(r#" stroke-dasharray="{d}""#))
        .unwrap_or_default();
    match geom {
        ShapeGeometry::Rect {
            x,
            y,
            w,
            h,
            rotation,
        } if rotation.abs() <= 1e-12 => {
            let (sx, sy) = vp.w2s(Vec2::new(*x, *y));
            let sw = w * vp.scale;
            let sh = h * vp.scale;
            let _ = writeln!(
                out,
                r#"      <rect x="{sx:.2}" y="{sy:.2}" width="{sw:.2}" height="{sh:.2}" fill="{fill}" stroke="{stroke}" stroke-width="{stroke_w:.2}"{dash_attr} />"#
            );
        }
        ShapeGeometry::Circle { cx, cy, r } => {
            let (sx, sy) = vp.w2s(Vec2::new(*cx, *cy));
            let sr = r * vp.scale;
            let _ = writeln!(
                out,
                r#"      <circle cx="{sx:.2}" cy="{sy:.2}" r="{sr:.2}" fill="{fill}" stroke="{stroke}" stroke-width="{stroke_w:.2}"{dash_attr} />"#
            );
        }
        _ => {
            if let Some(pts) = geom.outline_polygon() {
                let mut poly = String::new();
                for (i, p) in pts.iter().enumerate() {
                    let (sx, sy) = vp.w2s(*p);
                    if i > 0 {
                        poly.push(' ');
                    }
                    let _ = write!(poly, "{sx:.2},{sy:.2}");
                }
                let _ = writeln!(
                    out,
                    r#"      <polygon points="{poly}" fill="{fill}" stroke="{stroke}" stroke-width="{stroke_w:.2}" stroke-linejoin="miter"{dash_attr} />"#
                );
            }
        }
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

// =============================================================================
// 2. HIGH-DPI PNG EXPORTER (resvg + tiny-skia + cached system fontdb)
// =============================================================================

fn shared_fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    static DB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        db.set_sans_serif_family("Segoe UI");
        db.set_monospace_family("Consolas");
        Arc::new(db)
    })
    .clone()
}

pub fn render_png(
    project: &Project,
    active_floor_id: &str,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<Vec<u8>, String> {
    let svg_str = render_svg(project, active_floor_id, settings, options)?;
    let usvg_opts = resvg::usvg::Options {
        font_family: "Segoe UI".to_string(),
        fontdb: shared_fontdb(),
        ..Default::default()
    };

    let tree = resvg::usvg::Tree::from_str(&svg_str, &usvg_opts)
        .map_err(|e| format!("Failed to parse SVG for PNG export: {e}"))?;

    let (w, h, eff_scale) = options.png_pixel_dimensions(project.floors.len());
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| "Failed to allocate PNG raster buffer".to_string())?;
    let transform = resvg::tiny_skia::Transform::from_scale(eff_scale, eff_scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    pixmap
        .encode_png()
        .map_err(|e| format!("Failed to encode PNG: {e}"))
}

// =============================================================================
// 3. PURE-RUST MULTI-PAGE VECTOR PDF 1.4 EXPORTER
// =============================================================================

pub fn render_pdf(
    project: &Project,
    active_floor_id: &str,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Result<Vec<u8>, String> {
    let target_floors: Vec<usize> = match options.scope {
        ExportScope::CurrentFloor | ExportScope::AllFloorsSeparate => {
            let idx = project
                .floor_index(active_floor_id)
                .ok_or_else(|| "Active floor not found".to_string())?;
            vec![idx]
        }
        ExportScope::AllFloorsCombined => (0..project.floors.len()).collect(),
    };

    if target_floors.is_empty() {
        return Err("Project has no floors to export".into());
    }

    let (page_w, page_h) = options.page_size.dimensions_pt()?;
    let report = analyze_export_layout(project, active_floor_id, options);
    if let Some(err) = report.validation_error {
        return Err(err);
    }
    let scale_denom = report.resolved_scale_denom;
    let metrics = pdf_page_metrics(page_w, page_h, options.include_title_block);
    let sheet_summary = options.page_size.summary_label();

    let mut objects: Vec<Vec<u8>> = Vec::with_capacity(7 + target_floors.len() * 2);
    let page_count = target_floors.len();

    // Reserve object IDs 1..=7 for Catalog, Pages, 4 Fonts, and Highlighter ExtGState.
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(Vec::new()); // placeholder for Pages object (filled once page object IDs are known)
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".to_vec(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier-Bold /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );
    objects.push(b"<< /Type /ExtGState /ca 0.36 /CA 0.36 >>".to_vec());

    let mut page_obj_ids: Vec<usize> = Vec::with_capacity(page_count);
    for (sheet_idx, &floor_idx) in target_floors.iter().enumerate() {
        let floor = &project.floors[floor_idx];
        let mut page_xobjects: Vec<(String, usize)> = Vec::new();
        let mut page_gstates: Vec<(String, usize)> = Vec::new();
        let mut media_refs: std::collections::HashMap<String, (String, String)> =
            std::collections::HashMap::new();

        if options.include_annotations {
            for an in &floor.annotations {
                if let AnnotationKind::Media {
                    png_base64,
                    opacity,
                    ..
                } = &an.kind
                    && let Some(DecodedPdfImage {
                        width: iw,
                        height: ih,
                        rgb,
                        smask: smask_opt,
                    }) = decode_media_png_for_pdf(png_base64)
                {
                    let smask_entry = if let Some(alpha) = smask_opt {
                        let sm_id = objects.len() + 1;
                        let mut sm_obj = format!(
                            "<< /Type /XObject /Subtype /Image /Width {iw} /Height {ih} \
                             /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n",
                            alpha.len()
                        )
                        .into_bytes();
                        sm_obj.extend_from_slice(&alpha);
                        sm_obj.extend_from_slice(b"\nendstream");
                        objects.push(sm_obj);
                        format!(" /SMask {sm_id} 0 R")
                    } else {
                        String::new()
                    };

                    let img_id = objects.len() + 1;
                    let mut img_obj = format!(
                        "<< /Type /XObject /Subtype /Image /Width {iw} /Height {ih} \
                         /ColorSpace /DeviceRGB /BitsPerComponent 8{smask_entry} /Length {} >>\nstream\n",
                        rgb.len()
                    )
                    .into_bytes();
                    img_obj.extend_from_slice(&rgb);
                    img_obj.extend_from_slice(b"\nendstream");
                    objects.push(img_obj);

                    let gs_id = objects.len() + 1;
                    let op = opacity.clamp(0.05, 1.0);
                    objects.push(
                        format!("<< /Type /ExtGState /ca {op:.3} /CA {op:.3} >>").into_bytes(),
                    );

                    let img_name = format!("Im{}", page_xobjects.len() + 1);
                    let gs_name = format!("GSM{}", page_gstates.len() + 1);
                    page_xobjects.push((img_name.clone(), img_id));
                    page_gstates.push((gs_name.clone(), gs_id));
                    media_refs.insert(an.id.clone(), (img_name, gs_name));
                }
            }
        }

        let stream = build_pdf_page_stream(
            project,
            floor,
            sheet_idx + 1,
            page_count,
            metrics,
            scale_denom,
            &sheet_summary,
            settings,
            options,
            &media_refs,
        );

        let page_obj_id = objects.len() + 1;
        let content_obj_id = page_obj_id + 1;
        page_obj_ids.push(page_obj_id);

        let mut xobj_res = String::new();
        if !page_xobjects.is_empty() {
            xobj_res.push_str(" /XObject <<");
            for (name, id) in &page_xobjects {
                let _ = write!(xobj_res, " /{name} {id} 0 R");
            }
            xobj_res.push_str(" >>");
        }
        let mut gs_res = String::from("/GS1 7 0 R");
        for (name, id) in &page_gstates {
            let _ = write!(gs_res, " /{name} {id} 0 R");
        }

        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_w:.2} {page_h:.2}] \
             /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R /F4 6 0 R >> \
             /ExtGState << {gs_res} >>{xobj_res} >> \
             /Contents {content_obj_id} 0 R >>"
        );
        objects.push(page_dict.into_bytes());

        let mut content_obj = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
        content_obj.extend_from_slice(&stream);
        content_obj.extend_from_slice(b"\nendstream");
        objects.push(content_obj);
    }

    let kids_refs: String = page_obj_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects[1] = format!("<< /Type /Pages /Kids [{kids_refs}] /Count {page_count} >>").into_bytes();

    let mut pdf: Vec<u8> = Vec::with_capacity(32 * 1024);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets: Vec<usize> = Vec::with_capacity(objects.len() + 1);
    offsets.push(0);

    for (idx, body) in objects.iter().enumerate() {
        let obj_num = idx + 1;
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{obj_num} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );

    Ok(pdf)
}

fn pdf_rgb_from_hex(hex: &str) -> (f64, f64, f64) {
    let (r, g, b) = hex_to_rgb(hex).unwrap_or((247, 246, 241));
    (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0)
}

fn pdf_y(page_h: f64, top_y: f64) -> f64 {
    page_h - top_y
}

struct DecodedPdfImage {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    smask: Option<Vec<u8>>,
}

fn decode_media_png_for_pdf(png_base64: &str) -> Option<DecodedPdfImage> {
    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(png_base64.as_bytes())
        .ok()?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(raw));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let px_count = (info.width as usize).checked_mul(info.height as usize)?;
    let mut rgb = Vec::with_capacity(px_count * 3);
    let mut alpha = Vec::with_capacity(px_count);
    let mut has_alpha = false;
    match info.color_type {
        png::ColorType::Rgba => {
            for &[r, g, b, a] in buf.as_chunks::<4>().0 {
                rgb.extend_from_slice(&[r, g, b]);
                alpha.push(a);
                if a < 255 {
                    has_alpha = true;
                }
            }
        }
        png::ColorType::Rgb => {
            rgb.extend_from_slice(&buf);
        }
        png::ColorType::GrayscaleAlpha => {
            for &[g, a] in buf.as_chunks::<2>().0 {
                rgb.extend_from_slice(&[g, g, g]);
                alpha.push(a);
                if a < 255 {
                    has_alpha = true;
                }
            }
        }
        png::ColorType::Grayscale => {
            for &v in &buf {
                rgb.extend_from_slice(&[v, v, v]);
            }
        }
        _ => return None,
    }
    Some(DecodedPdfImage {
        width: info.width,
        height: info.height,
        rgb,
        smask: has_alpha.then_some(alpha),
    })
}

#[allow(clippy::too_many_arguments)]
fn build_pdf_page_stream(
    project: &Project,
    floor: &Floor,
    sheet_num: usize,
    sheet_total: usize,
    metrics: PdfPageMetrics,
    scale_denom: f64,
    sheet_summary: &str,
    settings: &AppSettings,
    options: &ExportOptions,
    media_refs: &std::collections::HashMap<String, (String, String)>,
) -> Vec<u8> {
    let page_w = metrics.page_w;
    let page_h = metrics.page_h;
    let margin = metrics.margin;
    let title_h = metrics.title_h;
    let view_w = metrics.view_w;
    let view_h = metrics.view_h;
    let py = |top_y: f64| pdf_y(page_h, top_y);

    let pt_per_m = PDF_PT_PER_M_AT_1_1 / scale_denom;
    let vp = ViewportTransform::fit_floor(
        project,
        floor,
        margin,
        margin,
        view_w,
        view_h,
        pt_per_m,
        options.include_annotations,
        options.include_trace_below,
    );

    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);

    // 1. Warm drafting paper page background
    let (pr, pg, pb) = pdf_rgb_from_hex("#F7F6F1");
    buf.extend_from_slice(
        format!("{pr:.4} {pg:.4} {pb:.4} rg 0 0 {page_w:.2} {page_h:.2} re f\n").as_bytes(),
    );

    // 2. Clipped drafting viewport
    buf.extend_from_slice(
        format!(
            "q\n{vx:.2} {vy_bot:.2} {vw:.2} {vh:.2} re W n\n",
            vx = vp.view_x,
            vy_bot = py(vp.view_y + vp.view_h),
            vw = vp.view_w,
            vh = vp.view_h
        )
        .as_bytes(),
    );

    // 3. Drafting grid
    if options.include_grid
        && let Some(step) = export_grid_step(settings.grid_step_m, vp.scale, 10.0)
    {
        let tl = vp.s2w(vp.view_x, vp.view_y);
        let br = vp.s2w(vp.view_x + vp.view_w, vp.view_y + vp.view_h);
        let ix0 = (tl.x / step).floor() as i64 - 1;
        let ix1 = (br.x / step).ceil() as i64 + 1;
        let iy0 = (tl.y / step).floor() as i64 - 1;
        let iy1 = (br.y / step).ceil() as i64 + 1;
        if (ix1 - ix0) <= 1500 && (iy1 - iy0) <= 1500 {
            let (mir, mig, mib) = pdf_rgb_from_hex("#E6E3DA");
            let (mar, mag, mab) = pdf_rgb_from_hex("#D0CBC0");
            for ix in ix0..=ix1 {
                let (sx, _) = vp.w2s(Vec2::new(ix as f64 * step, 0.0));
                if ix.rem_euclid(5) == 0 {
                    buf.extend_from_slice(format!("{mar:.4} {mag:.4} {mab:.4} RG 0.7 w\n").as_bytes());
                } else {
                    buf.extend_from_slice(format!("{mir:.4} {mig:.4} {mib:.4} RG 0.45 w\n").as_bytes());
                }
                buf.extend_from_slice(
                    format!(
                        "{sx:.2} {y0:.2} m {sx:.2} {y1:.2} l S\n",
                        y0 = py(vp.view_y),
                        y1 = py(vp.view_y + vp.view_h)
                    )
                    .as_bytes(),
                );
            }
            for iy in iy0..=iy1 {
                let (_, sy) = vp.w2s(Vec2::new(0.0, iy as f64 * step));
                if iy.rem_euclid(5) == 0 {
                    buf.extend_from_slice(format!("{mar:.4} {mag:.4} {mab:.4} RG 0.7 w\n").as_bytes());
                } else {
                    buf.extend_from_slice(format!("{mir:.4} {mig:.4} {mib:.4} RG 0.45 w\n").as_bytes());
                }
                let py_line = py(sy);
                buf.extend_from_slice(
                    format!(
                        "{x0:.2} {py_line:.2} m {x1:.2} {py_line:.2} l S\n",
                        x0 = vp.view_x,
                        x1 = vp.view_x + vp.view_w
                    )
                    .as_bytes(),
                );
            }
        }
    }

    let ts = settings.text_size_scale();

    // 4. Optional lower-floor trace
    if options.include_trace_below
        && let Some(below) = project.floor_below(&floor.id)
    {
        let trace_sz = (8.0 * ts).clamp(4.0, 36.0);
        buf.extend_from_slice(b"q\n0.72 0.73 0.75 RG 0.72 0.73 0.75 rg 0.75 w [3 3] 0 d\n");
        for pr in &below.rooms {
            if let Some(fp) = project.footprint(&pr.fp_id) {
                write_pdf_shape(&mut buf, &fp.geometry, &vp, page_h, false, true);
                let (cx, cy) = vp.w2s(fp.label_anchor());
                write_pdf_text_centered(
                    &mut buf,
                    "F1",
                    trace_sz,
                    cx,
                    py(cy) - trace_sz * 0.32,
                    &fp.label,
                );
            }
        }
        buf.extend_from_slice(b"Q\n");
    }

    // 4b. Background imported Media (rendered behind rooms)
    if options.include_annotations {
        for an in &floor.annotations {
            if an.is_background_media() {
                write_pdf_annotation(&mut buf, project, &floor.id, an, &vp, page_h, ts, media_refs);
            }
        }
    }

    // 5. Rooms
    let (ir, ig, ib) = pdf_rgb_from_hex("#1B2530");
    let (mr, mg, mb) = pdf_rgb_from_hex("#52616D");
    for pr in &floor.rooms {
        let Some(fp) = project.footprint(&pr.fp_id) else {
            continue;
        };
        match pr.role {
            PresenceRole::Occupied => {
                let eff = project.effective_fill(fp);
                let (fr, fg, fb) = pdf_rgb_from_hex(eff.hex());
                buf.extend_from_slice(
                    format!("q\n{fr:.4} {fg:.4} {fb:.4} rg {ir:.4} {ig:.4} {ib:.4} RG 1.1 w [] 0 d\n")
                        .as_bytes(),
                );
                write_pdf_shape(&mut buf, &fp.geometry, &vp, page_h, true, true);
                buf.extend_from_slice(b"Q\n");
            }
            PresenceRole::OpenToBelow => {
                buf.extend_from_slice(
                    format!("q\n{ir:.4} {ig:.4} {ib:.4} RG 1.05 w [5 3.5] 0 d\n").as_bytes(),
                );
                write_pdf_shape(&mut buf, &fp.geometry, &vp, page_h, false, true);
                buf.extend_from_slice(b"Q\n");
            }
        }
    }

    // 6. Annotations & optional Lock Badges
    for pr in &floor.rooms {
        let Some(fp) = project.footprint(&pr.fp_id) else {
            continue;
        };
        let show_label = settings.show_labels && fp.show_label;
        let show_dims = settings.show_dims && fp.show_dims && pr.role == PresenceRole::Occupied;
        let show_area = settings.show_area && fp.show_area && pr.role == PresenceRole::Occupied;
        let (cx, cy) = vp.w2s(fp.label_anchor());

        if pr.role == PresenceRole::OpenToBelow {
            if show_label {
                let open_sz = (8.5 * ts).clamp(4.0, 42.0);
                buf.extend_from_slice(format!("{mr:.4} {mg:.4} {mb:.4} rg\n").as_bytes());
                write_pdf_text_centered(
                    &mut buf,
                    "F1",
                    open_sz,
                    cx,
                    py(cy) - open_sz * 0.32,
                    &format!("{} (opening)", fp.label),
                );
            }
            continue;
        }

        let dims_str = fp.geometry.dims_readout_compact(settings.unit);
        let has_dims = show_dims && !dims_str.is_empty();
        if show_label || has_dims || show_area {
            struct PdfLine {
                content: String,
                font: &'static str,
                size: f64,
                rgb: (f64, f64, f64),
            }
            let mut lines: Vec<PdfLine> = Vec::new();
            if show_label {
                lines.push(PdfLine {
                    content: fp.label.clone(),
                    font: "F2",
                    size: (9.0 * ts).clamp(4.0, 48.0),
                    rgb: (ir, ig, ib),
                });
            }
            if has_dims {
                lines.push(PdfLine {
                    content: dims_str,
                    font: "F3",
                    size: (7.8 * ts).clamp(3.8, 42.0),
                    rgb: (mr, mg, mb),
                });
            }
            if show_area {
                let (area_font, area_rgb) = if fp.area_lock && options.include_lock_badges {
                    if is_drifted(fp) {
                        ("F4", pdf_rgb_from_hex("#9A6410"))
                    } else {
                        ("F4", pdf_rgb_from_hex("#2F6B4F"))
                    }
                } else {
                    ("F3", (mr, mg, mb))
                };
                lines.push(PdfLine {
                    content: format_area_compact(fp.geometry.area(), settings.unit),
                    font: area_font,
                    size: (7.8 * ts).clamp(3.8, 42.0),
                    rgb: area_rgb,
                });
            }
            let line_h = 11.0 * ts;
            let total_h = lines.len() as f64 * line_h;
            let start_y = cy - total_h * 0.5 + line_h * 0.5;
            for (idx, line) in lines.into_iter().enumerate() {
                let ly = start_y + idx as f64 * line_h;
                let (cr, cg, cb) = line.rgb;
                buf.extend_from_slice(format!("{cr:.4} {cg:.4} {cb:.4} rg\n").as_bytes());
                write_pdf_text_centered(
                    &mut buf,
                    line.font,
                    line.size,
                    cx,
                    py(ly) - line.size * 0.32,
                    &line.content,
                );
            }
        }
    }

    // 6b. Per-floor foreground markup annotations
    if options.include_annotations {
        for an in &floor.annotations {
            if !an.is_background_media() {
                write_pdf_annotation(&mut buf, project, &floor.id, an, &vp, page_h, ts, media_refs);
            }
        }
    }

    // End clipped viewport
    buf.extend_from_slice(b"Q\n");

    // 7. Outer Sheet Border Frame
    let total_frame_h = view_h + title_h;
    buf.extend_from_slice(
        format!(
            "{ir:.4} {ig:.4} {ib:.4} RG 1.0 w {margin:.2} {y_bot:.2} {view_w:.2} {total_frame_h:.2} re S\n",
            y_bot = py(margin + total_frame_h),
        )
        .as_bytes(),
    );

    // 8. Architectural Title Block + Graphic Scale Bar + Exact Scale Ratio
    if options.include_title_block {
        let ty = margin + view_h;
        let (tbr, tbg, tbb) = pdf_rgb_from_hex("#F2F0E8");
        buf.extend_from_slice(
            format!(
                "{tbr:.4} {tbg:.4} {tbb:.4} rg {ir:.4} {ig:.4} {ib:.4} RG 1.0 w \
                 {margin:.2} {y_bot:.2} {view_w:.2} {title_h:.2} re B\n",
                y_bot = py(ty + title_h),
            )
            .as_bytes(),
        );

        let lx = margin + 12.0;
        let rx = margin + view_w - 12.0;
        let row1_y = ty + title_h * 0.42;
        let row2_y = ty + title_h * 0.74;
        let sheet_label = if sheet_total > 1 {
            format!("{}  (Sheet {sheet_num} of {sheet_total})", floor.name)
        } else {
            floor.name.clone()
        };

        buf.extend_from_slice(format!("{ir:.4} {ig:.4} {ib:.4} rg\n").as_bytes());
        write_pdf_text_left(&mut buf, "F2", 11.5, lx, py(row1_y), &project.name);
        buf.extend_from_slice(format!("{mr:.4} {mg:.4} {mb:.4} rg\n").as_bytes());
        write_pdf_text_left(&mut buf, "F1", 8.5, lx, py(row2_y), &sheet_label);

        let max_bar_pt = (view_w * 0.24).clamp(40.0, 140.0);
        let (bar_m, bar_lbl) = choose_scale_bar(vp.scale, max_bar_pt, settings.unit);
        let bar_pt = (bar_m * vp.scale).min(max_bar_pt);
        let bar_x = margin + view_w * 0.5 - bar_pt * 0.5;
        let bar_top = ty + title_h * 0.44;
        let scale_caption = format!("SCALE {}", format_scale_ratio(scale_denom));

        if view_w >= 380.0 && bar_pt >= 34.0 {
            buf.extend_from_slice(
                format!(
                    "{ir:.4} {ig:.4} {ib:.4} rg {bar_x:.2} {yb:.2} {bw:.2} 4.5 re f\n\
                     {pr:.4} {pg:.4} {pb:.4} rg {ir:.4} {ig:.4} {ib:.4} RG 0.7 w \
                     {bx2:.2} {yb:.2} {bw:.2} 4.5 re B\n",
                    yb = py(bar_top + 4.5),
                    bw = bar_pt * 0.5,
                    bx2 = bar_x + bar_pt * 0.5
                )
                .as_bytes(),
            );
            buf.extend_from_slice(format!("{mr:.4} {mg:.4} {mb:.4} rg\n").as_bytes());
            write_pdf_text_centered(
                &mut buf,
                "F3",
                7.2,
                bar_x + bar_pt * 0.5,
                py(bar_top - 4.0),
                &scale_caption,
            );
            write_pdf_text_left(&mut buf, "F3", 7.2, bar_x, py(bar_top + 13.5), "0");
            buf.extend_from_slice(format!("{ir:.4} {ig:.4} {ib:.4} rg\n").as_bytes());
            write_pdf_text_right(&mut buf, "F3", 7.2, bar_x + bar_pt, py(bar_top + 13.5), &bar_lbl);
        } else {
            buf.extend_from_slice(format!("{ir:.4} {ig:.4} {ib:.4} rg\n").as_bytes());
            write_pdf_text_centered(
                &mut buf,
                "F3",
                7.8,
                margin + view_w * 0.5,
                py(ty + title_h * 0.58),
                &scale_caption,
            );
        }

        let stats = project.floor_stats(&floor.id);
        let stats_line = format_floor_stats_line(stats, settings.unit);
        let footer_meta = format!("{sheet_summary} · Units: {} · Architect.io", settings.unit.label());

        buf.extend_from_slice(format!("{ir:.4} {ig:.4} {ib:.4} rg\n").as_bytes());
        write_pdf_text_right(&mut buf, "F3", 8.8, rx, py(row1_y), &stats_line);
        buf.extend_from_slice(format!("{mr:.4} {mg:.4} {mb:.4} rg\n").as_bytes());
        write_pdf_text_right(&mut buf, "F1", 7.8, rx, py(row2_y), &footer_meta);
    }

    buf
}

fn write_pdf_arrow_end(
    buf: &mut Vec<u8>,
    tip: (f64, f64),
    from: (f64, f64),
    page_h: f64,
    end_style: ArrowEnd,
    sw: f64,
) {
    let py = |top_y: f64| pdf_y(page_h, top_y);
    if end_style == ArrowEnd::None {
        return;
    }
    let dx = tip.0 - from.0;
    let dy = tip.1 - from.1;
    let len = dx.hypot(dy);
    if len < 1e-4 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py_v = ux;
    let size = (sw * 4.0).clamp(6.0, 16.0);
    match end_style {
        ArrowEnd::None => {}
        ArrowEnd::FilledArrow => {
            let bx = tip.0 - ux * size;
            let by = tip.1 - uy * size;
            let hw = size * 0.45;
            buf.extend_from_slice(
                format!(
                    "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l h f\n",
                    tip.0,
                    py(tip.1),
                    bx + px * hw,
                    py(by + py_v * hw),
                    bx - px * hw,
                    py(by - py_v * hw),
                )
                .as_bytes(),
            );
        }
        ArrowEnd::OpenArrow => {
            let bx = tip.0 - ux * size;
            let by = tip.1 - uy * size;
            let hw = size * 0.48;
            buf.extend_from_slice(
                format!(
                    "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l S\n",
                    bx + px * hw,
                    py(by + py_v * hw),
                    tip.0,
                    py(tip.1),
                    bx - px * hw,
                    py(by - py_v * hw),
                )
                .as_bytes(),
            );
        }
        ArrowEnd::Dot => {
            let r = (sw * 1.7).clamp(2.5, 7.0);
            let sy = py(tip.1);
            let k = r * 0.552_284_749_830_793_6;
            buf.extend_from_slice(
                format!(
                    "{x0:.2} {sy:.2} m {x0:.2} {yk1:.2} {xk1:.2} {yt:.2} {cx:.2} {yt:.2} c \
                     {xk2:.2} {yt:.2} {xl:.2} {yk1:.2} {xl:.2} {sy:.2} c \
                     {xl:.2} {yk2:.2} {xk2:.2} {yb:.2} {cx:.2} {yb:.2} c \
                     {xk1:.2} {yb:.2} {x0:.2} {yk2:.2} {x0:.2} {sy:.2} c h f\n",
                    cx = tip.0,
                    x0 = tip.0 + r,
                    xl = tip.0 - r,
                    yt = sy + r,
                    yb = sy - r,
                    xk1 = tip.0 + k,
                    xk2 = tip.0 - k,
                    yk1 = sy + k,
                    yk2 = sy - k,
                )
                .as_bytes(),
            );
        }
        ArrowEnd::Tick => {
            let half = size * 0.55;
            buf.extend_from_slice(
                format!(
                    "{:.2} {:.2} m {:.2} {:.2} l S\n",
                    tip.0 + px * half,
                    py(tip.1 + py_v * half),
                    tip.0 - px * half,
                    py(tip.1 - py_v * half),
                )
                .as_bytes(),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_pdf_annotation(
    buf: &mut Vec<u8>,
    project: &Project,
    floor_id: &str,
    an: &Annotation,
    vp: &ViewportTransform,
    page_h: f64,
    text_scale: f64,
    media_refs: &std::collections::HashMap<String, (String, String)>,
) {
    let py = |top_y: f64| pdf_y(page_h, top_y);
    let (r, g, b) = pdf_rgb_from_hex(&an.color);
    let sw = (an.stroke_width * 0.72).max(0.6);
    buf.extend_from_slice(
        format!("q\n1 J 1 j {r:.4} {g:.4} {b:.4} RG {r:.4} {g:.4} {b:.4} rg {sw:.2} w\n")
            .as_bytes(),
    );
    match &an.kind {
        AnnotationKind::Line {
            pts,
            start_arrow,
            end_arrow,
            dashed,
        } => {
            if pts.len() < 2 {
                buf.extend_from_slice(b"Q\n");
                return;
            }
            let screen_pts: Vec<(f64, f64)> = pts.iter().map(|p| vp.w2s(*p)).collect();
            if *dashed {
                buf.extend_from_slice(b"[5 3.5] 0 d\n");
            }
            buf.extend_from_slice(
                format!("{:.2} {:.2} m\n", screen_pts[0].0, py(screen_pts[0].1)).as_bytes(),
            );
            for &(sx, sy) in &screen_pts[1..] {
                buf.extend_from_slice(format!("{sx:.2} {:.2} l\n", py(sy)).as_bytes());
            }
            buf.extend_from_slice(b"S\n");
            if *dashed {
                buf.extend_from_slice(b"[] 0 d\n");
            }
            let n = screen_pts.len();
            write_pdf_arrow_end(buf, screen_pts[0], screen_pts[1], page_h, *start_arrow, sw);
            write_pdf_arrow_end(
                buf,
                screen_pts[n - 1],
                screen_pts[n - 2],
                page_h,
                *end_arrow,
                sw,
            );
        }
        AnnotationKind::Text {
            pos,
            content,
            font_size,
            bold,
            has_leader,
            leader_arrow,
            leader_gap,
            leader_text_attach,
            ..
        } => {
            let (sx, sy) = vp.w2s(*pos);
            let sz = (*font_size * 0.72 * text_scale).clamp(4.0, 96.0);
            let font = if *bold { "F2" } else { "F1" };
            let lines = text_lines(content);
            let m = multiline_text_metrics(content, sz, *bold, *leader_text_attach);
            if *has_leader
                && let Some(tip_w) = an.resolved_leader_tip(project, floor_id)
            {
                let tip_s = vp.w2s(tip_w);
                let (p0, elbow, p_tip) = compute_leader_elbow_box(
                    (sx, sy),
                    m.attach_half_w,
                    m.half_h,
                    m.attach_dy,
                    tip_s,
                    10.0,
                    leader_gap.clamp(0.0, 200.0) * 0.72,
                );
                let leader_sw = (sw * 0.85).clamp(0.75, 2.8);
                buf.extend_from_slice(format!("{leader_sw:.2} w\n").as_bytes());
                if let Some(el) = elbow {
                    buf.extend_from_slice(
                        format!(
                            "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l S\n",
                            p0.0,
                            py(p0.1),
                            el.0,
                            py(el.1),
                            p_tip.0,
                            py(p_tip.1)
                        )
                        .as_bytes(),
                    );
                    write_pdf_arrow_end(buf, p_tip, el, page_h, *leader_arrow, leader_sw);
                } else {
                    buf.extend_from_slice(
                        format!(
                            "{:.2} {:.2} m {:.2} {:.2} l S\n",
                            p0.0,
                            py(p0.1),
                            p_tip.0,
                            py(p_tip.1)
                        )
                        .as_bytes(),
                    );
                    write_pdf_arrow_end(buf, p_tip, p0, page_h, *leader_arrow, leader_sw);
                }
            }
            let start_y = sy + m.first_line_dy;
            for (idx, line) in lines.into_iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let ly = start_y + idx as f64 * m.line_h;
                write_pdf_text_centered(buf, font, sz, sx, py(ly) - sz * 0.32, line);
            }
        }
        AnnotationKind::Scribble { pts, highlighter } => {
            if pts.len() >= 2 {
                if *highlighter {
                    buf.extend_from_slice(b"/GS1 gs\n");
                }
                let (fx, fy) = vp.w2s(pts[0]);
                buf.extend_from_slice(format!("{fx:.2} {:.2} m\n", py(fy)).as_bytes());
                for p in &pts[1..] {
                    let (sx, sy) = vp.w2s(*p);
                    buf.extend_from_slice(format!("{sx:.2} {:.2} l\n", py(sy)).as_bytes());
                }
                buf.extend_from_slice(b"S\n");
            }
        }
        AnnotationKind::Symbol {
            symbol,
            cx,
            cy,
            w,
            h,
            rotation,
            filled,
        } => {
            let prims = symbol_primitives(*symbol, *cx, *cy, *w, *h, *rotation);
            for prim in prims {
                match prim {
                    SymbolPrimitive::Polygon { pts, always_filled } => {
                        if let Some(&first) = pts.first() {
                            let (fx, fy) = vp.w2s(first);
                            buf.extend_from_slice(format!("{fx:.2} {:.2} m\n", py(fy)).as_bytes());
                            for p in &pts[1..] {
                                let (sx, sy) = vp.w2s(*p);
                                buf.extend_from_slice(
                                    format!("{sx:.2} {:.2} l\n", py(sy)).as_bytes(),
                                );
                            }
                            let op = if always_filled || *filled { "B" } else { "S" };
                            buf.extend_from_slice(format!("h {op}\n").as_bytes());
                        }
                    }
                    SymbolPrimitive::Polyline { pts } => {
                        if let Some(&first) = pts.first() {
                            let (fx, fy) = vp.w2s(first);
                            buf.extend_from_slice(format!("{fx:.2} {:.2} m\n", py(fy)).as_bytes());
                            for p in &pts[1..] {
                                let (sx, sy) = vp.w2s(*p);
                                buf.extend_from_slice(
                                    format!("{sx:.2} {:.2} l\n", py(sy)).as_bytes(),
                                );
                            }
                            buf.extend_from_slice(b"S\n");
                        }
                    }
                }
            }
        }
        AnnotationKind::Media { x, y, w, h, .. } => {
            if let Some((img_name, gs_name)) = media_refs.get(&an.id) {
                let (sx, sy_top) = vp.w2s(Vec2::new(*x, *y));
                let sw = w * vp.scale;
                let sh = h * vp.scale;
                let yb = py(sy_top + sh);
                buf.extend_from_slice(
                    format!(
                        "/{gs_name} gs {sw:.2} 0 0 {sh:.2} {sx:.2} {yb:.2} cm /{img_name} Do\n"
                    )
                    .as_bytes(),
                );
            }
        }
    }
    buf.extend_from_slice(b"Q\n");
}

fn write_pdf_shape(
    buf: &mut Vec<u8>,
    geom: &ShapeGeometry,
    vp: &ViewportTransform,
    page_h: f64,
    fill: bool,
    stroke: bool,
) {
    let py = |top_y: f64| pdf_y(page_h, top_y);
    let op = match (fill, stroke) {
        (true, true) => "B",
        (true, false) => "f",
        (false, true) => "S",
        (false, false) => "n",
    };

    match geom {
        ShapeGeometry::Rect {
            x,
            y,
            w,
            h,
            rotation,
        } if rotation.abs() <= 1e-12 => {
            let (sx, sy) = vp.w2s(Vec2::new(*x, *y));
            let sw = w * vp.scale;
            let sh = h * vp.scale;
            buf.extend_from_slice(
                format!("{sx:.2} {yb:.2} {sw:.2} {sh:.2} re {op}\n", yb = py(sy + sh)).as_bytes(),
            );
        }
        ShapeGeometry::Circle { cx, cy, r } => {
            let (sx, sy_top) = vp.w2s(Vec2::new(*cx, *cy));
            let sy = py(sy_top);
            let sr = r * vp.scale;
            let k = sr * 0.552_284_749_830_793_6;
            buf.extend_from_slice(
                format!(
                    "{x0:.2} {sy:.2} m\n\
                     {x0:.2} {y_k1:.2} {x_k1:.2} {y_top:.2} {sx:.2} {y_top:.2} c\n\
                     {x_k2:.2} {y_top:.2} {x_l:.2} {y_k1:.2} {x_l:.2} {sy:.2} c\n\
                     {x_l:.2} {y_k2:.2} {x_k2:.2} {y_bot:.2} {sx:.2} {y_bot:.2} c\n\
                     {x_k1:.2} {y_bot:.2} {x0:.2} {y_k2:.2} {x0:.2} {sy:.2} c\n\
                     h {op}\n",
                    x0 = sx + sr,
                    x_l = sx - sr,
                    y_top = sy + sr,
                    y_bot = sy - sr,
                    x_k1 = sx + k,
                    x_k2 = sx - k,
                    y_k1 = sy + k,
                    y_k2 = sy - k,
                )
                .as_bytes(),
            );
        }
        _ => {
            if let Some(pts) = geom.outline_polygon()
                && let Some(first) = pts.first()
            {
                let (fx, fy) = vp.w2s(*first);
                buf.extend_from_slice(format!("{fx:.2} {:.2} m\n", py(fy)).as_bytes());
                for p in &pts[1..] {
                    let (px, py_top) = vp.w2s(*p);
                    buf.extend_from_slice(format!("{px:.2} {:.2} l\n", py(py_top)).as_bytes());
                }
                buf.extend_from_slice(format!("h {op}\n").as_bytes());
            }
        }
    }
}

fn estimate_text_width(text: &str, font: &str, size: f64) -> f64 {
    let norm = normalize_pdf_text(text);
    if font == "F3" {
        return norm.chars().count() as f64 * size * 0.60;
    }
    let scale = if font == "F2" { 1.04 } else { 1.0 };
    let mut em = 0.0;
    for ch in norm.chars() {
        let w = match ch {
            'i' | 'l' | 'I' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | ' ' => 0.28,
            'f' | 'j' | 'r' | 't' | '(' | ')' | '-' => 0.34,
            'm' | 'w' | 'M' | 'W' | 'Ø' => 0.80,
            'A'..='Z' => 0.66,
            '0'..='9' => 0.56,
            _ => 0.52,
        };
        em += w;
    }
    em * size * scale
}

fn write_pdf_text_left(buf: &mut Vec<u8>, font: &str, size: f64, x: f64, y: f64, text: &str) {
    let encoded = encode_pdf_winansi(text);
    buf.extend_from_slice(format!("BT /{font} {size:.2} Tf 1 0 0 1 {x:.2} {y:.2} Tm (").as_bytes());
    buf.extend_from_slice(&encoded);
    buf.extend_from_slice(b") Tj ET\n");
}

fn write_pdf_text_centered(buf: &mut Vec<u8>, font: &str, size: f64, cx: f64, y: f64, text: &str) {
    let w = estimate_text_width(text, font, size);
    write_pdf_text_left(buf, font, size, cx - w * 0.5, y, text);
}

fn write_pdf_text_right(buf: &mut Vec<u8>, font: &str, size: f64, rx: f64, y: f64, text: &str) {
    let w = estimate_text_width(text, font, size);
    write_pdf_text_left(buf, font, size, rx - w, y, text);
}

fn normalize_pdf_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        match ch {
            '′' | '’' => out.push('\''),
            '″' | '”' => out.push('"'),
            '—' | '–' => out.push('-'),
            '⅛' => out.push_str(" 1/8"),
            '⅜' => out.push_str(" 3/8"),
            '⅝' => out.push_str(" 5/8"),
            '⅞' => out.push_str(" 7/8"),
            c => out.push(c),
        }
    }
    out
}

fn encode_pdf_winansi(s: &str) -> Vec<u8> {
    let norm = normalize_pdf_text(s);
    let mut out = Vec::with_capacity(norm.len() + 8);
    for ch in norm.chars() {
        let byte: u8 = match ch {
            '(' => {
                out.extend_from_slice(b"\\(");
                continue;
            }
            ')' => {
                out.extend_from_slice(b"\\)");
                continue;
            }
            '\\' => {
                out.extend_from_slice(b"\\\\");
                continue;
            }
            c if c.is_ascii() => c as u8,
            '×' => 0xD7,
            '²' => 0xB2,
            'Ø' => 0xD8,
            '·' => 0xB7,
            '¼' => 0xBC,
            '½' => 0xBD,
            '¾' => 0xBE,
            '°' => 0xB0,
            '©' => 0xA9,
            _ => b'?',
        };
        out.push(byte);
    }
    out
}
