//! Architectural sheet exporter: Vector SVG, High-DPI PNG (via resvg/tiny-skia),
//! and Multi-Page Vector PDF 1.4 (pure Rust, zero external runtime dependencies).
//!
//! Supports single-floor sheets, multi-page PDFs, combined multi-floor presentation boards
//! (SVG/PNG at a unified true scale), and batch per-floor file export to a folder.

use crate::color::hex_to_rgb;
use crate::geometry::AREA_EPS;
use crate::model::{AppSettings, BBox, Floor, Footprint, PresenceRole, Project, ShapeGeometry, Vec2};
use crate::units::{format_area, format_length, UnitSystem, METERS_PER_FOOT};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const SVG_SHEET_W: f64 = 1200.0;
const SVG_SHEET_H: f64 = 850.0;

const COMBINED_MARGIN: f64 = 28.0;
const COMBINED_GAP: f64 = 20.0;
const COMBINED_CELL_W: f64 = 1120.0;
const COMBINED_CELL_H_TWO: f64 = 760.0;
const COMBINED_CELL_H_GRID: f64 = 680.0;
const COMBINED_PANEL_HEADER_H: f64 = 34.0;
const COMBINED_TITLE_H: f64 = 68.0;
const MAX_PNG_EDGE_PX: f64 = 4800.0;

// ISO A4 Landscape in PDF points (1 pt = 1/72 inch = 0.3527778 mm).
const PDF_PAGE_W: f64 = 841.89;
const PDF_PAGE_H: f64 = 595.28;
const METERS_PER_PT: f64 = 0.0254 / 72.0;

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
    /// Editor area-lock chips (`LOCK 12.90 m²`) are OFF by default on exported drawings.
    pub include_lock_badges: bool,
    pub png_scale: PngScale,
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
            png_scale: PngScale::X2,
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

fn floor_bbox_or_default(project: &Project, floor: &Floor) -> BBox {
    let mut bounds: Option<BBox> = None;
    for pr in &floor.rooms {
        if let Some(fp) = project.footprint(&pr.fp_id) {
            let bb = fp.geometry.bbox();
            bounds = Some(match bounds {
                None => bb,
                Some(prev) => prev.union(bb),
            });
        }
    }
    bounds.unwrap_or(BBox {
        x: -5.0,
        y: -3.5,
        w: 10.0,
        h: 7.0,
    })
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
    fn fit_floor(
        project: &Project,
        floor: &Floor,
        view_x: f64,
        view_y: f64,
        view_w: f64,
        view_h: f64,
        forced_scale: Option<f64>,
    ) -> Self {
        let bb = floor_bbox_or_default(project, floor);
        let pad = (view_w.min(view_h) * 0.08).max(28.0);
        let avail_w = (view_w - 2.0 * pad).max(40.0);
        let avail_h = (view_h - 2.0 * pad).max(40.0);
        let scale = forced_scale
            .unwrap_or_else(|| (avail_w / bb.w.max(1.0)).min(avail_h / bb.h.max(1.0)));
        let center = bb.center();
        let pan_x = view_x + view_w * 0.5 - center.x * scale;
        let pan_y = view_y + view_h * 0.5 - center.y * scale;
        Self {
            view_x,
            view_y,
            view_w,
            view_h,
            scale,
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
            let candidates_ft = [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0];
            let mut chosen = 5.0;
            for &ft in &candidates_ft {
                let len_units = ft * METERS_PER_FOOT * scale_units_per_m;
                if len_units <= max_bar_units {
                    chosen = ft;
                }
            }
            (chosen * METERS_PER_FOOT, format!("{chosen:.0} ft"))
        }
        _ => {
            let candidates_m = [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0];
            let mut chosen = 2.0;
            for &m in &candidates_m {
                if m * scale_units_per_m <= max_bar_units {
                    chosen = m;
                }
            }
            let lbl = if chosen < 1.0 {
                format!("{:.0} cm", chosen * 100.0)
            } else {
                format!("{chosen:.0} m")
            };
            (chosen, lbl)
        }
    }
}

fn export_grid_step(base_step_m: f64, units_per_m: f64, min_cell_units: f64) -> Option<f64> {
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

fn is_drifted(fp: &Footprint) -> bool {
    fp.area_lock
        && fp
            .area_target
            .is_some_and(|t| (fp.geometry.area() - t).abs() > AREA_EPS)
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
    let margin = 28.0;
    let title_h = if options.include_title_block { 66.0 } else { 0.0 };
    let view_w = SVG_SHEET_W - 2.0 * margin;
    let view_h = SVG_SHEET_H - 2.0 * margin - title_h;
    let vp = ViewportTransform::fit_floor(project, floor, margin, margin, view_w, view_h, None);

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
    let (cols, rows, cell_h) = combined_grid_layout(n);
    let (sheet_w, sheet_h) = combined_sheet_dimensions(n, options.include_title_block);
    let inner_h = cell_h - COMBINED_PANEL_HEADER_H;

    // Compute ONE unified scale across all floors so relative sizes remain true across panels.
    let mut max_w = 1.0_f64;
    let mut max_h = 1.0_f64;
    for fl in &project.floors {
        let bb = floor_bbox_or_default(project, fl);
        max_w = max_w.max(bb.w);
        max_h = max_h.max(bb.h);
    }
    let pad = (COMBINED_CELL_W.min(inner_h) * 0.08).max(28.0);
    let shared_scale = ((COMBINED_CELL_W - 2.0 * pad) / max_w)
        .min((inner_h - 2.0 * pad) / max_h);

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
            Some(shared_scale),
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
            format_area(pstats.total_occupied_area, settings.unit)
        );
        let subtitle = format!("All {} floors · Unified scale", pstats.floor_count);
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
        format_area(stats.occupied_area, unit)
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
    unit: UnitSystem,
) {
    let (bar_m, bar_label) = choose_scale_bar(scale_px_per_m, 180.0, unit);
    let bar_px = bar_m * scale_px_per_m;
    let bar_x = x + w * 0.5 - bar_px * 0.5;
    let bar_y = y + 36.0;

    let _ = writeln!(
        out,
        r##"  <g id="title-block">
    <rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" fill="#F2F0E8" stroke="#1B2530" stroke-width="1.3" />
    <text x="{lx:.2}" y="{ly1:.2}" font-family="Segoe UI, Arial, sans-serif" font-size="16" font-weight="700" fill="#1B2530">{title}</text>
    <text x="{lx:.2}" y="{ly2:.2}" font-family="Segoe UI, Arial, sans-serif" font-size="12" fill="#52616D">{subtitle}</text>
    <rect x="{bx:.2}" y="{by:.2}" width="{bhw:.2}" height="6" fill="#1B2530" />
    <rect x="{bx2:.2}" y="{by:.2}" width="{bhw:.2}" height="6" fill="#F7F6F1" stroke="#1B2530" stroke-width="1" />
    <text x="{bx:.2}" y="{bt:.2}" text-anchor="start" font-family="Consolas, Courier New, monospace" font-size="10" fill="#52616D">0</text>
    <text x="{bmid:.2}" y="{bt:.2}" text-anchor="middle" font-family="Consolas, Courier New, monospace" font-size="10" fill="#52616D">SCALE</text>
    <text x="{bend:.2}" y="{bt:.2}" text-anchor="end" font-family="Consolas, Courier New, monospace" font-size="10" fill="#1B2530">{blbl}</text>
    <text x="{rx:.2}" y="{ly1:.2}" text-anchor="end" font-family="Consolas, Courier New, monospace" font-size="12.5" fill="#1B2530">{stats}</text>
    <text x="{rx:.2}" y="{ly2:.2}" text-anchor="end" font-family="Segoe UI, Arial, sans-serif" font-size="11" fill="#52616D">Units: {unit_lbl} · Architect.io</text>
  </g>"##,
        lx = x + 18.0,
        ly1 = y + 28.0,
        ly2 = y + 48.0,
        rx = x + w - 18.0,
        title = xml_escape(title),
        subtitle = xml_escape(subtitle),
        bx = bar_x,
        by = bar_y,
        bhw = bar_px * 0.5,
        bx2 = bar_x + bar_px * 0.5,
        bmid = bar_x + bar_px * 0.5,
        bend = bar_x + bar_px,
        bt = bar_y - 6.0,
        blbl = xml_escape(&bar_label),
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

    // Optional lower-floor alignment trace
    if options.include_trace_below
        && let Some(below) = project.floor_below(&floor.id)
    {
        let _ = writeln!(out, r#"    <g opacity="0.28">"#);
        for pr in &below.rooms {
            if let Some(fp) = project.footprint(&pr.fp_id) {
                write_svg_shape(out, &fp.geometry, vp, "none", "#1B2530", 1.1, Some("4,4"));
                let (cx, cy) = vp.w2s(fp.geometry.center());
                let _ = writeln!(
                    out,
                    r##"      <text x="{cx:.2}" y="{cy:.2}" text-anchor="middle" dominant-baseline="central" font-family="Segoe UI, Arial, sans-serif" font-size="11" fill="#1B2530">{}</text>"##,
                    xml_escape(&fp.label)
                );
            }
        }
        let _ = writeln!(out, r#"    </g>"#);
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
        let (cx, cy) = vp.w2s(fp.geometry.center());
        let bb = fp.geometry.bbox();
        let (_, top_y) = vp.w2s(Vec2::new(bb.x, bb.y));
        let (_, bot_y) = vp.w2s(Vec2::new(bb.x, bb.max_y()));

        if pr.role == PresenceRole::OpenToBelow {
            if show_label {
                let _ = writeln!(
                    out,
                    r##"      <text x="{cx:.2}" y="{cy:.2}" text-anchor="middle" dominant-baseline="central" font-family="Segoe UI, Arial, sans-serif" font-size="12" fill="#52616D">{} (opening)</text>"##,
                    xml_escape(&fp.label)
                );
            }
            continue;
        }

        if show_label || show_dims {
            let mut lines: Vec<(String, f64, &str, &str, &str)> = Vec::new();
            if show_label {
                lines.push((
                    fp.label.clone(),
                    13.0,
                    "Segoe UI, Arial, sans-serif",
                    "600",
                    "#1B2530",
                ));
            }
            if show_dims {
                lines.push((
                    fp.geometry.dims_readout(settings.unit),
                    11.0,
                    "Consolas, Courier New, monospace",
                    "400",
                    "#52616D",
                ));
                lines.push((
                    format_area(fp.geometry.area(), settings.unit),
                    11.0,
                    "Consolas, Courier New, monospace",
                    "400",
                    "#52616D",
                ));
            }
            let line_h = 15.5;
            let total_h = lines.len() as f64 * line_h;
            let anchor_y = if !show_label {
                bot_y + total_h * 0.5 + 8.0
            } else {
                cy
            };
            let start_y = anchor_y - total_h * 0.5 + line_h * 0.5;
            for (idx, (content, sz, fam, weight, col)) in lines.into_iter().enumerate() {
                let ly = start_y + idx as f64 * line_h;
                let _ = writeln!(
                    out,
                    r#"      <text x="{cx:.2}" y="{ly:.2}" text-anchor="middle" dominant-baseline="central" font-family="{fam}" font-size="{sz:.1}" font-weight="{weight}" fill="{col}">{}</text>"#,
                    xml_escape(&content)
                );
            }
        }

        // Optional editor lock chip (OFF by default on clean architectural exports)
        if fp.area_lock && options.include_lock_badges {
            let drifted = is_drifted(fp);
            let txt = if drifted {
                format!("LOCK {} · not exact", format_area(fp.geometry.area(), settings.unit))
            } else {
                format!("LOCK {}", format_area(fp.geometry.area(), settings.unit))
            };
            let cw = (txt.chars().count() as f64 * 6.8 + 14.0).max(88.0);
            let ch = 19.0;
            let chip_x = cx - cw * 0.5;
            let chip_y = top_y - ch - 6.0;
            let (bg, fg) = if drifted {
                ("#F8EED8", "#9A6410")
            } else {
                ("#E4F0EA", "#2F6B4F")
            };
            let _ = writeln!(
                out,
                r#"      <rect x="{chip_x:.2}" y="{chip_y:.2}" width="{cw:.2}" height="{ch:.2}" rx="3" fill="{bg}" stroke="{fg}" stroke-width="1.1" />
      <text x="{cx:.2}" y="{ty:.2}" text-anchor="middle" dominant-baseline="central" font-family="Consolas, Courier New, monospace" font-size="10.5" fill="{fg}">{}</text>"#,
                xml_escape(&txt),
                ty = chip_y + ch * 0.5
            );
        }
    }
    let _ = writeln!(out, r#"    </g>"#);
    let _ = writeln!(out, r#"  </g>"#);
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
    match *geom {
        ShapeGeometry::Rect { x, y, w, h } => {
            let (sx, sy) = vp.w2s(Vec2::new(x, y));
            let sw = w * vp.scale;
            let sh = h * vp.scale;
            let _ = writeln!(
                out,
                r#"      <rect x="{sx:.2}" y="{sy:.2}" width="{sw:.2}" height="{sh:.2}" fill="{fill}" stroke="{stroke}" stroke-width="{stroke_w:.2}"{dash_attr} />"#
            );
        }
        ShapeGeometry::Circle { cx, cy, r } => {
            let (sx, sy) = vp.w2s(Vec2::new(cx, cy));
            let sr = r * vp.scale;
            let _ = writeln!(
                out,
                r#"      <circle cx="{sx:.2}" cy="{sy:.2}" r="{sr:.2}" fill="{fill}" stroke="{stroke}" stroke-width="{stroke_w:.2}"{dash_attr} />"#
            );
        }
        ShapeGeometry::Tri { .. } | ShapeGeometry::L { .. } => {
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

    let mut objects: Vec<Vec<u8>> = Vec::with_capacity(5 + target_floors.len() * 2);
    let page_count = target_floors.len();

    let mut kids_refs = String::new();
    for i in 0..page_count {
        if i > 0 {
            kids_refs.push(' ');
        }
        let _ = write!(kids_refs, "{} 0 R", 6 + i * 2);
    }

    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(
        format!("<< /Type /Pages /Kids [{kids_refs}] /Count {page_count} >>").into_bytes(),
    );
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

    for (sheet_idx, &floor_idx) in target_floors.iter().enumerate() {
        let floor = &project.floors[floor_idx];
        let stream = build_pdf_page_stream(
            project,
            floor,
            sheet_idx + 1,
            page_count,
            settings,
            options,
        );
        let content_obj_id = 7 + sheet_idx * 2;

        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PDF_PAGE_W:.2} {PDF_PAGE_H:.2}] \
             /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >> >> \
             /Contents {content_obj_id} 0 R >>"
        );
        objects.push(page_dict.into_bytes());

        let mut content_obj = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
        content_obj.extend_from_slice(&stream);
        content_obj.extend_from_slice(b"\nendstream");
        objects.push(content_obj);
    }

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

fn py(top_y: f64) -> f64 {
    PDF_PAGE_H - top_y
}

fn build_pdf_page_stream(
    project: &Project,
    floor: &Floor,
    sheet_num: usize,
    sheet_total: usize,
    settings: &AppSettings,
    options: &ExportOptions,
) -> Vec<u8> {
    let margin = 22.0;
    let title_h = if options.include_title_block { 48.0 } else { 0.0 };
    let view_w = PDF_PAGE_W - 2.0 * margin;
    let view_h = PDF_PAGE_H - 2.0 * margin - title_h;
    let vp = ViewportTransform::fit_floor(project, floor, margin, margin, view_w, view_h, None);

    let mut buf: Vec<u8> = Vec::with_capacity(16 * 1024);

    // 1. Warm drafting paper page background
    let (pr, pg, pb) = pdf_rgb_from_hex("#F7F6F1");
    buf.extend_from_slice(
        format!("{pr:.4} {pg:.4} {pb:.4} rg 0 0 {PDF_PAGE_W:.2} {PDF_PAGE_H:.2} re f\n").as_bytes(),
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
        if (ix1 - ix0) <= 500 && (iy1 - iy0) <= 500 {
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

    // 4. Optional lower-floor trace
    if options.include_trace_below
        && let Some(below) = project.floor_below(&floor.id)
    {
        buf.extend_from_slice(b"q\n0.72 0.73 0.75 RG 0.72 0.73 0.75 rg 0.75 w [3 3] 0 d\n");
        for pr in &below.rooms {
            if let Some(fp) = project.footprint(&pr.fp_id) {
                write_pdf_shape(&mut buf, &fp.geometry, &vp, false, true);
                let (cx, cy) = vp.w2s(fp.geometry.center());
                write_pdf_text_centered(&mut buf, "F1", 8.0, cx, py(cy) - 2.5, &fp.label);
            }
        }
        buf.extend_from_slice(b"Q\n");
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
                write_pdf_shape(&mut buf, &fp.geometry, &vp, true, true);
                buf.extend_from_slice(b"Q\n");
            }
            PresenceRole::OpenToBelow => {
                buf.extend_from_slice(
                    format!("q\n{ir:.4} {ig:.4} {ib:.4} RG 1.05 w [5 3.5] 0 d\n").as_bytes(),
                );
                write_pdf_shape(&mut buf, &fp.geometry, &vp, false, true);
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
        let (cx, cy) = vp.w2s(fp.geometry.center());
        let bb = fp.geometry.bbox();
        let (_, top_y) = vp.w2s(Vec2::new(bb.x, bb.y));
        let (_, bot_y) = vp.w2s(Vec2::new(bb.x, bb.max_y()));

        if pr.role == PresenceRole::OpenToBelow {
            if show_label {
                buf.extend_from_slice(format!("{mr:.4} {mg:.4} {mb:.4} rg\n").as_bytes());
                write_pdf_text_centered(
                    &mut buf,
                    "F1",
                    8.5,
                    cx,
                    py(cy) - 3.0,
                    &format!("{} (opening)", fp.label),
                );
            }
            continue;
        }

        if show_label || show_dims {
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
                    size: 9.0,
                    rgb: (ir, ig, ib),
                });
            }
            if show_dims {
                lines.push(PdfLine {
                    content: fp.geometry.dims_readout(settings.unit),
                    font: "F3",
                    size: 7.8,
                    rgb: (mr, mg, mb),
                });
                lines.push(PdfLine {
                    content: format_area(fp.geometry.area(), settings.unit),
                    font: "F3",
                    size: 7.8,
                    rgb: (mr, mg, mb),
                });
            }
            let line_h = 11.0;
            let total_h = lines.len() as f64 * line_h;
            let anchor_y = if !show_label {
                bot_y + total_h * 0.5 + 6.0
            } else {
                cy
            };
            let start_y = anchor_y - total_h * 0.5 + line_h * 0.5;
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

        // Optional editor lock chip (OFF by default on clean exports)
        if fp.area_lock && options.include_lock_badges {
            let drifted = is_drifted(fp);
            let txt = if drifted {
                format!("LOCK {} - not exact", format_area(fp.geometry.area(), settings.unit))
            } else {
                format!("LOCK {}", format_area(fp.geometry.area(), settings.unit))
            };
            let cw = (estimate_text_width(&txt, "F3", 7.2) + 10.0).max(60.0);
            let ch = 13.5;
            let chip_x = cx - cw * 0.5;
            let chip_top = top_y - ch - 4.5;
            let (bg_hex, fg_hex) = if drifted {
                ("#F8EED8", "#9A6410")
            } else {
                ("#E4F0EA", "#2F6B4F")
            };
            let (br, bg, bb_c) = pdf_rgb_from_hex(bg_hex);
            let (fr, fg, fb) = pdf_rgb_from_hex(fg_hex);
            buf.extend_from_slice(
                format!(
                    "q\n{br:.4} {bg:.4} {bb_c:.4} rg {fr:.4} {fg:.4} {fb:.4} RG 0.8 w \
                     {chip_x:.2} {cy_bot:.2} {cw:.2} {ch:.2} re B\n\
                     {fr:.4} {fg:.4} {fb:.4} rg\n",
                    cy_bot = py(chip_top + ch)
                )
                .as_bytes(),
            );
            write_pdf_text_centered(&mut buf, "F3", 7.2, cx, py(chip_top + ch * 0.5) - 2.3, &txt);
            buf.extend_from_slice(b"Q\n");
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

    // 8. Architectural Title Block + Graphic Scale Bar + Metric Ratio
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

        let lx = margin + 14.0;
        let rx = margin + view_w - 14.0;
        let sheet_label = if sheet_total > 1 {
            format!("{}  (Sheet {sheet_num} of {sheet_total})", floor.name)
        } else {
            floor.name.clone()
        };

        buf.extend_from_slice(format!("{ir:.4} {ig:.4} {ib:.4} rg\n").as_bytes());
        write_pdf_text_left(&mut buf, "F2", 12.0, lx, py(ty + 20.0), &project.name);
        buf.extend_from_slice(format!("{mr:.4} {mg:.4} {mb:.4} rg\n").as_bytes());
        write_pdf_text_left(&mut buf, "F1", 8.8, lx, py(ty + 35.0), &sheet_label);

        let (bar_m, bar_lbl) = choose_scale_bar(vp.scale, 130.0, settings.unit);
        let bar_pt = bar_m * vp.scale;
        let bar_x = margin + view_w * 0.5 - bar_pt * 0.5;
        let bar_top = ty + 25.0;
        let ratio = ((1.0 / METERS_PER_PT) / vp.scale).round().max(1.0) as u64;
        let scale_caption = format!("SCALE 1:{ratio}");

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
        write_pdf_text_left(&mut buf, "F3", 7.2, bar_x, py(bar_top - 4.0), "0");
        write_pdf_text_centered(
            &mut buf,
            "F3",
            7.2,
            bar_x + bar_pt * 0.5,
            py(bar_top - 4.0),
            &scale_caption,
        );
        buf.extend_from_slice(format!("{ir:.4} {ig:.4} {ib:.4} rg\n").as_bytes());
        write_pdf_text_right(&mut buf, "F3", 7.2, bar_x + bar_pt, py(bar_top - 4.0), &bar_lbl);

        let stats = project.floor_stats(&floor.id);
        let stats_line = format_floor_stats_line(stats, settings.unit);
        let footer_meta = format!("Units: {} · Architect.io", settings.unit.label());

        buf.extend_from_slice(format!("{ir:.4} {ig:.4} {ib:.4} rg\n").as_bytes());
        write_pdf_text_right(&mut buf, "F3", 9.0, rx, py(ty + 20.0), &stats_line);
        buf.extend_from_slice(format!("{mr:.4} {mg:.4} {mb:.4} rg\n").as_bytes());
        write_pdf_text_right(&mut buf, "F1", 8.0, rx, py(ty + 35.0), &footer_meta);
    }

    let _ = format_length;
    buf
}

fn write_pdf_shape(
    buf: &mut Vec<u8>,
    geom: &ShapeGeometry,
    vp: &ViewportTransform,
    fill: bool,
    stroke: bool,
) {
    let op = match (fill, stroke) {
        (true, true) => "B",
        (true, false) => "f",
        (false, true) => "S",
        (false, false) => "n",
    };

    match *geom {
        ShapeGeometry::Rect { x, y, w, h } => {
            let (sx, sy) = vp.w2s(Vec2::new(x, y));
            let sw = w * vp.scale;
            let sh = h * vp.scale;
            buf.extend_from_slice(
                format!("{sx:.2} {yb:.2} {sw:.2} {sh:.2} re {op}\n", yb = py(sy + sh)).as_bytes(),
            );
        }
        ShapeGeometry::Circle { cx, cy, r } => {
            let (sx, sy_top) = vp.w2s(Vec2::new(cx, cy));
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
        ShapeGeometry::Tri { .. } | ShapeGeometry::L { .. } => {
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
