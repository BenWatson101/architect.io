//! Pure shape geometry engine implementing INV1 (area-lock fidelity),
//! INV6 (shape-generic resize pipeline), room rotation with 45° snapping,
//! free-draw simple-polygon validation, and exact per-shape collision/hit testing.

use crate::model::{BBox, LeaderTextAttachment, ShapeGeometry, ShapeKind, SymbolKind, Vec2};
use crate::units::{format_length, format_length_compact, UnitSystem};
use std::f64::consts::{FRAC_PI_4, PI, TAU};

/// Minimum non-degenerate dimension for room sides, circle radius, and L arms/notches (meters).
pub const MIN_DIM: f64 = 0.5;
/// Minimum non-degenerate area for free-draw polygons (m²).
pub const MIN_POLY_AREA: f64 = 0.10;
/// Exactness tolerance for area-lock comparisons (m²).
pub const AREA_EPS: f64 = 1e-6;
/// Magnetic 45-degree rotation snap window (degrees).
pub const ROTATE_SNAP_THRESHOLD_DEG: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Axis {
    X,
    Y,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleId {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
    Radius,
    Vertex(usize),
    InnerNotch,
    /// Top-right vertex of an L-room's left arm `(x + leg_w, y)`.
    LTopRight,
    /// Midpoint of an L-room's inner vertical notch wall `(x + leg_w, y + (h - leg_h)/2)`.
    LInnerV,
    /// Midpoint of an L-room's inner horizontal notch wall `(x + (leg_w + w)/2, y + h - leg_h)`.
    LInnerH,
    /// Dedicated drag handle beside a selected room's label/dims/area block to reposition it inside the room.
    RoomLabel,
    Rotate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleDir {
    EW,
    NS,
    NWSE,
    NESW,
    Move,
    Rotate,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Handle {
    pub id: HandleId,
    pub pos: Vec2,
    pub dir: HandleDir,
    pub rejected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DragResult {
    pub geometry: ShapeGeometry,
    /// When locked and min-clamp wins, holds the drifted actual area (`Some(actual_area)`).
    pub drift: Option<f64>,
    /// True when the handle cannot move (e.g. locked circle radius or self-intersecting polygon vertex).
    pub rejected: bool,
}

/// Abstract snapping interface passed into the shape-generic drag pipeline (INV2).
pub trait SnapProvider {
    fn snap_point(&mut self, p: Vec2) -> Vec2;
    fn snap_scalar(&mut self, val: f64, axis: Axis, other_coord: f64) -> f64;
    /// Snap a 1D resize distance `raw_dist` measured from `origin` along unit vector `dir`.
    /// `half_span` is half the length of the moving edge perpendicular to `dir`; candidates
    /// outside `[min_dist, max_dist]` are ignored so snap hits match reachable geometry.
    fn snap_along_axis(
        &mut self,
        origin: Vec2,
        dir: Vec2,
        raw_dist: f64,
        half_span: f64,
        min_dist: f64,
        max_dist: f64,
    ) -> f64;
    fn snap_radius(&mut self, r: f64, center: Vec2) -> f64;
    fn snap_on_line(&mut self, projected: Vec2, origin: Vec2, dir_x: f64, dir_y: f64) -> Vec2;
}

/// No-op snap provider used when snapping is off or Alt is held.
pub struct NoSnap;

impl SnapProvider for NoSnap {
    fn snap_point(&mut self, p: Vec2) -> Vec2 {
        p
    }
    fn snap_scalar(&mut self, val: f64, _axis: Axis, _other_coord: f64) -> f64 {
        val
    }
    fn snap_along_axis(
        &mut self,
        _origin: Vec2,
        _dir: Vec2,
        raw_dist: f64,
        _half_span: f64,
        _min_dist: f64,
        _max_dist: f64,
    ) -> f64 {
        raw_dist
    }
    fn snap_radius(&mut self, r: f64, _center: Vec2) -> f64 {
        r
    }
    fn snap_on_line(&mut self, projected: Vec2, _origin: Vec2, _dir_x: f64, _dir_y: f64) -> Vec2 {
        projected
    }
}

pub fn rotate_pt(p: Vec2, pivot: Vec2, angle_rad: f64) -> Vec2 {
    if angle_rad.abs() <= 1e-12 {
        return p;
    }
    let (s, c) = angle_rad.sin_cos();
    let dx = p.x - pivot.x;
    let dy = p.y - pivot.y;
    Vec2::new(pivot.x + dx * c - dy * s, pivot.y + dx * s + dy * c)
}

/// Wrap angle cleanly into `(-PI, PI]` and zero out tiny numerical noise.
pub fn normalize_angle_rad(angle: f64) -> f64 {
    if !angle.is_finite() {
        return 0.0;
    }
    let mut a = angle.rem_euclid(TAU);
    if a > PI {
        a -= TAU;
    }
    if a.abs() < 1e-9 || (a - PI).abs() < 1e-9 {
        if a.abs() < 1e-9 {
            return 0.0;
        }
        return PI;
    }
    a
}

/// Snap an angle to 45° multiples when `force_45` is true (e.g. Shift held) or
/// magnetically within ±8° when `magnetic` is true (normal snapping enabled).
/// Returns `(angle_rad, did_snap)`.
pub fn snap_angle_45(angle_rad: f64, magnetic: bool, force_45: bool) -> (f64, bool) {
    let nearest = (angle_rad / FRAC_PI_4).round() * FRAC_PI_4;
    if force_45 {
        return (normalize_angle_rad(nearest), true);
    }
    if magnetic {
        let thresh = ROTATE_SNAP_THRESHOLD_DEG.to_radians();
        if (angle_rad - nearest).abs() <= thresh {
            return (normalize_angle_rad(nearest), true);
        }
    }
    (normalize_angle_rad(angle_rad), false)
}

pub fn l_area(w: f64, h: f64, leg_w: f64, leg_h: f64) -> f64 {
    w * h - (w - leg_w) * (h - leg_h)
}

pub fn l_outline(x: f64, y: f64, w: f64, h: f64, leg_w: f64, leg_h: f64) -> [Vec2; 6] {
    let xm = x + leg_w;
    let ym = y + h - leg_h;
    [
        Vec2::new(x, y),
        Vec2::new(xm, y),
        Vec2::new(xm, ym),
        Vec2::new(x + w, ym),
        Vec2::new(x + w, y + h),
        Vec2::new(x, y + h),
    ]
}

pub fn dist_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    closest_point_on_segment(p, a, b).1
}

/// Returns `(closest_point_on_segment_ab, distance)`.
pub fn closest_point_on_segment(p: Vec2, a: Vec2, b: Vec2) -> (Vec2, f64) {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-12 {
        return (a, p.dist(a));
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    let q = Vec2::new(a.x + t * abx, a.y + t * aby);
    (q, p.dist(q))
}

fn orient(a: Vec2, b: Vec2, c: Vec2) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn on_segment_bbox(p: Vec2, a: Vec2, b: Vec2, eps: f64) -> bool {
    p.x >= a.x.min(b.x) - eps
        && p.x <= a.x.max(b.x) + eps
        && p.y >= a.y.min(b.y) - eps
        && p.y <= a.y.max(b.y) + eps
}

/// True if closed segments `[a, b]` and `[c, d]` intersect, cross, or touch (including collinear overlap).
pub fn segments_intersect(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    const EPS: f64 = 1e-9;
    // Fast AABB reject
    if a.x.max(b.x) < c.x.min(d.x) - EPS
        || c.x.max(d.x) < a.x.min(b.x) - EPS
        || a.y.max(b.y) < c.y.min(d.y) - EPS
        || c.y.max(d.y) < a.y.min(b.y) - EPS
    {
        return false;
    }

    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);

    if (o1 > EPS && o2 < -EPS || o1 < -EPS && o2 > EPS)
        && (o3 > EPS && o4 < -EPS || o3 < -EPS && o4 > EPS)
    {
        return true;
    }
    if o1.abs() <= EPS && on_segment_bbox(c, a, b, EPS) {
        return true;
    }
    if o2.abs() <= EPS && on_segment_bbox(d, a, b, EPS) {
        return true;
    }
    if o3.abs() <= EPS && on_segment_bbox(a, c, d, EPS) {
        return true;
    }
    if o4.abs() <= EPS && on_segment_bbox(b, c, d, EPS) {
        return true;
    }
    false
}

/// Project `pt` onto segment `(a, b)`, returning `(closest_point, t_in_0_1, distance)`.
pub fn project_point_to_segment(pt: Vec2, a: Vec2, b: Vec2) -> (Vec2, f64, f64) {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-12 {
        return (a, 0.0, pt.dist(a));
    }
    let t = (((pt.x - a.x) * abx + (pt.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    let closest = Vec2::new(a.x + abx * t, a.y + aby * t);
    (closest, t, pt.dist(closest))
}

pub type LeaderPolyline = ((f64, f64), Option<(f64, f64)>, (f64, f64));

/// Split multiline text content into lines (always at least 1 line, preserving blank lines).
pub fn text_lines(content: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = content
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    if lines.is_empty() {
        lines.push("");
    }
    lines
}

/// Compute `(half_w, half_h, line_h, attach_dy)` for a centered (single- or multi-line) text block,
/// where `attach_dy` is the vertical offset from block center to the Revit-style leader attachment
/// line (`Top` / `Middle` / `Bottom`).
pub fn multiline_text_metrics(
    content: &str,
    font_size: f64,
    char_width_factor: f64,
    attach: LeaderTextAttachment,
) -> (f64, f64, f64, f64) {
    let lines = text_lines(content);
    let line_count = lines.len().max(1);
    let max_chars = lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(2);
    let line_h = font_size * 1.28;
    let half_w = (max_chars as f64 * font_size * char_width_factor) * 0.5;
    let half_h = (line_count as f64 * line_h) * 0.5;
    let attach_dy = match attach {
        LeaderTextAttachment::Top => -half_h + line_h * 0.5,
        LeaderTextAttachment::Middle => 0.0,
        LeaderTextAttachment::Bottom => half_h - line_h * 0.5,
    };
    (half_w, half_h, line_h, attach_dy)
}

/// Compute a crisp architectural leader polyline `(start, optional_elbow, tip)` in 2D screen or sheet units,
/// honoring multiline text height, custom leader spacing `gap`, and Revit-style vertical attachment `attach_dy`.
pub fn compute_leader_elbow_box(
    text_center: (f64, f64),
    text_half_w: f64,
    text_half_h: f64,
    attach_dy: f64,
    tip: (f64, f64),
    shoulder_len: f64,
    gap: f64,
) -> LeaderPolyline {
    let dx = tip.0 - text_center.0;
    let dir = if dx >= 0.0 { 1.0 } else { -1.0 };
    let gap = gap.max(0.0);
    let attach_y = text_center.1 + attach_dy;
    let start_x = text_center.0 + dir * (text_half_w + gap);
    let elbow_x = start_x + dir * shoulder_len;
    if dx.abs() >= text_half_w + gap + shoulder_len * 0.65 {
        ((start_x, attach_y), Some((elbow_x, attach_y)), tip)
    } else {
        // Tip sits almost directly above or below text: exit cleanly from top/bottom center.
        let dy = tip.1 - text_center.1;
        let v_dir = if dy >= 0.0 { 1.0 } else { -1.0 };
        let start_y = text_center.1 + v_dir * (text_half_h + gap);
        ((text_center.0, start_y), None, tip)
    }
}

/// Single-line convenience wrapper for `compute_leader_elbow_box`.
pub fn compute_leader_elbow(
    text_center: (f64, f64),
    text_half_w: f64,
    tip: (f64, f64),
    shoulder_len: f64,
    gap: f64,
) -> LeaderPolyline {
    compute_leader_elbow_box(text_center, text_half_w, 7.0, 0.0, tip, shoulder_len, gap)
}

/// True if two adjacent edges `(a -> shared)` and `(shared -> c)` fold 180° back onto each other.
pub fn adjacent_segments_overlap(a: Vec2, shared: Vec2, c: Vec2) -> bool {
    let u = Vec2::new(a.x - shared.x, a.y - shared.y);
    let v = Vec2::new(c.x - shared.x, c.y - shared.y);
    let lu = u.x.hypot(u.y);
    let lv = v.x.hypot(v.y);
    if lu < 1e-6 || lv < 1e-6 {
        return true;
    }
    let cross = (u.x * v.y - u.y * v.x).abs() / (lu * lv);
    let dot = (u.x * v.x + u.y * v.y) / (lu * lv);
    // Collinear pointing in the same direction from `shared` => exact overlap!
    cross < 1e-4 && dot > 0.0
}

/// Strict simplicity test for a closed polygon: `>= 3` vertices, no zero-length edges,
/// no 180° fold-backs, and no non-adjacent edges crossing or touching.
pub fn polygon_is_simple(pts: &[Vec2]) -> bool {
    let n = pts.len();
    if n < 3 || !pts.iter().all(|p| p.is_finite()) {
        return false;
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if a.dist(b) < 1e-3 {
            return false;
        }
        let prev = pts[(i + n - 1) % n];
        if adjacent_segments_overlap(prev, a, b) {
            return false;
        }
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 2)..n {
            // Skip wrap-around adjacent edge (n-1 -> 0) when i == 0.
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            if segments_intersect(a, b, c, d) {
                return true_false();
            }
        }
    }
    true
}

#[inline]
fn true_false() -> bool {
    false
}

/// Checks if appending segment `(pts.last() -> next_pt)` to an open polyline would
/// overlap or cross any existing edge. When `closing_to_start` is true (`next_pt == pts[0]`),
/// sharing `pts[0]` with edge `0` is allowed unless it folds 180° onto edge `0`.
pub fn polyline_segment_intersects_existing(
    pts: &[Vec2],
    next_pt: Vec2,
    closing_to_start: bool,
) -> bool {
    let n = pts.len();
    if n == 0 {
        return false;
    }
    let last = pts[n - 1];
    if last.dist(next_pt) < 0.05 {
        return true;
    }
    if n >= 2 && adjacent_segments_overlap(pts[n - 2], last, next_pt) {
        return true;
    }
    if n < 2 {
        return false;
    }

    if closing_to_start {
        if n < 3 {
            return true;
        }
        // Check adjacent fold-back at pts[0]
        if adjacent_segments_overlap(last, pts[0], pts[1]) {
            return true;
        }
        // Check against all non-adjacent edges 1 .. n-3
        for i in 1..(n - 2) {
            if segments_intersect(last, next_pt, pts[i], pts[i + 1]) {
                return true;
            }
        }
        return false;
    }

    // Open segment: must not intersect any existing edge 0 .. n-3 (and also not hit pts[0])
    for i in 0..(n - 2) {
        if segments_intersect(last, next_pt, pts[i], pts[i + 1]) {
            return true;
        }
    }
    false
}

pub fn polygon_area(pts: &[Vec2]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        sum += a.x * b.y - b.x * a.y;
    }
    sum.abs() * 0.5
}

pub fn point_in_polygon(pt: Vec2, pts: &[Vec2]) -> bool {
    let n = pts.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let pi = pts[i];
        let pj = pts[j];
        let intersects = ((pi.y > pt.y) != (pj.y > pt.y))
            && (pt.x < (pj.x - pi.x) * (pt.y - pi.y) / (pj.y - pi.y) + pi.x);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Signed distance from `pt` to polygon boundary (positive inside, negative outside).
fn signed_dist_to_polygon(pt: Vec2, pts: &[Vec2]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return -1.0;
    }
    let mut min_d = f64::INFINITY;
    for i in 0..n {
        let d = dist_to_segment(pt, pts[i], pts[(i + 1) % n]);
        if d < min_d {
            min_d = d;
        }
    }
    if point_in_polygon(pt, pts) {
        min_d
    } else {
        -min_d
    }
}

fn horizontal_chord_intervals(y: f64, pts: &[Vec2]) -> Vec<(f64, f64)> {
    let n = pts.len();
    let mut xs = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
            let t = (y - a.y) / (b.y - a.y);
            xs.push(a.x + t * (b.x - a.x));
        }
    }
    xs.sort_by(|u, v| u.total_cmp(v));
    xs.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])).collect()
}

fn vertical_chord_intervals(x: f64, pts: &[Vec2]) -> Vec<(f64, f64)> {
    let n = pts.len();
    let mut ys = Vec::with_capacity(n);
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        if (a.x <= x && b.x > x) || (b.x <= x && a.x > x) {
            let t = (x - a.x) / (b.x - a.x);
            ys.push(a.y + t * (b.y - a.y));
        }
    }
    ys.sort_by(|u, v| u.total_cmp(v));
    ys.as_chunks::<2>().0.iter().map(|p| (p[0], p[1])).collect()
}

fn horizontal_clearance_at(x: f64, y: f64, pts: &[Vec2]) -> f64 {
    for (x0, x1) in horizontal_chord_intervals(y, pts) {
        if x >= x0 && x <= x1 {
            return (x - x0).min(x1 - x);
        }
    }
    0.0
}

fn vertical_clearance_at(x: f64, y: f64, pts: &[Vec2]) -> f64 {
    for (y0, y1) in vertical_chord_intervals(x, pts) {
        if y >= y0 && y <= y1 {
            return (y - y0).min(y1 - y);
        }
    }
    0.0
}

/// Label-aware interior quality score: finds the roomiest pocket for a horizontal text block
/// (~2.2:1 aspect ratio) while staying well clear of concave/reflex corners and centering
/// cleanly along wide or tall wings.
fn label_anchor_score(pt: Vec2, pts: &[Vec2]) -> f64 {
    let d = signed_dist_to_polygon(pt, pts);
    if d <= 1e-6 {
        return d;
    }
    let band = d * 0.35;
    let hc = horizontal_clearance_at(pt.x, pt.y, pts)
        .min(horizontal_clearance_at(pt.x, pt.y - band, pts))
        .min(horizontal_clearance_at(pt.x, pt.y + band, pts));
    let vc = vertical_clearance_at(pt.x, pt.y, pts);
    let box_fit = d.min(hc / 2.2);
    box_fit + 0.04 * hc.min(d * 8.0) + 0.04 * vc.min(d * 8.0) + 0.02 * d
}

/// Guaranteed natural interior label anchor for arbitrary (including concave) simple polygons.
/// Avoids placing labels on reflex/concave corners by maximizing the inscribed horizontal label
/// clearance (label-aware pole of inaccessibility) and refining locally to sub-millimeter center.
pub fn polygon_interior_anchor(pts: &[Vec2]) -> Vec2 {
    let n = pts.len();
    if n == 0 {
        return Vec2::ZERO;
    }
    if n < 3 {
        let sx: f64 = pts.iter().map(|p| p.x).sum();
        let sy: f64 = pts.iter().map(|p| p.y).sum();
        return Vec2::new(sx / n as f64, sy / n as f64);
    }

    let bb = bbox_of_points(pts);
    if bb.w <= 1e-6 || bb.h <= 1e-6 {
        return bb.center();
    }

    let mut best_pt = pts[0];
    let mut best_score = f64::NEG_INFINITY;
    let mut consider = |p: Vec2| {
        let sc = label_anchor_score(p, pts);
        if sc > best_score {
            best_score = sc;
            best_pt = p;
        }
    };

    // 1. Area-weighted centroid (evaluated by the same clearance score — never blindly accepted
    //    if it lands right on top of a concave/reflex corner!).
    let mut a2 = 0.0;
    let mut cx = 0.0;
    let mut cy = 0.0;
    for i in 0..n {
        let p = pts[i];
        let q = pts[(i + 1) % n];
        let cr = p.x * q.y - q.x * p.y;
        a2 += cr;
        cx += (p.x + q.x) * cr;
        cy += (p.y + q.y) * cr;
    }
    if a2.abs() > 1e-9 {
        consider(Vec2::new(cx / (3.0 * a2), cy / (3.0 * a2)));
    }

    // 2. Horizontal scanline chord midpoints (and quarter-points on wide spans)
    let h_samples = 23;
    for s in 1..=h_samples {
        let y = bb.y + bb.h * (s as f64 / (h_samples + 1) as f64);
        for (x0, x1) in horizontal_chord_intervals(y, pts) {
            consider(Vec2::new((x0 + x1) * 0.5, y));
            if (x1 - x0) > bb.w * 0.35 {
                consider(Vec2::new(x0 + (x1 - x0) * 0.25, y));
                consider(Vec2::new(x0 + (x1 - x0) * 0.75, y));
            }
        }
    }

    // 3. Vertical scanline chord midpoints (ensures tall narrow wings are sampled dead-center)
    let v_samples = 17;
    for s in 1..=v_samples {
        let x = bb.x + bb.w * (s as f64 / (v_samples + 1) as f64);
        for (y0, y1) in vertical_chord_intervals(x, pts) {
            consider(Vec2::new(x, (y0 + y1) * 0.5));
        }
    }

    // 4. Coarse 2D grid inside bbox (catches diagonal corridors, stars, and tilted arms)
    let grid_n = 11;
    for ix in 1..=grid_n {
        let x = bb.x + bb.w * (ix as f64 / (grid_n + 1) as f64);
        for iy in 1..=grid_n {
            let y = bb.y + bb.h * (iy as f64 / (grid_n + 1) as f64);
            consider(Vec2::new(x, y));
        }
    }

    // 5. Local coordinate refinement (5 halving passes -> smooth, jitter-free centering)
    drop(consider);
    let mut step_x = bb.w / 24.0;
    let mut step_y = bb.h / 24.0;
    let offsets = [
        (-1.0, 0.0),
        (1.0, 0.0),
        (0.0, -1.0),
        (0.0, 1.0),
        (-1.0, -1.0),
        (1.0, -1.0),
        (-1.0, 1.0),
        (1.0, 1.0),
    ];
    for _ in 0..5 {
        let center = best_pt;
        for &(ox, oy) in &offsets {
            let cand = Vec2::new(center.x + ox * step_x, center.y + oy * step_y);
            let sc = label_anchor_score(cand, pts);
            if sc > best_score {
                best_score = sc;
                best_pt = cand;
            }
        }
        step_x *= 0.5;
        step_y *= 0.5;
    }

    best_pt
}

fn point_in_triangle(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> bool {
    let sign = |p1: Vec2, p2: Vec2, p3: Vec2| {
        (p1.x - p3.x) * (p2.y - p3.y) - (p2.x - p3.x) * (p1.y - p3.y)
    };
    let d1 = sign(p, a, b);
    let d2 = sign(p, b, c);
    let d3 = sign(p, c, a);
    let has_neg = (d1 < -1e-9) || (d2 < -1e-9) || (d3 < -1e-9);
    let has_pos = (d1 > 1e-9) || (d2 > 1e-9) || (d3 > 1e-9);
    !(has_neg && has_pos)
}

fn bbox_of_points(pts: &[Vec2]) -> BBox {
    let Some(&first) = pts.first() else {
        return BBox { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
    };
    let mut x0 = first.x;
    let mut x1 = first.x;
    let mut y0 = first.y;
    let mut y1 = first.y;
    for p in &pts[1..] {
        x0 = x0.min(p.x);
        x1 = x1.max(p.x);
        y0 = y0.min(p.y);
        y1 = y1.max(p.y);
    }
    BBox {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

fn polygon_intersects_rect(poly: &[Vec2], r: BBox) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let corners = [
        Vec2::new(r.x, r.y),
        Vec2::new(r.max_x(), r.y),
        Vec2::new(r.max_x(), r.max_y()),
        Vec2::new(r.x, r.max_y()),
    ];
    // 1. Any corner of rect inside polygon
    if corners.iter().any(|&c| point_in_polygon(c, poly)) {
        return true;
    }
    // 2. Any vertex of polygon inside rect
    if poly.iter().any(|p| {
        p.x >= r.x && p.x <= r.max_x() && p.y >= r.y && p.y <= r.max_y()
    }) {
        return true;
    }
    // 3. Any polygon edge intersects any rect edge
    let rect_edges = [
        (corners[0], corners[1]),
        (corners[1], corners[2]),
        (corners[2], corners[3]),
        (corners[3], corners[0]),
    ];
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        for &(c, d) in &rect_edges {
            if segments_intersect(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

impl ShapeGeometry {
    pub fn kind(&self) -> ShapeKind {
        match self {
            ShapeGeometry::Rect { .. } => ShapeKind::Rect,
            ShapeGeometry::Circle { .. } => ShapeKind::Circle,
            ShapeGeometry::Tri { .. } => ShapeKind::Tri,
            ShapeGeometry::L { .. } => ShapeKind::L,
            ShapeGeometry::Poly { .. } => ShapeKind::Poly,
        }
    }

    pub fn supports_area_lock(&self) -> bool {
        !matches!(self, ShapeGeometry::Poly { .. })
    }

    pub fn rotation(&self) -> f64 {
        match *self {
            ShapeGeometry::Rect { rotation, .. } | ShapeGeometry::L { rotation, .. } => rotation,
            ShapeGeometry::Circle { .. } | ShapeGeometry::Tri { .. } | ShapeGeometry::Poly { .. } => {
                0.0
            }
        }
    }

    pub fn rotation_pivot(&self) -> Vec2 {
        match *self {
            ShapeGeometry::Rect { x, y, w, h, .. } | ShapeGeometry::L { x, y, w, h, .. } => {
                Vec2::new(x + w * 0.5, y + h * 0.5)
            }
            ShapeGeometry::Circle { cx, cy, .. } => Vec2::new(cx, cy),
            ShapeGeometry::Tri { v } => Vec2::new(
                (v[0].x + v[1].x + v[2].x) / 3.0,
                (v[0].y + v[1].y + v[2].y) / 3.0,
            ),
            ShapeGeometry::Poly { ref pts } => bbox_of_points(pts).center(),
        }
    }

    /// Rotate this shape by `delta_rad` around `pivot`.
    pub fn rotate_around(&self, pivot: Vec2, delta_rad: f64) -> ShapeGeometry {
        match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                let c0 = Vec2::new(x + w * 0.5, y + h * 0.5);
                let c1 = rotate_pt(c0, pivot, delta_rad);
                ShapeGeometry::Rect {
                    x: c1.x - w * 0.5,
                    y: c1.y - h * 0.5,
                    w: *w,
                    h: *h,
                    rotation: normalize_angle_rad(rotation + delta_rad),
                }
            }
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                let c0 = Vec2::new(x + w * 0.5, y + h * 0.5);
                let c1 = rotate_pt(c0, pivot, delta_rad);
                ShapeGeometry::L {
                    x: c1.x - w * 0.5,
                    y: c1.y - h * 0.5,
                    w: *w,
                    h: *h,
                    leg_w: *leg_w,
                    leg_h: *leg_h,
                    rotation: normalize_angle_rad(rotation + delta_rad),
                }
            }
            ShapeGeometry::Circle { cx, cy, r } => {
                let c1 = rotate_pt(Vec2::new(*cx, *cy), pivot, delta_rad);
                ShapeGeometry::Circle {
                    cx: c1.x,
                    cy: c1.y,
                    r: *r,
                }
            }
            ShapeGeometry::Tri { v } => ShapeGeometry::Tri {
                v: [
                    rotate_pt(v[0], pivot, delta_rad),
                    rotate_pt(v[1], pivot, delta_rad),
                    rotate_pt(v[2], pivot, delta_rad),
                ],
            },
            ShapeGeometry::Poly { pts } => ShapeGeometry::Poly {
                pts: pts.iter().map(|&p| rotate_pt(p, pivot, delta_rad)).collect(),
            },
        }
    }

    /// World-space `(stem_base, handle_center)` for the rotation knob, or `None` for circles.
    pub fn rotation_handle_pos(&self, zoom_px_per_m: f64) -> Option<(Vec2, Vec2)> {
        let offset = 26.0 / zoom_px_per_m.max(1e-3);
        match *self {
            ShapeGeometry::Circle { .. } => None,
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            }
            | ShapeGeometry::L {
                x,
                y,
                w,
                h,
                rotation,
                ..
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                let stem_base = rotate_pt(Vec2::new(x + w * 0.5, y), pivot, rotation);
                let up = Vec2::new(rotation.sin(), -rotation.cos());
                let handle = Vec2::new(stem_base.x + up.x * offset, stem_base.y + up.y * offset);
                Some((stem_base, handle))
            }
            ShapeGeometry::Tri { .. } | ShapeGeometry::Poly { .. } => {
                let bb = self.bbox();
                let stem_base = Vec2::new(bb.x + bb.w * 0.5, bb.y);
                let handle = Vec2::new(stem_base.x, stem_base.y - offset);
                Some((stem_base, handle))
            }
        }
    }

    pub fn area(&self) -> f64 {
        match self {
            ShapeGeometry::Rect { w, h, .. } => (w * h).abs(),
            ShapeGeometry::Circle { r, .. } => PI * r * r,
            ShapeGeometry::Tri { v } => {
                let [a, b, c] = *v;
                ((b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y)).abs() * 0.5
            }
            ShapeGeometry::L {
                w, h, leg_w, leg_h, ..
            } => l_area(*w, *h, *leg_w, *leg_h).abs(),
            ShapeGeometry::Poly { pts } => polygon_area(pts),
        }
    }

    pub fn bbox(&self) -> BBox {
        match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } if rotation.abs() <= 1e-12 => BBox {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
            },
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                rotation,
                ..
            } if rotation.abs() <= 1e-12 => BBox {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
            },
            ShapeGeometry::Circle { cx, cy, r } => BBox {
                x: cx - r,
                y: cy - r,
                w: 2.0 * r,
                h: 2.0 * r,
            },
            _ => bbox_of_points(&self.outline_polygon().unwrap_or_default()),
        }
    }

    /// Interior label anchor. For L-shapes, sits inside the larger solid arm (rotated with the shape).
    /// For arbitrary polygons, uses centroid if interior or widest interior scanline midpoint.
    pub fn center(&self) -> Vec2 {
        match self {
            ShapeGeometry::Rect { x, y, w, h, .. } => Vec2::new(x + w * 0.5, y + h * 0.5),
            ShapeGeometry::Circle { cx, cy, .. } => Vec2::new(*cx, *cy),
            ShapeGeometry::Tri { v } => Vec2::new(
                (v[0].x + v[1].x + v[2].x) / 3.0,
                (v[0].y + v[1].y + v[2].y) / 3.0,
            ),
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                let left_arm_area = leg_w * h;
                let bottom_arm_area = w * leg_h;
                let local = if bottom_arm_area >= left_arm_area {
                    Vec2::new(x + w * 0.5, y + h - leg_h * 0.5)
                } else {
                    Vec2::new(x + leg_w * 0.5, y + h * 0.5)
                };
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                rotate_pt(local, pivot, *rotation)
            }
            ShapeGeometry::Poly { pts } => polygon_interior_anchor(pts),
        }
    }

    /// Snap vertex points for this shape.
    pub fn points(&self) -> Vec<Vec2> {
        match self {
            ShapeGeometry::Circle { cx, cy, r } => vec![
                Vec2::new(*cx, *cy),
                Vec2::new(cx + r, *cy),
                Vec2::new(cx - r, *cy),
                Vec2::new(*cx, cy + r),
                Vec2::new(*cx, cy - r),
            ],
            _ => self.outline_polygon().unwrap_or_default(),
        }
    }

    /// Snap edge midpoints for this shape.
    pub fn midpoints(&self) -> Vec<Vec2> {
        match self {
            ShapeGeometry::Circle { .. } => Vec::new(),
            _ => {
                let pts = self.outline_polygon().unwrap_or_default();
                (0..pts.len())
                    .map(|i| {
                        let p = pts[i];
                        let q = pts[(i + 1) % pts.len()];
                        Vec2::new((p.x + q.x) * 0.5, (p.y + q.y) * 0.5)
                    })
                    .collect()
            }
        }
    }

    pub fn outline_polygon(&self) -> Option<Vec<Vec2>> {
        match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                let corners = [
                    Vec2::new(*x, *y),
                    Vec2::new(x + w, *y),
                    Vec2::new(x + w, y + h),
                    Vec2::new(*x, y + h),
                ];
                Some(
                    corners
                        .into_iter()
                        .map(|p| rotate_pt(p, pivot, *rotation))
                        .collect(),
                )
            }
            ShapeGeometry::Circle { .. } => None,
            ShapeGeometry::Tri { v } => Some(v.to_vec()),
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                Some(
                    l_outline(*x, *y, *w, *h, *leg_w, *leg_h)
                        .into_iter()
                        .map(|p| rotate_pt(p, pivot, *rotation))
                        .collect(),
                )
            }
            ShapeGeometry::Poly { pts } => Some(pts.clone()),
        }
    }

    pub fn handles(&self, locked: bool, zoom_px_per_m: f64, poly_vertex_edit: bool) -> Vec<Handle> {
        let mut out = match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                let r = |px: f64, py: f64| rotate_pt(Vec2::new(px, py), pivot, *rotation);
                vec![
                    Handle { id: HandleId::E, pos: r(x + w, y + h * 0.5), dir: HandleDir::EW, rejected: false },
                    Handle { id: HandleId::W, pos: r(*x, y + h * 0.5), dir: HandleDir::EW, rejected: false },
                    Handle { id: HandleId::S, pos: r(x + w * 0.5, y + h), dir: HandleDir::NS, rejected: false },
                    Handle { id: HandleId::N, pos: r(x + w * 0.5, *y), dir: HandleDir::NS, rejected: false },
                    Handle { id: HandleId::SE, pos: r(x + w, y + h), dir: HandleDir::NWSE, rejected: false },
                    Handle { id: HandleId::SW, pos: r(*x, y + h), dir: HandleDir::NESW, rejected: false },
                    Handle { id: HandleId::NE, pos: r(x + w, *y), dir: HandleDir::NESW, rejected: false },
                    Handle { id: HandleId::NW, pos: r(*x, *y), dir: HandleDir::NWSE, rejected: false },
                ]
            }
            ShapeGeometry::Circle { cx, cy, r } => vec![Handle {
                id: HandleId::Radius,
                pos: Vec2::new(cx + r, *cy),
                dir: HandleDir::EW,
                rejected: locked,
            }],
            ShapeGeometry::Tri { v } => vec![
                Handle { id: HandleId::Vertex(0), pos: v[0], dir: HandleDir::Move, rejected: false },
                Handle { id: HandleId::Vertex(1), pos: v[1], dir: HandleDir::Move, rejected: false },
                Handle { id: HandleId::Vertex(2), pos: v[2], dir: HandleDir::Move, rejected: false },
            ],
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                let r = |px: f64, py: f64| rotate_pt(Vec2::new(px, py), pivot, *rotation);
                let mid_x = x + leg_w;
                let mid_y = y + h - leg_h;
                vec![
                    // 6 edge midpoints
                    Handle { id: HandleId::N, pos: r(x + leg_w * 0.5, *y), dir: HandleDir::NS, rejected: false },
                    Handle { id: HandleId::LInnerV, pos: r(mid_x, y + (h - leg_h) * 0.5), dir: HandleDir::EW, rejected: false },
                    Handle { id: HandleId::LInnerH, pos: r(mid_x + (w - leg_w) * 0.5, mid_y), dir: HandleDir::NS, rejected: false },
                    Handle { id: HandleId::E, pos: r(x + w, y + h - leg_h * 0.5), dir: HandleDir::EW, rejected: false },
                    Handle { id: HandleId::S, pos: r(x + w * 0.5, y + h), dir: HandleDir::NS, rejected: false },
                    Handle { id: HandleId::W, pos: r(*x, y + h * 0.5), dir: HandleDir::EW, rejected: false },
                    // 6 vertices
                    Handle { id: HandleId::NW, pos: r(*x, *y), dir: HandleDir::NWSE, rejected: false },
                    Handle { id: HandleId::LTopRight, pos: r(mid_x, *y), dir: HandleDir::NESW, rejected: false },
                    Handle { id: HandleId::InnerNotch, pos: r(mid_x, mid_y), dir: HandleDir::Move, rejected: false },
                    Handle { id: HandleId::NE, pos: r(x + w, mid_y), dir: HandleDir::NESW, rejected: false },
                    Handle { id: HandleId::SE, pos: r(x + w, y + h), dir: HandleDir::NWSE, rejected: false },
                    Handle { id: HandleId::SW, pos: r(*x, y + h), dir: HandleDir::NESW, rejected: false },
                ]
            }
            ShapeGeometry::Poly { pts } => {
                if poly_vertex_edit {
                    pts.iter()
                        .enumerate()
                        .map(|(i, &pos)| Handle {
                            id: HandleId::Vertex(i),
                            pos,
                            dir: HandleDir::Move,
                            rejected: false,
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            }
        };

        // Append rotation handle when not in polygon vertex-edit mode.
        if !poly_vertex_edit
            && let Some((_, rot_pos)) = self.rotation_handle_pos(zoom_px_per_m)
        {
            out.push(Handle {
                id: HandleId::Rotate,
                pos: rot_pos,
                dir: HandleDir::Rotate,
                rejected: false,
            });
        }
        out
    }

    pub fn hit_test(&self, pt: Vec2, edge_tol_world: f64) -> bool {
        match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                let lp = rotate_pt(pt, pivot, -*rotation);
                lp.x >= x - edge_tol_world
                    && lp.x <= x + w + edge_tol_world
                    && lp.y >= y - edge_tol_world
                    && lp.y <= y + h + edge_tol_world
            }
            ShapeGeometry::Circle { cx, cy, r } => pt.dist(Vec2::new(*cx, *cy)) <= r + edge_tol_world,
            ShapeGeometry::Tri { v } => {
                if point_in_triangle(pt, v[0], v[1], v[2]) {
                    return true;
                }
                dist_to_segment(pt, v[0], v[1]) <= edge_tol_world
                    || dist_to_segment(pt, v[1], v[2]) <= edge_tol_world
                    || dist_to_segment(pt, v[2], v[0]) <= edge_tol_world
            }
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                let lp = rotate_pt(pt, pivot, -*rotation);
                let xm = x + leg_w;
                let ym = y + h - leg_h;
                let in_left = lp.x >= x - edge_tol_world
                    && lp.x <= xm + edge_tol_world
                    && lp.y >= y - edge_tol_world
                    && lp.y <= y + h + edge_tol_world;
                let in_bottom = lp.x >= x - edge_tol_world
                    && lp.x <= x + w + edge_tol_world
                    && lp.y >= ym - edge_tol_world
                    && lp.y <= y + h + edge_tol_world;
                in_left || in_bottom
            }
            ShapeGeometry::Poly { pts } => {
                if point_in_polygon(pt, pts) {
                    return true;
                }
                for i in 0..pts.len() {
                    if dist_to_segment(pt, pts[i], pts[(i + 1) % pts.len()]) <= edge_tol_world {
                        return true;
                    }
                }
                false
            }
        }
    }

    /// Strictly clamp an arbitrary world point `pt` inside this room's filled interior so
    /// user-dragged room labels stay cleanly inside the room across all 5 room shapes.
    pub fn clamp_point_inside(&self, pt: Vec2) -> Vec2 {
        if !pt.is_finite() {
            return self.center();
        }
        match self {
            ShapeGeometry::Circle { cx, cy, r } => {
                let c = Vec2::new(*cx, *cy);
                let inset = (r * 0.08).min(0.06);
                let max_r = (r - inset).max(0.0);
                let dx = pt.x - cx;
                let dy = pt.y - cy;
                let d = dx.hypot(dy);
                if d <= max_r || d <= 1e-9 {
                    pt
                } else {
                    Vec2::new(c.x + dx * (max_r / d), c.y + dy * (max_r / d))
                }
            }
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                let pivot = Vec2::new(x + w * 0.5, y + h * 0.5);
                let lp = rotate_pt(pt, pivot, -*rotation);
                let ix = (w * 0.06).min(0.06);
                let iy = (h * 0.06).min(0.06);
                let cx = lp.x.clamp(x + ix, x + w - ix);
                let cy = lp.y.clamp(y + iy, y + h - iy);
                rotate_pt(Vec2::new(cx, cy), pivot, *rotation)
            }
            _ => {
                let Some(poly) = self.outline_polygon() else {
                    return self.center();
                };
                if poly.len() < 3 {
                    return self.center();
                }
                if point_in_polygon(pt, &poly) {
                    return pt;
                }
                // Outside polygon: project onto the closest perimeter edge, then pull a tiny step
                // strictly inside so the clamped anchor is guaranteed interior (never on/outside walls
                // or inside an L-shape notch / concave pocket!).
                let n = poly.len();
                let mut best_d = f64::INFINITY;
                let mut best_q = self.center();
                let mut best_edge = 0usize;
                for i in 0..n {
                    let (q, d) = closest_point_on_segment(pt, poly[i], poly[(i + 1) % n]);
                    if d < best_d {
                        best_d = d;
                        best_q = q;
                        best_edge = i;
                    }
                }
                let a = poly[best_edge];
                let b = poly[(best_edge + 1) % n];
                let ex = b.x - a.x;
                let ey = b.y - a.y;
                let elen = ex.hypot(ey);
                let step = 0.03;
                if elen > 1e-6 {
                    let n1 = Vec2::new(-ey / elen, ex / elen);
                    let n2 = Vec2::new(ey / elen, -ex / elen);
                    for norm in [n1, n2] {
                        let cand = Vec2::new(best_q.x + norm.x * step, best_q.y + norm.y * step);
                        if point_in_polygon(cand, &poly) {
                            return cand;
                        }
                    }
                }
                // Sharp acute / reflex corner fallback: binary search from `best_q` toward interior `center()`.
                let c = self.center();
                let dir = Vec2::new(c.x - best_q.x, c.y - best_q.y);
                let dlen = dir.x.hypot(dir.y);
                if dlen <= 1e-6 {
                    return c;
                }
                for frac in [0.02, 0.05, 0.12, 0.25, 0.5] {
                    let cand = Vec2::new(best_q.x + dir.x * frac, best_q.y + dir.y * frac);
                    if point_in_polygon(cand, &poly) {
                        return cand;
                    }
                }
                c
            }
        }
    }

    /// True strictly when `pt` lies inside the filled interior of this shape by more than `inset_m`.
    /// Returns `false` for points on shared snapped walls, corners, L-shape notches, or concave pockets.
    pub fn contains_point_strict(&self, pt: Vec2, inset_m: f64) -> bool {
        let inset = inset_m.max(1e-4);
        match self {
            ShapeGeometry::Circle { cx, cy, r } => {
                *r > inset && pt.dist(Vec2::new(*cx, *cy)) < *r - inset
            }
            _ => {
                if !self.hit_test(pt, 0.0) {
                    return false;
                }
                let Some(poly) = self.outline_polygon() else {
                    return false;
                };
                for i in 0..poly.len() {
                    if dist_to_segment(pt, poly[i], poly[(i + 1) % poly.len()]) <= inset {
                        return false;
                    }
                }
                true
            }
        }
    }

    /// True exact intersection between this room's filled geometry and an axis-aligned rectangle `r`.
    /// Crucially ignores the empty notch of an L-shape and empty corners of rotated shapes/triangles/polygons!
    pub fn intersects_rect_exact(&self, r: BBox) -> bool {
        if !self.bbox().intersects(r) {
            return false;
        }
        match self {
            ShapeGeometry::Circle { cx, cy, r: rad } => {
                let near_x = cx.clamp(r.x, r.max_x());
                let near_y = cy.clamp(r.y, r.max_y());
                Vec2::new(*cx, *cy).dist(Vec2::new(near_x, near_y)) <= *rad
            }
            ShapeGeometry::Rect { rotation, .. } if rotation.abs() <= 1e-12 => true,
            _ => {
                let Some(poly) = self.outline_polygon() else {
                    return false;
                };
                polygon_intersects_rect(&poly, r)
            }
        }
    }

    /// True iff this entire room's geometry lies completely inside axis-aligned rectangle `r`
    /// (AutoCAD-style Left-to-Right window selection).
    pub fn is_contained_in_rect(&self, r: BBox) -> bool {
        const EPS: f64 = 1e-6;
        match self {
            ShapeGeometry::Circle { cx, cy, r: rad } => {
                cx - rad >= r.x - EPS
                    && cx + rad <= r.max_x() + EPS
                    && cy - rad >= r.y - EPS
                    && cy + rad <= r.max_y() + EPS
            }
            _ => {
                let Some(poly) = self.outline_polygon() else {
                    return false;
                };
                !poly.is_empty()
                    && poly.iter().all(|p| {
                        p.x >= r.x - EPS
                            && p.x <= r.max_x() + EPS
                            && p.y >= r.y - EPS
                            && p.y <= r.max_y() + EPS
                    })
            }
        }
    }

    pub fn intersects_rect(&self, r: BBox) -> bool {
        self.intersects_rect_exact(r)
    }

    pub fn translate(&self, dx: f64, dy: f64) -> Self {
        match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => ShapeGeometry::Rect {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                rotation: *rotation,
            },
            ShapeGeometry::Circle { cx, cy, r } => ShapeGeometry::Circle {
                cx: cx + dx,
                cy: cy + dy,
                r: *r,
            },
            ShapeGeometry::Tri { v } => ShapeGeometry::Tri {
                v: [
                    Vec2::new(v[0].x + dx, v[0].y + dy),
                    Vec2::new(v[1].x + dx, v[1].y + dy),
                    Vec2::new(v[2].x + dx, v[2].y + dy),
                ],
            },
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => ShapeGeometry::L {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                leg_w: *leg_w,
                leg_h: *leg_h,
                rotation: *rotation,
            },
            ShapeGeometry::Poly { pts } => ShapeGeometry::Poly {
                pts: pts.iter().map(|p| Vec2::new(p.x + dx, p.y + dy)).collect(),
            },
        }
    }

    /// Shape-generic handle drag evaluated from drag-start snapshot `g0`.
    /// Always snaps the DRIVEN dimension first, then inverts the compensator (INV1 + INV2).
    pub fn drag_handle(
        g0: &ShapeGeometry,
        handle: HandleId,
        pointer: Vec2,
        p0: Vec2,
        locked: bool,
        target_area: f64,
        snap: &mut dyn SnapProvider,
    ) -> DragResult {
        match g0 {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                // Unified oriented resize (works seamlessly at 0° and any rotation angle)
                // with full edge-extension, midpoint, vertex, and grid snapping (INV1 + INV2).
                let (x, y, w, h, rot) = (*x, *y, *w, *h, *rotation);
                let pivot0 = Vec2::new(x + w * 0.5, y + h * 0.5);
                let (sin_r, cos_r) = rot.sin_cos();
                let u = Vec2::new(cos_r, sin_r); // local +X (East)
                let v = Vec2::new(-sin_r, cos_r); // local +Y (South)
                let to_world = |lx: f64, ly: f64| rotate_pt(Vec2::new(lx, ly), pivot0, rot);
                let dot = |a: Vec2, b: Vec2| a.x * b.x + a.y * b.y;
                let sub = |a: Vec2, b: Vec2| Vec2::new(a.x - b.x, a.y - b.y);
                let compensate = |driven: f64| -> (f64, Option<f64>) {
                    let c = target_area / driven;
                    if c < MIN_DIM {
                        (MIN_DIM, Some(driven * MIN_DIM))
                    } else {
                        (c, None)
                    }
                };

                match handle {
                    HandleId::E | HandleId::W => {
                        let (origin, dir) = if handle == HandleId::E {
                            (to_world(x, y + h * 0.5), u)
                        } else {
                            (to_world(x + w, y + h * 0.5), Vec2::new(-u.x, -u.y))
                        };
                        let raw_w = dot(sub(pointer, origin), dir);
                        let snapped_w = snap.snap_along_axis(
                            origin,
                            dir,
                            raw_w,
                            h * 0.5,
                            MIN_DIM,
                            f64::INFINITY,
                        );
                        let nw = snapped_w.max(MIN_DIM);
                        let (nh, drift) = if locked { compensate(nw) } else { (h, None) };
                        let pivot1 = Vec2::new(
                            origin.x + dir.x * (nw * 0.5),
                            origin.y + dir.y * (nw * 0.5),
                        );
                        DragResult {
                            geometry: ShapeGeometry::Rect {
                                x: pivot1.x - nw * 0.5,
                                y: pivot1.y - nh * 0.5,
                                w: nw,
                                h: nh,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::N | HandleId::S => {
                        let (origin, dir) = if handle == HandleId::S {
                            (to_world(x + w * 0.5, y), v)
                        } else {
                            (to_world(x + w * 0.5, y + h), Vec2::new(-v.x, -v.y))
                        };
                        let raw_h = dot(sub(pointer, origin), dir);
                        let snapped_h = snap.snap_along_axis(
                            origin,
                            dir,
                            raw_h,
                            w * 0.5,
                            MIN_DIM,
                            f64::INFINITY,
                        );
                        let nh = snapped_h.max(MIN_DIM);
                        let (nw, drift) = if locked { compensate(nh) } else { (w, None) };
                        let pivot1 = Vec2::new(
                            origin.x + dir.x * (nh * 0.5),
                            origin.y + dir.y * (nh * 0.5),
                        );
                        DragResult {
                            geometry: ShapeGeometry::Rect {
                                x: pivot1.x - nw * 0.5,
                                y: pivot1.y - nh * 0.5,
                                w: nw,
                                h: nh,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::NE | HandleId::NW | HandleId::SE | HandleId::SW => {
                        let (fixed_lx, fixed_ly, sx_sign, sy_sign) = match handle {
                            HandleId::SE => (x, y, 1.0, 1.0),
                            HandleId::SW => (x + w, y, -1.0, 1.0),
                            HandleId::NE => (x, y + h, 1.0, -1.0),
                            HandleId::NW => (x + w, y + h, -1.0, -1.0),
                            _ => unreachable!(),
                        };
                        let world_fixed = to_world(fixed_lx, fixed_ly);
                        let dir_x = Vec2::new(u.x * sx_sign, u.y * sx_sign);
                        let dir_y = Vec2::new(v.x * sy_sign, v.y * sy_sign);
                        let raw_dx = dot(sub(pointer, world_fixed), dir_x);
                        let raw_dy = dot(sub(pointer, world_fixed), dir_y);

                        let (nw, nh, drift) = if !locked {
                            let q = snap.snap_point(pointer);
                            (
                                dot(sub(q, world_fixed), dir_x).max(MIN_DIM),
                                dot(sub(q, world_fixed), dir_y).max(MIN_DIM),
                                None,
                            )
                        } else {
                            let dominant_x =
                                dot(sub(pointer, p0), u).abs() >= dot(sub(pointer, p0), v).abs();
                            if dominant_x {
                                let orig_x = Vec2::new(
                                    world_fixed.x + dir_y.x * (h * 0.5),
                                    world_fixed.y + dir_y.y * (h * 0.5),
                                );
                                let nw = snap
                                    .snap_along_axis(
                                        orig_x,
                                        dir_x,
                                        raw_dx,
                                        h * 0.5,
                                        MIN_DIM,
                                        f64::INFINITY,
                                    )
                                    .max(MIN_DIM);
                                let (nh, d) = compensate(nw);
                                (nw, nh, d)
                            } else {
                                let orig_y = Vec2::new(
                                    world_fixed.x + dir_x.x * (w * 0.5),
                                    world_fixed.y + dir_x.y * (w * 0.5),
                                );
                                let nh = snap
                                    .snap_along_axis(
                                        orig_y,
                                        dir_y,
                                        raw_dy,
                                        w * 0.5,
                                        MIN_DIM,
                                        f64::INFINITY,
                                    )
                                    .max(MIN_DIM);
                                let (nw, d) = compensate(nh);
                                (nw, nh, d)
                            }
                        };

                        let pivot1 = Vec2::new(
                            world_fixed.x + dir_x.x * (nw * 0.5) + dir_y.x * (nh * 0.5),
                            world_fixed.y + dir_x.y * (nw * 0.5) + dir_y.y * (nh * 0.5),
                        );
                        DragResult {
                            geometry: ShapeGeometry::Rect {
                                x: pivot1.x - nw * 0.5,
                                y: pivot1.y - nh * 0.5,
                                w: nw,
                                h: nh,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    _ => DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: false,
                    },
                }
            }
            ShapeGeometry::Circle { cx, cy, .. } => {
                if locked {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: true,
                    };
                }
                let raw_r = pointer.dist(Vec2::new(*cx, *cy));
                let r = snap.snap_radius(raw_r, Vec2::new(*cx, *cy)).max(MIN_DIM);
                DragResult {
                    geometry: ShapeGeometry::Circle {
                        cx: *cx,
                        cy: *cy,
                        r,
                    },
                    drift: None,
                    rejected: false,
                }
            }
            ShapeGeometry::Tri { v } => {
                let v = *v;
                let HandleId::Vertex(i) = handle else {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: false,
                    };
                };
                if i >= 3 {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: false,
                    };
                }
                let j = (i + 1) % 3;
                let k = (i + 2) % 3;
                let a = v[j];
                let b = v[k];
                let vi = v[i];
                let ex = b.x - a.x;
                let ey = b.y - a.y;

                if !locked {
                    let q = snap.snap_point(pointer);
                    let mut nv = v;
                    nv[i] = q;
                    let candidate = ShapeGeometry::Tri { v: nv };
                    if candidate.area() < 0.05 {
                        return DragResult {
                            geometry: g0.clone(),
                            drift: None,
                            rejected: false,
                        };
                    }
                    return DragResult {
                        geometry: candidate,
                        drift: None,
                        rejected: false,
                    };
                }

                let len2 = ex * ex + ey * ey;
                if len2 <= 1e-12 {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: false,
                    };
                }
                let t = ((pointer.x - vi.x) * ex + (pointer.y - vi.y) * ey) / len2;
                let proj = Vec2::new(vi.x + t * ex, vi.y + t * ey);
                let snapped = snap.snap_on_line(proj, vi, ex, ey);
                let mut nv = v;
                nv[i] = snapped;
                DragResult {
                    geometry: ShapeGeometry::Tri { v: nv },
                    drift: None,
                    rejected: false,
                }
            }
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                // Unified 6-wall local parameterization `(west, mid_x, east, north, mid_y, south)`
                // for all 12 handles (6 vertices + 6 edge midpoints) at 0° and any rotation angle.
                // Every non-adjacent wall stays strictly fixed in world space so glued inner or
                // outer walls never shift unexpectedly!
                let (x, y, w, h, leg_w, leg_h, rot) = (*x, *y, *w, *h, *leg_w, *leg_h, *rotation);
                let pivot0 = Vec2::new(x + w * 0.5, y + h * 0.5);
                let (sin_r, cos_r) = rot.sin_cos();
                let u = Vec2::new(cos_r, sin_r);
                let v = Vec2::new(-sin_r, cos_r);
                let world_tl = rotate_pt(Vec2::new(x, y), pivot0, rot);
                let dot = |a: Vec2, b: Vec2| a.x * b.x + a.y * b.y;
                let sub = |a: Vec2, b: Vec2| Vec2::new(a.x - b.x, a.y - b.y);

                let west0 = 0.0;
                let mid_x0 = leg_w;
                let east0 = w;
                let north0 = 0.0;
                let mid_y0 = h - leg_h;
                let south0 = h;

                let area_of = |we: f64, mx: f64, ea: f64, no: f64, my: f64, so: f64| {
                    (ea - we) * (so - no) - (ea - mx) * (my - no)
                };
                let build_l = |we: f64, mx: f64, ea: f64, no: f64, my: f64, so: f64| {
                    let nw = ea - we;
                    let nh = so - no;
                    let n_leg_w = mx - we;
                    let n_leg_h = so - my;
                    let cx_l = (we + ea) * 0.5;
                    let cy_l = (no + so) * 0.5;
                    let pivot1 = Vec2::new(
                        world_tl.x + u.x * cx_l + v.x * cy_l,
                        world_tl.y + u.y * cx_l + v.y * cy_l,
                    );
                    ShapeGeometry::L {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        leg_w: n_leg_w,
                        leg_h: n_leg_h,
                        rotation: rot,
                    }
                };
                let snap_x = |snap: &mut dyn SnapProvider, y_mid: f64, hs: f64, lo: f64, hi: f64| {
                    let origin = Vec2::new(world_tl.x + v.x * y_mid, world_tl.y + v.y * y_mid);
                    let raw = dot(sub(pointer, origin), u);
                    snap.snap_along_axis(origin, u, raw, hs, lo, hi)
                        .clamp(lo, hi)
                };
                let snap_y = |snap: &mut dyn SnapProvider, x_mid: f64, hs: f64, lo: f64, hi: f64| {
                    let origin = Vec2::new(world_tl.x + u.x * x_mid, world_tl.y + u.y * x_mid);
                    let raw = dot(sub(pointer, origin), v);
                    snap.snap_along_axis(origin, v, raw, hs, lo, hi)
                        .clamp(lo, hi)
                };

                let solve_east = |we: f64, mx: f64, no: f64, my: f64, so: f64| -> (f64, Option<f64>) {
                    let raw = we + (target_area - (mx - we) * (my - no)) / (so - my);
                    let lo = mx + MIN_DIM;
                    if raw < lo {
                        (lo, Some(area_of(we, mx, lo, no, my, so)))
                    } else {
                        (raw, None)
                    }
                };
                let solve_west = |mx: f64, ea: f64, no: f64, my: f64, so: f64| -> (f64, Option<f64>) {
                    let raw = mx - (target_area - (ea - mx) * (so - my)) / (so - no);
                    let hi = mx - MIN_DIM;
                    if raw > hi {
                        (hi, Some(area_of(hi, mx, ea, no, my, so)))
                    } else {
                        (raw, None)
                    }
                };
                let solve_north = |we: f64, mx: f64, ea: f64, my: f64, so: f64| -> (f64, Option<f64>) {
                    let raw = my - (target_area - (ea - we) * (so - my)) / (mx - we);
                    let hi = my - MIN_DIM;
                    if raw > hi {
                        (hi, Some(area_of(we, mx, ea, hi, my, so)))
                    } else {
                        (raw, None)
                    }
                };
                let solve_south = |we: f64, mx: f64, ea: f64, no: f64, my: f64| -> (f64, Option<f64>) {
                    let raw = my + (target_area - (mx - we) * (my - no)) / (ea - we);
                    let lo = my + MIN_DIM;
                    if raw < lo {
                        (lo, Some(area_of(we, mx, ea, no, my, lo)))
                    } else {
                        (raw, None)
                    }
                };
                let solve_mid_x = |we: f64, ea: f64, no: f64, my: f64, so: f64| -> (f64, Option<f64>) {
                    let raw = (target_area - ea * (so - my) + we * (so - no)) / (my - no);
                    let lo = we + MIN_DIM;
                    let hi = ea - MIN_DIM;
                    if raw < lo {
                        (lo, Some(area_of(we, lo, ea, no, my, so)))
                    } else if raw > hi {
                        (hi, Some(area_of(we, hi, ea, no, my, so)))
                    } else {
                        (raw, None)
                    }
                };
                let solve_mid_y = |we: f64, mx: f64, ea: f64, no: f64, so: f64| -> (f64, Option<f64>) {
                    let raw = no + ((ea - we) * (so - no) - target_area) / (ea - mx);
                    let lo = no + MIN_DIM;
                    let hi = so - MIN_DIM;
                    if raw < lo {
                        (lo, Some(area_of(we, mx, ea, no, lo, so)))
                    } else if raw > hi {
                        (hi, Some(area_of(we, mx, ea, no, hi, so)))
                    } else {
                        (raw, None)
                    }
                };

                let mut we = west0;
                let mut mx = mid_x0;
                let mut ea = east0;
                let mut no = north0;
                let mut my = mid_y0;
                let mut so = south0;
                let mut drift = None;
                let dominant_x =
                    dot(sub(pointer, p0), u).abs() >= dot(sub(pointer, p0), v).abs();

                match handle {
                    // --- 6 Edge Midpoints ---
                    HandleId::N => {
                        no = snap_y(snap, (we + mx) * 0.5, (mx - we) * 0.5, f64::NEG_INFINITY, my - MIN_DIM);
                        if locked {
                            (ea, drift) = solve_east(we, mx, no, my, so);
                        }
                    }
                    HandleId::LInnerV => {
                        mx = snap_x(snap, (no + my) * 0.5, (my - no) * 0.5, we + MIN_DIM, ea - MIN_DIM);
                        if locked {
                            (my, drift) = solve_mid_y(we, mx, ea, no, so);
                        }
                    }
                    HandleId::LInnerH => {
                        my = snap_y(snap, (mx + ea) * 0.5, (ea - mx) * 0.5, no + MIN_DIM, so - MIN_DIM);
                        if locked {
                            (mx, drift) = solve_mid_x(we, ea, no, my, so);
                        }
                    }
                    HandleId::E => {
                        ea = snap_x(snap, (my + so) * 0.5, (so - my) * 0.5, mx + MIN_DIM, f64::INFINITY);
                        if locked {
                            (so, drift) = solve_south(we, mx, ea, no, my);
                        }
                    }
                    HandleId::S => {
                        so = snap_y(snap, (we + ea) * 0.5, (ea - we) * 0.5, my + MIN_DIM, f64::INFINITY);
                        if locked {
                            (ea, drift) = solve_east(we, mx, no, my, so);
                        }
                    }
                    HandleId::W => {
                        we = snap_x(snap, (no + so) * 0.5, (so - no) * 0.5, f64::NEG_INFINITY, mx - MIN_DIM);
                        if locked {
                            (so, drift) = solve_south(we, mx, ea, no, my);
                        }
                    }
                    // --- 6 Vertices (Corners) ---
                    HandleId::NW => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            we = dot(sub(q, world_tl), u).min(mx - MIN_DIM);
                            no = dot(sub(q, world_tl), v).min(my - MIN_DIM);
                        } else if dominant_x {
                            we = snap_x(snap, (no + so) * 0.5, (so - no) * 0.5, f64::NEG_INFINITY, mx - MIN_DIM);
                            (no, drift) = solve_north(we, mx, ea, my, so);
                        } else {
                            no = snap_y(snap, (we + mx) * 0.5, (mx - we) * 0.5, f64::NEG_INFINITY, my - MIN_DIM);
                            (we, drift) = solve_west(mx, ea, no, my, so);
                        }
                    }
                    HandleId::LTopRight => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            mx = dot(sub(q, world_tl), u).clamp(we + MIN_DIM, ea - MIN_DIM);
                            no = dot(sub(q, world_tl), v).min(my - MIN_DIM);
                        } else if dominant_x {
                            mx = snap_x(snap, (no + my) * 0.5, (my - no) * 0.5, we + MIN_DIM, ea - MIN_DIM);
                            (no, drift) = solve_north(we, mx, ea, my, so);
                        } else {
                            no = snap_y(snap, (we + mx) * 0.5, (mx - we) * 0.5, f64::NEG_INFINITY, my - MIN_DIM);
                            (mx, drift) = solve_mid_x(we, ea, no, my, so);
                        }
                    }
                    HandleId::InnerNotch => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            mx = dot(sub(q, world_tl), u).clamp(we + MIN_DIM, ea - MIN_DIM);
                            my = dot(sub(q, world_tl), v).clamp(no + MIN_DIM, so - MIN_DIM);
                        } else if dominant_x {
                            mx = snap_x(snap, (no + my) * 0.5, (my - no) * 0.5, we + MIN_DIM, ea - MIN_DIM);
                            (my, drift) = solve_mid_y(we, mx, ea, no, so);
                        } else {
                            my = snap_y(snap, (mx + ea) * 0.5, (ea - mx) * 0.5, no + MIN_DIM, so - MIN_DIM);
                            (mx, drift) = solve_mid_x(we, ea, no, my, so);
                        }
                    }
                    HandleId::NE => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            ea = dot(sub(q, world_tl), u).max(mx + MIN_DIM);
                            my = dot(sub(q, world_tl), v).clamp(no + MIN_DIM, so - MIN_DIM);
                        } else if dominant_x {
                            ea = snap_x(snap, (my + so) * 0.5, (so - my) * 0.5, mx + MIN_DIM, f64::INFINITY);
                            (my, drift) = solve_mid_y(we, mx, ea, no, so);
                        } else {
                            my = snap_y(snap, (mx + ea) * 0.5, (ea - mx) * 0.5, no + MIN_DIM, so - MIN_DIM);
                            (ea, drift) = solve_east(we, mx, no, my, so);
                        }
                    }
                    HandleId::SE => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            ea = dot(sub(q, world_tl), u).max(mx + MIN_DIM);
                            so = dot(sub(q, world_tl), v).max(my + MIN_DIM);
                        } else if dominant_x {
                            ea = snap_x(snap, (my + so) * 0.5, (so - my) * 0.5, mx + MIN_DIM, f64::INFINITY);
                            (so, drift) = solve_south(we, mx, ea, no, my);
                        } else {
                            so = snap_y(snap, (we + ea) * 0.5, (ea - we) * 0.5, my + MIN_DIM, f64::INFINITY);
                            (ea, drift) = solve_east(we, mx, no, my, so);
                        }
                    }
                    HandleId::SW => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            we = dot(sub(q, world_tl), u).min(mx - MIN_DIM);
                            so = dot(sub(q, world_tl), v).max(my + MIN_DIM);
                        } else if dominant_x {
                            we = snap_x(snap, (no + so) * 0.5, (so - no) * 0.5, f64::NEG_INFINITY, mx - MIN_DIM);
                            (so, drift) = solve_south(we, mx, ea, no, my);
                        } else {
                            so = snap_y(snap, (we + ea) * 0.5, (ea - we) * 0.5, my + MIN_DIM, f64::INFINITY);
                            (we, drift) = solve_west(mx, ea, no, my, so);
                        }
                    }
                    _ => {
                        return DragResult {
                            geometry: g0.clone(),
                            drift: None,
                            rejected: false,
                        };
                    }
                }

                DragResult {
                    geometry: build_l(we, mx, ea, no, my, so),
                    drift,
                    rejected: false,
                }
            }
            ShapeGeometry::Poly { pts } => {
                let HandleId::Vertex(i) = handle else {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: false,
                    };
                };
                if i >= pts.len() {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: false,
                    };
                }
                let q = snap.snap_point(pointer);
                let mut next_pts = pts.clone();
                next_pts[i] = q;
                if !polygon_is_simple(&next_pts) || polygon_area(&next_pts) < MIN_POLY_AREA {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: true,
                    };
                }
                DragResult {
                    geometry: ShapeGeometry::Poly { pts: next_pts },
                    drift: None,
                    rejected: false,
                }
            }
        }
    }

    /// Resize shape to match a new numeric `target_area` (m²).
    /// Returns `(new_geometry, is_exact)`.
    pub fn scale_to_area(&self, target_area: f64) -> (ShapeGeometry, bool) {
        if !target_area.is_finite() || target_area <= 0.0 {
            return (self.clone(), false);
        }
        match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h: _,
                rotation,
            } => {
                let mut nh = target_area / w;
                let mut exact = true;
                if nh < MIN_DIM {
                    nh = MIN_DIM;
                    exact = false;
                }
                let ng = ShapeGeometry::Rect {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: nh,
                    rotation: *rotation,
                };
                (ng, exact && (w * nh - target_area).abs() <= AREA_EPS)
            }
            ShapeGeometry::Circle { cx, cy, .. } => {
                let raw_r = (target_area / PI).sqrt();
                let exact = raw_r >= MIN_DIM;
                let r = raw_r.max(MIN_DIM);
                let ng = ShapeGeometry::Circle {
                    cx: *cx,
                    cy: *cy,
                    r,
                };
                let ok = exact && (ng.area() - target_area).abs() <= AREA_EPS;
                (ng, ok)
            }
            ShapeGeometry::Tri { v } => {
                let v = *v;
                let a = v[0];
                let b = v[1];
                let c = v[2];
                let ex = b.x - a.x;
                let ey = b.y - a.y;
                let base = (ex * ex + ey * ey).sqrt();
                if base <= 1e-9 {
                    return (self.clone(), false);
                }
                let cross = ex * (c.y - a.y) - ey * (c.x - a.x);
                let sign = if cross >= 0.0 { 1.0 } else { -1.0 };
                let nx = -ey / base * sign;
                let ny = ex / base * sign;
                let proj_t = ((c.x - a.x) * ex + (c.y - a.y) * ey) / (base * base);
                let foot = Vec2::new(a.x + proj_t * ex, a.y + proj_t * ey);
                let raw_h = (2.0 * target_area) / base;
                let exact = raw_h >= MIN_DIM * 0.5;
                let h = raw_h.max(MIN_DIM * 0.5);
                let mut nv = v;
                nv[2] = Vec2::new(foot.x + nx * h, foot.y + ny * h);
                let ng = ShapeGeometry::Tri { v: nv };
                let ok = exact && (ng.area() - target_area).abs() <= AREA_EPS;
                (ng, ok)
            }
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                let a = l_area(*w, *h, *leg_w, *leg_h);
                if a <= 1e-12 {
                    return (self.clone(), false);
                }
                let mut k = (target_area / a).sqrt();
                let min_span = leg_w.min(w - leg_w).min(*leg_h).min(h - leg_h);
                let k_min = MIN_DIM / min_span.max(1e-9);
                let mut exact = true;
                if k < k_min {
                    k = k_min;
                    exact = false;
                }
                let ng = ShapeGeometry::L {
                    x: *x,
                    y: *y,
                    w: w * k,
                    h: h * k,
                    leg_w: leg_w * k,
                    leg_h: leg_h * k,
                    rotation: *rotation,
                };
                if !ng.is_valid() {
                    return (self.clone(), false);
                }
                let achieved = ng.area();
                (ng, exact && (achieved - target_area).abs() <= AREA_EPS)
            }
            ShapeGeometry::Poly { .. } => (self.clone(), false),
        }
    }

    /// Construct a draw draft from pointer drag start -> current.
    /// Circle draws center-out (start = center, distance = radius); Rect, Tri, and L drag bbox.
    pub fn draft_from_drag(kind: ShapeKind, start: Vec2, end: Vec2) -> Self {
        match kind {
            ShapeKind::Rect => {
                let bb = BBox::from_points(start, end);
                ShapeGeometry::Rect {
                    x: bb.x,
                    y: bb.y,
                    w: bb.w,
                    h: bb.h,
                    rotation: 0.0,
                }
            }
            ShapeKind::Circle => ShapeGeometry::Circle {
                cx: start.x,
                cy: start.y,
                r: start.dist(end),
            },
            ShapeKind::Tri => ShapeGeometry::Tri {
                // Intuitive directional right-triangle placement:
                // Hypotenuse connects `start` -> `end`, 90° corner sits at `(start.x, end.y)`
                // so dragging down-right draws an upright `◣` (flat bottom base, vertical left wall),
                // down-left draws `◢`, up-right draws `◤`, and up-left draws `◥`.
                v: [
                    Vec2::new(start.x, end.y),
                    Vec2::new(end.x, end.y),
                    Vec2::new(start.x, start.y),
                ],
            },
            ShapeKind::L => {
                let bb = BBox::from_points(start, end);
                ShapeGeometry::L {
                    x: bb.x,
                    y: bb.y,
                    w: bb.w,
                    h: bb.h,
                    leg_w: bb.w * 0.5,
                    leg_h: bb.h * 0.5,
                    rotation: 0.0,
                }
            }
            ShapeKind::Poly => ShapeGeometry::Poly {
                pts: vec![start, end],
            },
        }
    }

    pub fn is_valid(&self) -> bool {
        match self {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                x.is_finite()
                    && y.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && rotation.is_finite()
                    && *w >= MIN_DIM - 1e-9
                    && *h >= MIN_DIM - 1e-9
            }
            ShapeGeometry::Circle { cx, cy, r } => {
                cx.is_finite() && cy.is_finite() && r.is_finite() && *r >= MIN_DIM - 1e-9
            }
            ShapeGeometry::Tri { v } => v.iter().all(|p| p.is_finite()) && self.area() >= 0.05,
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                x.is_finite()
                    && y.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && leg_w.is_finite()
                    && leg_h.is_finite()
                    && rotation.is_finite()
                    && *leg_w >= MIN_DIM - 1e-9
                    && *leg_h >= MIN_DIM - 1e-9
                    && (w - leg_w) >= MIN_DIM - 1e-9
                    && (h - leg_h) >= MIN_DIM - 1e-9
            }
            ShapeGeometry::Poly { pts } => {
                polygon_is_simple(pts) && polygon_area(pts) >= MIN_POLY_AREA
            }
        }
    }

    pub fn is_valid_draft(&self) -> bool {
        match self {
            ShapeGeometry::Tri { .. } => {
                let bb = self.bbox();
                self.is_valid() && bb.w >= MIN_DIM && bb.h >= MIN_DIM
            }
            _ => self.is_valid(),
        }
    }

    /// Derived live dimension readout formatted in the active display unit.
    pub fn dims_readout(&self, unit: UnitSystem) -> String {
        match self {
            ShapeGeometry::Rect { w, h, .. } => {
                format!("{} × {}", format_length(*w, unit), format_length(*h, unit))
            }
            ShapeGeometry::Circle { r, .. } => {
                format!("Ø {}", format_length(2.0 * r, unit))
            }
            ShapeGeometry::Tri { .. } => {
                let bb = self.bbox();
                format!("{} × {}", format_length(bb.w, unit), format_length(bb.h, unit))
            }
            ShapeGeometry::L { w, h, .. } => {
                format!("{} × {}", format_length(*w, unit), format_length(*h, unit))
            }
            ShapeGeometry::Poly { .. } => String::new(),
        }
    }

    /// Compact dimension readout with no space between number and unit (for canvas & exports).
    pub fn dims_readout_compact(&self, unit: UnitSystem) -> String {
        match self {
            ShapeGeometry::Rect { w, h, .. } => {
                format!(
                    "{} × {}",
                    format_length_compact(*w, unit),
                    format_length_compact(*h, unit)
                )
            }
            ShapeGeometry::Circle { r, .. } => {
                format!("Ø {}", format_length_compact(2.0 * r, unit))
            }
            ShapeGeometry::Tri { .. } => {
                let bb = self.bbox();
                format!(
                    "{} × {}",
                    format_length_compact(bb.w, unit),
                    format_length_compact(bb.h, unit)
                )
            }
            ShapeGeometry::L { w, h, .. } => {
                format!(
                    "{} × {}",
                    format_length_compact(*w, unit),
                    format_length_compact(*h, unit)
                )
            }
            ShapeGeometry::Poly { .. } => String::new(),
        }
    }
}

/// Canonical renderer-agnostic drawing primitives for architectural annotation symbols.
#[derive(Debug, Clone)]
pub enum SymbolPrimitive {
    /// Closed polygon; filled if `always_filled` or the symbol's `filled` flag is true.
    Polygon {
        pts: Vec<Vec2>,
        always_filled: bool,
    },
    /// Open stroke polyline.
    Polyline { pts: Vec<Vec2> },
}

/// Build canonical world-space primitives for any `SymbolKind` scaled by `(w, h)` and rotated
/// around `(cx, cy)` by `rotation` radians.
pub fn symbol_primitives(
    symbol: SymbolKind,
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
    rotation: f64,
) -> Vec<SymbolPrimitive> {
    let pivot = Vec2::new(cx, cy);
    let xform = |nx: f64, ny: f64| -> Vec2 {
        let p = Vec2::new(cx + nx * w, cy + ny * h);
        rotate_pt(p, pivot, rotation)
    };

    match symbol {
        SymbolKind::BreakArrow => {
            // Faithful architectural break-line / zig-zag pulse arrow matching the user's sketch:
            // right tail -> sharp ECG/break zigzag -> left shaft -> barbed arrowhead pointing left.
            let shaft = vec![
                xform(0.50, 0.00),
                xform(0.22, 0.00),
                xform(0.16, 0.26),
                xform(0.07, -0.34),
                xform(-0.04, 0.46),
                xform(-0.15, -0.46),
                xform(-0.23, 0.22),
                xform(-0.28, 0.00),
                xform(-0.44, 0.00),
            ];
            let head = vec![
                xform(-0.50, 0.00),
                xform(-0.34, -0.17),
                xform(-0.39, 0.00),
                xform(-0.34, 0.17),
            ];
            vec![
                SymbolPrimitive::Polyline { pts: shaft },
                SymbolPrimitive::Polygon {
                    pts: head,
                    always_filled: true,
                },
            ]
        }
        SymbolKind::Triangle => vec![SymbolPrimitive::Polygon {
            pts: vec![xform(0.0, -0.48), xform(0.48, 0.44), xform(-0.48, 0.44)],
            always_filled: false,
        }],
        SymbolKind::Circle => {
            let steps = 48;
            let pts = (0..steps)
                .map(|i| {
                    let a = TAU * (i as f64) / (steps as f64);
                    xform(0.48 * a.cos(), 0.48 * a.sin())
                })
                .collect();
            vec![SymbolPrimitive::Polygon {
                pts,
                always_filled: false,
            }]
        }
        SymbolKind::Square => vec![SymbolPrimitive::Polygon {
            pts: vec![
                xform(-0.46, -0.46),
                xform(0.46, -0.46),
                xform(0.46, 0.46),
                xform(-0.46, 0.46),
            ],
            always_filled: false,
        }],
        SymbolKind::Diamond => vec![SymbolPrimitive::Polygon {
            pts: vec![
                xform(0.0, -0.48),
                xform(0.48, 0.0),
                xform(0.0, 0.48),
                xform(-0.48, 0.0),
            ],
            always_filled: false,
        }],
        SymbolKind::Star => {
            let mut pts = Vec::with_capacity(10);
            for i in 0..10 {
                let a = -PI * 0.5 + TAU * (i as f64) / 10.0;
                let r = if i % 2 == 0 { 0.48 } else { 0.20 };
                pts.push(xform(r * a.cos(), r * a.sin()));
            }
            vec![SymbolPrimitive::Polygon {
                pts,
                always_filled: false,
            }]
        }
        SymbolKind::Cross => vec![
            SymbolPrimitive::Polyline {
                pts: vec![xform(-0.42, -0.42), xform(0.42, 0.42)],
            },
            SymbolPrimitive::Polyline {
                pts: vec![xform(0.42, -0.42), xform(-0.42, 0.42)],
            },
        ],
        SymbolKind::NorthArrow => {
            let steps = 36;
            let mut ring = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let a = TAU * (i as f64) / (steps as f64);
                ring.push(xform(0.30 * a.cos(), 0.14 + 0.30 * a.sin()));
            }
            let full_arrow = vec![
                xform(0.0, -0.48),
                xform(0.18, 0.24),
                xform(0.0, 0.10),
                xform(-0.18, 0.24),
            ];
            let filled_half = vec![
                xform(0.0, -0.48),
                xform(0.18, 0.24),
                xform(0.0, 0.10),
            ];
            vec![
                SymbolPrimitive::Polyline { pts: ring },
                SymbolPrimitive::Polygon {
                    pts: full_arrow,
                    always_filled: false,
                },
                SymbolPrimitive::Polygon {
                    pts: filled_half,
                    always_filled: true,
                },
            ]
        }
    }
}

// =============================================================================
// Wall-Glue Geometry Helpers (Revit-style locked shared reference planes)
// =============================================================================

impl ShapeGeometry {
    /// Return endpoints `(a, b)` of straight edge `edge_index` on any non-circle shape.
    pub fn wall_edge(&self, edge_index: usize) -> Option<(Vec2, Vec2)> {
        let poly = self.outline_polygon()?;
        let n = poly.len();
        if n < 2 || edge_index >= n {
            return None;
        }
        Some((poly[edge_index], poly[(edge_index + 1) % n]))
    }

    /// Human-readable edge name for Inspector / Glue tooltips.
    pub fn wall_edge_name(&self, edge_index: usize) -> &'static str {
        match self {
            ShapeGeometry::Rect { .. } => match edge_index {
                0 => "North wall",
                1 => "East wall",
                2 => "South wall",
                3 => "West wall",
                _ => "Wall",
            },
            ShapeGeometry::L { .. } => match edge_index {
                0 => "North wall",
                1 => "Inner vertical wall",
                2 => "Inner horizontal wall",
                3 => "East wall",
                4 => "South wall",
                5 => "West wall",
                _ => "Wall",
            },
            ShapeGeometry::Tri { .. } => match edge_index {
                0 => "Edge 1",
                1 => "Edge 2",
                2 => "Edge 3",
                _ => "Edge",
            },
            ShapeGeometry::Poly { .. } => "Edge",
            ShapeGeometry::Circle { .. } => "Perimeter",
        }
    }

    /// Edge indices directly moved when dragging `handle` on this shape.
    pub fn handle_edges(&self, handle: HandleId) -> Vec<usize> {
        match self {
            ShapeGeometry::Rect { .. } => match handle {
                HandleId::N => vec![0],
                HandleId::E => vec![1],
                HandleId::S => vec![2],
                HandleId::W => vec![3],
                HandleId::NE => vec![0, 1],
                HandleId::SE => vec![1, 2],
                HandleId::SW => vec![2, 3],
                HandleId::NW => vec![3, 0],
                _ => Vec::new(),
            },
            ShapeGeometry::L { .. } => match handle {
                HandleId::N => vec![0],
                HandleId::LInnerV => vec![1],
                HandleId::LInnerH => vec![2],
                HandleId::E => vec![3],
                HandleId::S => vec![4],
                HandleId::W => vec![5],
                HandleId::NW => vec![5, 0],
                HandleId::LTopRight => vec![0, 1],
                HandleId::InnerNotch => vec![1, 2],
                HandleId::NE => vec![2, 3],
                HandleId::SE => vec![3, 4],
                HandleId::SW => vec![4, 5],
                _ => Vec::new(),
            },
            ShapeGeometry::Tri { .. } => match handle {
                HandleId::Vertex(i) if i < 3 => vec![i, (i + 2) % 3],
                _ => Vec::new(),
            },
            ShapeGeometry::Poly { pts } => match handle {
                HandleId::Vertex(i) if i < pts.len() && pts.len() >= 3 => {
                    vec![i, (i + pts.len() - 1) % pts.len()]
                }
                _ => Vec::new(),
            },
            ShapeGeometry::Circle { .. } => Vec::new(),
        }
    }

    /// For a 2-edge corner handle on `Rect` or `L`, return its two constituent single-edge handles
    /// so that when one incident wall is blocked (e.g. by a glued locked room), the corner can
    /// still glide smoothly along the other free wall!
    pub fn split_corner_handle(&self, handle: HandleId) -> Option<(HandleId, HandleId)> {
        match self {
            ShapeGeometry::Rect { .. } => match handle {
                HandleId::NE => Some((HandleId::N, HandleId::E)),
                HandleId::SE => Some((HandleId::S, HandleId::E)),
                HandleId::SW => Some((HandleId::S, HandleId::W)),
                HandleId::NW => Some((HandleId::N, HandleId::W)),
                _ => None,
            },
            ShapeGeometry::L { .. } => match handle {
                HandleId::NW => Some((HandleId::W, HandleId::N)),
                HandleId::LTopRight => Some((HandleId::N, HandleId::LInnerV)),
                HandleId::InnerNotch => Some((HandleId::LInnerV, HandleId::LInnerH)),
                HandleId::NE => Some((HandleId::LInnerH, HandleId::E)),
                HandleId::SE => Some((HandleId::E, HandleId::S)),
                HandleId::SW => Some((HandleId::S, HandleId::W)),
                _ => None,
            },
            _ => None,
        }
    }

    /// True if two straight edges on this shape are parallel (within ~1°).
    pub fn edges_are_parallel(&self, e1: usize, e2: usize) -> bool {
        let (Some((a1, b1)), Some((a2, b2))) = (self.wall_edge(e1), self.wall_edge(e2)) else {
            return false;
        };
        let d1x = b1.x - a1.x;
        let d1y = b1.y - a1.y;
        let l1 = d1x.hypot(d1y);
        let d2x = b2.x - a2.x;
        let d2y = b2.y - a2.y;
        let l2 = d2x.hypot(d2y);
        if l1 <= 1e-6 || l2 <= 1e-6 {
            return false;
        }
        let cross = ((d1x * d2y - d1y * d2x) / (l1 * l2)).abs();
        cross <= 0.02
    }
}

/// True iff point `p` lies inside (or on the boundary of) axis-aligned rectangle `r`.
pub fn point_in_rect(p: Vec2, r: BBox) -> bool {
    const EPS: f64 = 1e-9;
    p.x >= r.x - EPS && p.x <= r.max_x() + EPS && p.y >= r.y - EPS && p.y <= r.max_y() + EPS
}

/// True iff the closed straight line segment `[a, b]` intersects the closed axis-aligned rectangle `r`
/// (exact Liang-Barsky parametric clipping).
pub fn segment_intersects_rect(a: Vec2, b: Vec2, r: BBox) -> bool {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let checks = [
        (-dx, a.x - r.x),
        (dx, r.max_x() - a.x),
        (-dy, a.y - r.y),
        (dy, r.max_y() - a.y),
    ];
    for (p, q) in checks {
        if p.abs() <= 1e-12 {
            if q < -1e-9 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return false;
                }
                if t > t0 {
                    t0 = t;
                }
            } else {
                if t < t0 {
                    return false;
                }
                if t < t1 {
                    t1 = t;
                }
            }
        }
    }
    t0 <= t1 + 1e-12
}

/// Measure how closely two straight wall segments `(a1, a2)` and `(b1, b2)` remain parallel and
/// collinear on a single shared reference plane.
/// Returns `Some((parallel_cross, max_perp_dist))`, or `None` if either segment is degenerate.
pub fn walls_collinearity_error(a1: Vec2, a2: Vec2, b1: Vec2, b2: Vec2) -> Option<(f64, f64)> {
    let ax = a2.x - a1.x;
    let ay = a2.y - a1.y;
    let alen = ax.hypot(ay);
    let bx = b2.x - b1.x;
    let by = b2.y - b1.y;
    let blen = bx.hypot(by);
    if alen <= 1e-6 || blen <= 1e-6 {
        return None;
    }
    let ux = ax / alen;
    let uy = ay / alen;
    let vx = bx / blen;
    let vy = by / blen;
    let cross = (ux * vy - uy * vx).abs();

    let nax = -uy;
    let nay = ux;
    let da1 = ((b1.x - a1.x) * nax + (b1.y - a1.y) * nay).abs();
    let da2 = ((b2.x - a1.x) * nax + (b2.y - a1.y) * nay).abs();

    let nbx = -vy;
    let nby = vx;
    let db1 = ((a1.x - b1.x) * nbx + (a1.y - b1.y) * nby).abs();
    let db2 = ((a2.x - b1.x) * nbx + (a2.y - b1.y) * nby).abs();

    Some((cross, da1.max(da2).max(db1).max(db2)))
}

/// Check whether two straight wall segments `(a1, a2)` and `(b1, b2)` are parallel (~2° tol),
/// collinear (within `dist_tol`), and share a non-trivial overlap (or touch within `dist_tol`).
/// Returns the overlapping shared seam `(seam_start, seam_end)`.
pub fn shared_collinear_overlap(
    a1: Vec2,
    a2: Vec2,
    b1: Vec2,
    b2: Vec2,
    dist_tol: f64,
) -> Option<(Vec2, Vec2)> {
    let ax = a2.x - a1.x;
    let ay = a2.y - a1.y;
    let alen = ax.hypot(ay);
    let bx = b2.x - b1.x;
    let by = b2.y - b1.y;
    let blen = bx.hypot(by);
    if alen <= 1e-6 || blen <= 1e-6 {
        return None;
    }
    let ux = ax / alen;
    let uy = ay / alen;
    let vx = bx / blen;
    let vy = by / blen;

    // Parallel check (~2 degrees)
    let cross = (ux * vy - uy * vx).abs();
    if cross > 0.035 {
        return None;
    }

    // Collinear perpendicular distance check
    let nx = -uy;
    let ny = ux;
    let d1 = ((b1.x - a1.x) * nx + (b1.y - a1.y) * ny).abs();
    let d2 = ((b2.x - a1.x) * nx + (b2.y - a1.y) * ny).abs();
    if d1 > dist_tol || d2 > dist_tol {
        return None;
    }

    // Overlap along `u`
    let sb1 = (b1.x - a1.x) * ux + (b1.y - a1.y) * uy;
    let sb2 = (b2.x - a1.x) * ux + (b2.y - a1.y) * uy;
    let s_lo = sb1.min(sb2).max(0.0);
    let s_hi = sb1.max(sb2).min(alen);
    if s_hi - s_lo < 0.05 {
        return None;
    }
    Some((
        Vec2::new(a1.x + ux * s_lo, a1.y + uy * s_lo),
        Vec2::new(a1.x + ux * s_hi, a1.y + uy * s_hi),
    ))
}

/// Move `edge_index` of `g0` onto the parallel line passing through `target_plane_pt`, keeping
/// opposite walls fixed in world space.
///
/// Enforces `area_lock`:
/// - When `locked == true` and `frozen_ortho_walls == true` (this room also has a glued wall on
///   its compensating axis) OR compensating hits `MIN_DIM`/arm limits, returns an `Err(warning)`
///   so the coupled glued wall stops and surfaces a mouse-following warning!
pub fn move_wall_to_plane(
    g0: &ShapeGeometry,
    edge_index: usize,
    target_plane_pt: Vec2,
    locked: bool,
    target_area: f64,
    frozen_ortho_walls: bool,
    room_label: &str,
) -> Result<ShapeGeometry, String> {
    let lock_err = || format!("Locked area on '{room_label}' prevents moving glued wall");
    let min_err = || format!("Glued room '{room_label}' reached minimum size");

    let dot = |a: Vec2, b: Vec2| a.x * b.x + a.y * b.y;
    let sub = |a: Vec2, b: Vec2| Vec2::new(a.x - b.x, a.y - b.y);

    match g0 {
        ShapeGeometry::Rect {
            x,
            y,
            w,
            h,
            rotation,
        } => {
            let (x, y, w, h, rot) = (*x, *y, *w, *h, *rotation);
            let pivot0 = Vec2::new(x + w * 0.5, y + h * 0.5);
            let (sin_r, cos_r) = rot.sin_cos();
            let u = Vec2::new(cos_r, sin_r);
            let v = Vec2::new(-sin_r, cos_r);
            let to_world = |lx: f64, ly: f64| rotate_pt(Vec2::new(lx, ly), pivot0, rot);

            match edge_index {
                // North (0): South fixed
                0 => {
                    let anchor = to_world(x + w * 0.5, y + h);
                    let nh = dot(sub(anchor, target_plane_pt), v);
                    if nh < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nh = nh.max(MIN_DIM);
                    let nw = if locked {
                        if frozen_ortho_walls && (nh - h).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nh;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        c
                    } else {
                        w
                    };
                    let pivot1 = Vec2::new(anchor.x - v.x * (nh * 0.5), anchor.y - v.y * (nh * 0.5));
                    Ok(ShapeGeometry::Rect {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        rotation: rot,
                    })
                }
                // East (1): West fixed
                1 => {
                    let anchor = to_world(x, y + h * 0.5);
                    let nw = dot(sub(target_plane_pt, anchor), u);
                    if nw < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nw = nw.max(MIN_DIM);
                    let nh = if locked {
                        if frozen_ortho_walls && (nw - w).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nw;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        c
                    } else {
                        h
                    };
                    let pivot1 = Vec2::new(anchor.x + u.x * (nw * 0.5), anchor.y + u.y * (nw * 0.5));
                    Ok(ShapeGeometry::Rect {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        rotation: rot,
                    })
                }
                // South (2): North fixed
                2 => {
                    let anchor = to_world(x + w * 0.5, y);
                    let nh = dot(sub(target_plane_pt, anchor), v);
                    if nh < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nh = nh.max(MIN_DIM);
                    let nw = if locked {
                        if frozen_ortho_walls && (nh - h).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nh;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        c
                    } else {
                        w
                    };
                    let pivot1 = Vec2::new(anchor.x + v.x * (nh * 0.5), anchor.y + v.y * (nh * 0.5));
                    Ok(ShapeGeometry::Rect {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        rotation: rot,
                    })
                }
                // West (3): East fixed
                3 => {
                    let anchor = to_world(x + w, y + h * 0.5);
                    let nw = dot(sub(anchor, target_plane_pt), u);
                    if nw < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nw = nw.max(MIN_DIM);
                    let nh = if locked {
                        if frozen_ortho_walls && (nw - w).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nw;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        c
                    } else {
                        h
                    };
                    let pivot1 = Vec2::new(anchor.x - u.x * (nw * 0.5), anchor.y - u.y * (nw * 0.5));
                    Ok(ShapeGeometry::Rect {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        rotation: rot,
                    })
                }
                _ => Err("Invalid rectangle wall index".into()),
            }
        }
        ShapeGeometry::L {
            x,
            y,
            w,
            h,
            leg_w,
            leg_h,
            rotation,
        } => {
            let (x, y, w, h, leg_w, leg_h, rot) = (*x, *y, *w, *h, *leg_w, *leg_h, *rotation);
            let pivot0 = Vec2::new(x + w * 0.5, y + h * 0.5);
            let (sin_r, cos_r) = rot.sin_cos();
            let u = Vec2::new(cos_r, sin_r);
            let v = Vec2::new(-sin_r, cos_r);
            let world_tl = rotate_pt(Vec2::new(x, y), pivot0, rot);

            let mut we = 0.0;
            let mut mx = leg_w;
            let mut ea = w;
            let mut no = 0.0;
            let mut my = h - leg_h;
            let mut so = h;

            let build_l = |we: f64, mx: f64, ea: f64, no: f64, my: f64, so: f64| {
                let nw = ea - we;
                let nh = so - no;
                let n_leg_w = mx - we;
                let n_leg_h = so - my;
                let cx_l = (we + ea) * 0.5;
                let cy_l = (no + so) * 0.5;
                let pivot1 = Vec2::new(
                    world_tl.x + u.x * cx_l + v.x * cy_l,
                    world_tl.y + u.y * cx_l + v.y * cy_l,
                );
                ShapeGeometry::L {
                    x: pivot1.x - nw * 0.5,
                    y: pivot1.y - nh * 0.5,
                    w: nw,
                    h: nh,
                    leg_w: n_leg_w,
                    leg_h: n_leg_h,
                    rotation: rot,
                }
            };

            match edge_index {
                // North wall (0): moves `no`, keeps South & InnerH fixed!
                0 => {
                    let target_no = dot(sub(target_plane_pt, world_tl), v);
                    if target_no > my - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let next_no = target_no.min(my - MIN_DIM);
                    if locked {
                        if frozen_ortho_walls && (next_no - no).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let next_ea =
                            we + (target_area - (mx - we) * (my - next_no)) / (so - my);
                        if next_ea < mx + MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        ea = next_ea.max(mx + MIN_DIM);
                    }
                    no = next_no;
                    Ok(build_l(we, mx, ea, no, my, so))
                }
                // Inner vertical notch wall (1): moves `mx`, keeps all 5 other walls fixed!
                1 => {
                    let target_mx = dot(sub(target_plane_pt, world_tl), u);
                    if target_mx < we + MIN_DIM - 1e-6 || target_mx > ea - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let next_mx = target_mx.clamp(we + MIN_DIM, ea - MIN_DIM);
                    if locked {
                        if frozen_ortho_walls && (next_mx - mx).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let next_my =
                            no + ((ea - we) * (so - no) - target_area) / (ea - next_mx);
                        if next_my < no + MIN_DIM - 1e-6 || next_my > so - MIN_DIM + 1e-6 {
                            return Err(lock_err());
                        }
                        my = next_my.clamp(no + MIN_DIM, so - MIN_DIM);
                    }
                    mx = next_mx;
                    Ok(build_l(we, mx, ea, no, my, so))
                }
                // Inner horizontal notch wall (2): moves `my`, keeps all 5 other walls fixed!
                2 => {
                    let target_my = dot(sub(target_plane_pt, world_tl), v);
                    if target_my < no + MIN_DIM - 1e-6 || target_my > so - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let next_my = target_my.clamp(no + MIN_DIM, so - MIN_DIM);
                    if locked {
                        if frozen_ortho_walls && (next_my - my).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let next_mx = (target_area - ea * (so - next_my) + we * (so - no))
                            / (next_my - no);
                        if next_mx < we + MIN_DIM - 1e-6 || next_mx > ea - MIN_DIM + 1e-6 {
                            return Err(lock_err());
                        }
                        mx = next_mx.clamp(we + MIN_DIM, ea - MIN_DIM);
                    }
                    my = next_my;
                    Ok(build_l(we, mx, ea, no, my, so))
                }
                // East wall (3): moves `ea`, keeps West, InnerV, North, InnerH, South fixed!
                3 => {
                    let target_ea = dot(sub(target_plane_pt, world_tl), u);
                    if target_ea < mx + MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let next_ea = target_ea.max(mx + MIN_DIM);
                    if locked {
                        if frozen_ortho_walls && (next_ea - ea).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let next_so =
                            my + (target_area - (mx - we) * (my - no)) / (next_ea - we);
                        if next_so < my + MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        so = next_so.max(my + MIN_DIM);
                    }
                    ea = next_ea;
                    Ok(build_l(we, mx, ea, no, my, so))
                }
                // South wall (4): moves `so`, keeps North & InnerH strictly fixed!
                4 => {
                    let target_so = dot(sub(target_plane_pt, world_tl), v);
                    if target_so < my + MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let next_so = target_so.max(my + MIN_DIM);
                    if locked {
                        if frozen_ortho_walls && (next_so - so).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let next_ea =
                            we + (target_area - (mx - we) * (my - no)) / (next_so - my);
                        if next_ea < mx + MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        ea = next_ea.max(mx + MIN_DIM);
                    }
                    so = next_so;
                    Ok(build_l(we, mx, ea, no, my, so))
                }
                // West wall (5): moves `we`, keeps East & InnerV strictly fixed!
                5 => {
                    let target_we = dot(sub(target_plane_pt, world_tl), u);
                    if target_we > mx - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let next_we = target_we.min(mx - MIN_DIM);
                    if locked {
                        if frozen_ortho_walls && (next_we - we).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let next_so =
                            my + (target_area - (mx - next_we) * (my - no)) / (ea - next_we);
                        if next_so < my + MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        so = next_so.max(my + MIN_DIM);
                    }
                    we = next_we;
                    Ok(build_l(we, mx, ea, no, my, so))
                }
                _ => Err("Invalid L-room wall index".into()),
            }
        }
        ShapeGeometry::Tri { v } => {
            if edge_index >= 3 {
                return Err("Invalid triangle edge index".into());
            }
            let i = edge_index;
            let j = (i + 1) % 3;
            let k = (i + 2) % 3;
            let a = v[i];
            let b = v[j];
            let c = v[k];
            let elen = a.dist(b);
            if elen <= 1e-6 {
                return Err(min_err());
            }
            let e_dir = Vec2::new((b.x - a.x) / elen, (b.y - a.y) / elen);
            let mut n = Vec2::new(-e_dir.y, e_dir.x);
            if dot(sub(a, c), n) < 0.0 {
                n = Vec2::new(-n.x, -n.y);
            }
            let h0 = dot(sub(a, c), n);
            let h1 = dot(sub(target_plane_pt, c), n);
            if h1 < MIN_DIM - 1e-6 {
                return Err(if locked { lock_err() } else { min_err() });
            }
            let delta = h1 - h0;
            let mut a1 = Vec2::new(a.x + n.x * delta, a.y + n.y * delta);
            let mut b1 = Vec2::new(b.x + n.x * delta, b.y + n.y * delta);
            if locked {
                if frozen_ortho_walls && delta.abs() > 1e-5 {
                    return Err(lock_err());
                }
                let len1 = 2.0 * target_area / h1;
                if len1 < MIN_DIM - 1e-6 {
                    return Err(lock_err());
                }
                let mid = Vec2::new((a1.x + b1.x) * 0.5, (a1.y + b1.y) * 0.5);
                a1 = Vec2::new(mid.x - e_dir.x * (len1 * 0.5), mid.y - e_dir.y * (len1 * 0.5));
                b1 = Vec2::new(mid.x + e_dir.x * (len1 * 0.5), mid.y + e_dir.y * (len1 * 0.5));
            }
            let mut nv = *v;
            nv[i] = a1;
            nv[j] = b1;
            let cand = ShapeGeometry::Tri { v: nv };
            if !cand.is_valid() {
                return Err(if locked { lock_err() } else { min_err() });
            }
            Ok(cand)
        }
        ShapeGeometry::Poly { pts } => {
            let n = pts.len();
            if n < 3 || edge_index >= n {
                return Err("Invalid polygon edge index".into());
            }
            let i = edge_index;
            let j = (i + 1) % n;
            let prev = (i + n - 1) % n;
            let next = (j + 1) % n;
            let a = pts[i];
            let b = pts[j];
            let elen = a.dist(b);
            if elen <= 1e-6 {
                return Err(min_err());
            }
            let e_dir = Vec2::new((b.x - a.x) / elen, (b.y - a.y) / elen);
            let normal = Vec2::new(-e_dir.y, e_dir.x);
            let delta = dot(sub(target_plane_pt, a), normal);
            let line_p = Vec2::new(a.x + normal.x * delta, a.y + normal.y * delta);

            // Slide endpoints along adjacent edges when cleanly non-parallel so adjoining walls stay straight!
            let slide_endpoint = |other: Vec2, cur: Vec2| -> Vec2 {
                let adj = sub(cur, other);
                let alen = adj.x.hypot(adj.y);
                if alen <= 1e-6 {
                    return Vec2::new(cur.x + normal.x * delta, cur.y + normal.y * delta);
                }
                let adir = Vec2::new(adj.x / alen, adj.y / alen);
                let cross = adir.x * e_dir.y - adir.y * e_dir.x;
                if cross.abs() > 0.15 {
                    let dx = line_p.x - other.x;
                    let dy = line_p.y - other.y;
                    let t = (dx * e_dir.y - dy * e_dir.x) / cross;
                    Vec2::new(other.x + adir.x * t, other.y + adir.y * t)
                } else {
                    Vec2::new(cur.x + normal.x * delta, cur.y + normal.y * delta)
                }
            };

            let mut next_pts = pts.clone();
            next_pts[i] = slide_endpoint(pts[prev], a);
            next_pts[j] = slide_endpoint(pts[next], b);
            if !polygon_is_simple(&next_pts)
                || polygon_area(&next_pts) < MIN_POLY_AREA
                || next_pts[i].dist(next_pts[j]) < 0.05
                || next_pts[i].dist(next_pts[prev]) < 0.05
                || next_pts[j].dist(next_pts[next]) < 0.05
            {
                return Err(format!("Glued room '{room_label}' cannot resize further"));
            }
            Ok(ShapeGeometry::Poly { pts: next_pts })
        }
        ShapeGeometry::Circle { .. } => Err("Circles cannot be glued".into()),
    }
}
