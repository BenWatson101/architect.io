//! Pure shape geometry engine implementing INV1 (area-lock fidelity),
//! INV6 (shape-generic resize pipeline), room rotation with 45° snapping,
//! free-draw simple-polygon validation, and exact per-shape collision/hit testing.

use crate::model::{
    BBox, LeaderTextAttachment, ShapeGeometry, ShapeKind, SymbolKind, Vec2, VertexLock,
};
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
/// Kill switch for numeric target-area edits on glued L-shape / Rectangle rooms:
/// - Pass 1 ALWAYS adjusts free (unglued) walls first so glued walls stay stationary orthogonally.
/// - When `true`, if free walls alone cannot satisfy the target area (e.g. all walls glued or
///   free walls hit `MIN_DIM`), Pass 2 tries moving a single glued wall (and its coupled glued
///   partners) orthogonally as a last resort.
/// - Set to `false` to strictly forbid orthogonal glued-wall movement during target-area edits.
pub const ALLOW_GLUED_WALL_ORTHO_FALLBACK_ON_AREA_TARGET: bool = true;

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
    /// Draggable midpoint of edge `edge_i` (connecting vertex `edge_i` and `(edge_i + 1) % n`)
    /// on a `Poly` or `Tri` room. Normal drag preserves edge length; Shift drag conforms endpoints
    /// to their vertex lock constraints.
    PolyMid(usize),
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
    /// True when the handle cannot move (e.g. locked circle radius, self-intersecting polygon, or over-constrained locks).
    pub rejected: bool,
    /// Optional human-readable reason why the drag was rejected (shown as mouse-following warning).
    pub reject_reason: Option<String>,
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

    let ab_eps = EPS * a.dist(b).max(1.0);
    let cd_eps = EPS * c.dist(d).max(1.0);

    if (o1 > ab_eps && o2 < -ab_eps || o1 < -ab_eps && o2 > ab_eps)
        && (o3 > cd_eps && o4 < -cd_eps || o3 < -cd_eps && o4 > cd_eps)
    {
        return true;
    }
    if o1.abs() <= ab_eps && on_segment_bbox(c, a, b, EPS) {
        return true;
    }
    if o2.abs() <= ab_eps && on_segment_bbox(d, a, b, EPS) {
        return true;
    }
    if o3.abs() <= cd_eps && on_segment_bbox(a, c, d, EPS) {
        return true;
    }
    if o4.abs() <= cd_eps && on_segment_bbox(b, c, d, EPS) {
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

/// Estimate visual width (in px or pt) of a single line of proportional sans-serif text
/// (calibrated to Segoe UI / Arial / Helvetica so `leader_gap = 0` essentially touches the glyphs).
pub fn estimate_proportional_text_width(line: &str, font_size: f64, bold: bool) -> f64 {
    let scale = if bold { 1.05 } else { 1.0 };
    let mut em = 0.0;
    for ch in line.chars() {
        let w = match ch {
            'i' | 'l' | 'I' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | ' ' | 'j' => 0.25,
            'f' | 'r' | 't' | '(' | ')' | '[' | ']' | '-' | '/' | '\\' | '"' => 0.34,
            'm' | 'w' | 'M' | 'W' | 'Ø' | '@' | '%' => 0.78,
            'A'..='Z' => 0.61,
            '0'..='9' => 0.52,
            _ => 0.48,
        };
        em += w;
    }
    em * font_size * scale
}

/// Metrics for a centered single- or multi-line text block.
#[derive(Debug, Clone, Copy)]
pub struct MultilineTextMetrics {
    /// Half-width of the widest line in the block (used for selection box & hit testing).
    pub block_half_w: f64,
    /// Half-width at the attached line (`Top` -> first line, `Bottom` -> last line, `Middle` -> widest line)
    /// so `leader_gap = 0` touches the visible glyphs right at the attachment row.
    pub attach_half_w: f64,
    /// Tight half-height of the rendered glyph block.
    pub half_h: f64,
    /// Line-to-line vertical pitch.
    pub line_h: f64,
    /// Vertical offset from block center to the first line's center (`-span/2 + line_h/2`).
    pub first_line_dy: f64,
    /// Vertical offset from block center to the leader attachment line.
    pub attach_dy: f64,
}

/// Compute proportional metrics for a centered (single- or multi-line) text block,
/// honoring leader attachment (`Top` / `Middle` / `Bottom`).
pub fn multiline_text_metrics(
    content: &str,
    font_size: f64,
    bold: bool,
    attach: LeaderTextAttachment,
) -> MultilineTextMetrics {
    let lines = text_lines(content);
    let line_count = lines.len().max(1);
    let widths: Vec<f64> = lines
        .iter()
        .map(|l| estimate_proportional_text_width(l, font_size, bold))
        .collect();
    let max_w = widths
        .iter()
        .copied()
        .fold(font_size * 0.45, f64::max);
    let line_h = font_size * 1.26;
    let block_half_w = max_w * 0.5;
    let attach_w = match attach {
        LeaderTextAttachment::Top => widths.first().copied().unwrap_or(max_w).max(font_size * 0.45),
        LeaderTextAttachment::Middle => max_w,
        LeaderTextAttachment::Bottom => widths.last().copied().unwrap_or(max_w).max(font_size * 0.45),
    };
    let attach_half_w = attach_w * 0.5;
    let half_h = (line_count.saturating_sub(1) as f64 * line_h) * 0.5 + font_size * 0.45;
    let span_half = (line_count as f64 * line_h) * 0.5;
    let first_line_dy = -span_half + line_h * 0.5;
    let attach_dy = match attach {
        LeaderTextAttachment::Top => first_line_dy,
        LeaderTextAttachment::Middle => 0.0,
        LeaderTextAttachment::Bottom => span_half - line_h * 0.5,
    };
    MultilineTextMetrics {
        block_half_w,
        attach_half_w,
        half_h,
        line_h,
        first_line_dy,
        attach_dy,
    }
}

/// Compute a crisp architectural leader polyline `(start, optional_elbow, tip)` in 2D screen or sheet units,
/// honoring multiline text height, custom leader spacing `gap`, and vertical attachment `attach_dy`.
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

/// Fast `O(n)` local simplicity check when moving ONLY vertex `idx` to `new_pt` inside an
/// already-simple polygon `pts` (matches `polygon_is_simple`'s `1e-3` min edge length,
/// 180° fold-back guard, and non-adjacent intersection rules without re-testing untouched pairs).
fn vertex_move_is_locally_simple(pts: &[Vec2], idx: usize, new_pt: Vec2) -> bool {
    let n = pts.len();
    if n < 3 || idx >= n || !new_pt.is_finite() {
        return false;
    }
    let prev_i = (idx + n - 1) % n;
    let next_i = (idx + 1) % n;
    let prev2_i = (idx + n - 2) % n;
    let next2_i = (idx + 2) % n;
    let prev = pts[prev_i];
    let next = pts[next_i];

    if prev.dist(new_pt) < 1e-3 || new_pt.dist(next) < 1e-3 {
        return false;
    }
    if adjacent_segments_overlap(pts[prev2_i], prev, new_pt)
        || adjacent_segments_overlap(prev, new_pt, next)
        || adjacent_segments_overlap(new_pt, next, pts[next2_i])
    {
        return false;
    }

    // Check only the two incident edges `(prev_i -> idx)` and `(idx -> next_i)` against all
    // non-adjacent edges in the ring.
    let e_in = prev_i;
    let e_out = idx;
    for j in 0..n {
        let j_next = (j + 1) % n;
        let c = pts[j];
        let d = pts[j_next];
        // Against incoming edge `(prev -> new_pt)` (edge index `e_in`): skip `e_in` and its two neighbors
        if j != e_in && j != e_out && j != prev2_i && segments_intersect(prev, new_pt, c, d) {
            return false;
        }
        // Against outgoing edge `(new_pt -> next)` (edge index `e_out`): skip `e_out` and its two neighbors
        if j != e_out && j != e_in && j != next_i && segments_intersect(new_pt, next, c, d) {
            return false;
        }
    }
    true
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
        true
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
            ShapeGeometry::Tri { v } => {
                let mut h = Vec::with_capacity(6);
                for (i, &pos) in v.iter().enumerate() {
                    h.push(Handle {
                        id: HandleId::Vertex(i),
                        pos,
                        dir: HandleDir::Move,
                        rejected: false,
                    });
                }
                for i in 0..3 {
                    let a = v[i];
                    let b = v[(i + 1) % 3];
                    h.push(Handle {
                        id: HandleId::PolyMid(i),
                        pos: Vec2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5),
                        dir: HandleDir::Move,
                        rejected: false,
                    });
                }
                h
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
                if poly_vertex_edit && pts.len() >= 3 {
                    let n = pts.len();
                    let mut h = Vec::with_capacity(n * 2);
                    for (i, &pos) in pts.iter().enumerate() {
                        h.push(Handle {
                            id: HandleId::Vertex(i),
                            pos,
                            dir: HandleDir::Move,
                            rejected: false,
                        });
                    }
                    for i in 0..n {
                        let a = pts[i];
                        let b = pts[(i + 1) % n];
                        h.push(Handle {
                            id: HandleId::PolyMid(i),
                            pos: Vec2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5),
                            dir: HandleDir::Move,
                            rejected: false,
                        });
                    }
                    h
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
    /// (Left-to-Right window selection).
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
        Self::drag_handle_with_constraints(
            g0,
            handle,
            pointer,
            p0,
            locked,
            target_area,
            snap,
            &[],
            0,
            false,
        )
    }

    /// Full constraint-aware handle drag:
    /// - `vertex_locks`: per-vertex solver locks for `Tri` and `Poly` (projected-gradient solver).
    /// - `frozen_edges`: bitmask of glued walls on `Rect` (`0..4`) or `L` (`0..6`) that must stay
    ///   stationary so the area-lock compensator selects an unfrozen wall automatically.
    /// - `respect_vertex_lock`: when `true` (e.g. `Shift` held mid-drag), constrains a dragged
    ///   `Tri` or `Poly` vertex onto its own `VertexLock` (axis line through its original pre-drag
    ///   position, or pinned at its original position for `Fixed`).
    #[allow(clippy::too_many_arguments)]
    pub fn drag_handle_with_constraints(
        g0: &ShapeGeometry,
        handle: HandleId,
        pointer: Vec2,
        p0: Vec2,
        locked: bool,
        target_area: f64,
        snap: &mut dyn SnapProvider,
        vertex_locks: &[VertexLock],
        frozen_edges: u8,
        respect_vertex_lock: bool,
    ) -> DragResult {
        Self::drag_handle_with_constraints_and_prev(
            g0,
            handle,
            pointer,
            p0,
            locked,
            target_area,
            snap,
            vertex_locks,
            frozen_edges,
            respect_vertex_lock,
            None,
        )
    }

    /// Full constraint-aware handle drag with optional `prev_geom` (previous accepted frame in an
    /// active drag gesture) so multi-vertex polygon area-lock fallbacks stay continuous across
    /// branch transitions without adding undo history or losing pre-drag cancellation state.
    #[allow(clippy::too_many_arguments)]
    pub fn drag_handle_with_constraints_and_prev(
        g0: &ShapeGeometry,
        handle: HandleId,
        pointer: Vec2,
        p0: Vec2,
        locked: bool,
        target_area: f64,
        snap: &mut dyn SnapProvider,
        vertex_locks: &[VertexLock],
        frozen_edges: u8,
        respect_vertex_lock: bool,
        prev_geom: Option<&ShapeGeometry>,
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
                        // Respect glued North (0) or South (2) walls when compensating height!
                        let n_frozen = (frozen_edges & (1 << 0)) != 0;
                        let s_frozen = (frozen_edges & (1 << 2)) != 0;
                        let ortho_shift = if locked && n_frozen && !s_frozen {
                            (nh - h) * 0.5
                        } else if locked && s_frozen && !n_frozen {
                            -(nh - h) * 0.5
                        } else {
                            0.0
                        };
                        let pivot1 = Vec2::new(
                            origin.x + dir.x * (nw * 0.5) + v.x * ortho_shift,
                            origin.y + dir.y * (nw * 0.5) + v.y * ortho_shift,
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
                            reject_reason: None,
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
                        // Respect glued West (3) or East (1) walls when compensating width!
                        let e_frozen = (frozen_edges & (1 << 1)) != 0;
                        let w_frozen = (frozen_edges & (1 << 3)) != 0;
                        let ortho_shift = if locked && w_frozen && !e_frozen {
                            (nw - w) * 0.5
                        } else if locked && e_frozen && !w_frozen {
                            -(nw - w) * 0.5
                        } else {
                            0.0
                        };
                        let pivot1 = Vec2::new(
                            origin.x + dir.x * (nh * 0.5) + u.x * ortho_shift,
                            origin.y + dir.y * (nh * 0.5) + u.y * ortho_shift,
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
                            reject_reason: None,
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
                            reject_reason: None,
                        }
                    }
                    _ => DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: false,
                        reject_reason: None,
                    },
                }
            }
            ShapeGeometry::Circle { cx, cy, .. } => {
                if locked {
                    return DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: true,
                        reject_reason: Some("Unlock area before resizing circle radius".into()),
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
                    reject_reason: None,
                }
            }
            ShapeGeometry::Tri { v } => {
                let v = *v;
                let prev_pts = match prev_geom {
                    Some(ShapeGeometry::Tri { v: pv }) => Some(&pv[..]),
                    _ => None,
                };
                let solved = match handle {
                    HandleId::Vertex(i) if i < 3 => drag_polygon_vertex_constrained(
                        &v,
                        prev_pts,
                        i,
                        pointer,
                        locked,
                        target_area,
                        0.05,
                        snap,
                        vertex_locks,
                        respect_vertex_lock,
                        "Triangle vertices cannot be collinear",
                    ),
                    HandleId::PolyMid(edge_i) if edge_i < 3 => drag_polygon_midpoint_constrained(
                        &v,
                        prev_pts,
                        edge_i,
                        pointer,
                        locked,
                        target_area,
                        0.05,
                        snap,
                        vertex_locks,
                        respect_vertex_lock,
                        "Triangle vertices cannot be collinear",
                    ),
                    _ => {
                        return DragResult {
                            geometry: g0.clone(),
                            drift: None,
                            rejected: false,
                            reject_reason: None,
                        };
                    }
                };
                match solved {
                    Ok(pts) => DragResult {
                        geometry: ShapeGeometry::Tri {
                            v: [pts[0], pts[1], pts[2]],
                        },
                        drift: None,
                        rejected: false,
                        reject_reason: None,
                    },
                    Err(reason) => DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: true,
                        reject_reason: Some(reason),
                    },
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
                // Every non-adjacent wall stays strictly fixed in world space, and locked-area
                // compensation automatically picks an unfrozen (unglued) wall!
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

                let mut we = west0;
                let mut mx = mid_x0;
                let mut ea = east0;
                let mut no = north0;
                let mut my = mid_y0;
                let mut so = south0;
                let dominant_x =
                    dot(sub(pointer, p0), u).abs() >= dot(sub(pointer, p0), v).abs();

                let comp_res: Result<Option<f64>, String> = match handle {
                    // --- 6 Edge Midpoints ---
                    HandleId::N => {
                        no = snap_y(snap, (we + mx) * 0.5, (mx - we) * 0.5, f64::NEG_INFINITY, my - MIN_DIM);
                        if locked {
                            solve_l_compensator(0, None, &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            Ok(None)
                        }
                    }
                    HandleId::LInnerV => {
                        mx = snap_x(snap, (no + my) * 0.5, (my - no) * 0.5, we + MIN_DIM, ea - MIN_DIM);
                        if locked {
                            solve_l_compensator(1, None, &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            Ok(None)
                        }
                    }
                    HandleId::LInnerH => {
                        my = snap_y(snap, (mx + ea) * 0.5, (ea - mx) * 0.5, no + MIN_DIM, so - MIN_DIM);
                        if locked {
                            solve_l_compensator(2, None, &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            Ok(None)
                        }
                    }
                    HandleId::E => {
                        ea = snap_x(snap, (my + so) * 0.5, (so - my) * 0.5, mx + MIN_DIM, f64::INFINITY);
                        if locked {
                            solve_l_compensator(3, None, &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            Ok(None)
                        }
                    }
                    HandleId::S => {
                        so = snap_y(snap, (we + ea) * 0.5, (ea - we) * 0.5, my + MIN_DIM, f64::INFINITY);
                        if locked {
                            solve_l_compensator(4, None, &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            Ok(None)
                        }
                    }
                    HandleId::W => {
                        we = snap_x(snap, (no + so) * 0.5, (so - no) * 0.5, f64::NEG_INFINITY, mx - MIN_DIM);
                        if locked {
                            solve_l_compensator(5, None, &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            Ok(None)
                        }
                    }
                    // --- 6 Vertices (Corners) ---
                    HandleId::NW => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            we = dot(sub(q, world_tl), u).min(mx - MIN_DIM);
                            no = dot(sub(q, world_tl), v).min(my - MIN_DIM);
                            Ok(None)
                        } else if dominant_x {
                            we = snap_x(snap, (no + so) * 0.5, (so - no) * 0.5, f64::NEG_INFINITY, mx - MIN_DIM);
                            solve_l_compensator(5, Some(0), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            no = snap_y(snap, (we + mx) * 0.5, (mx - we) * 0.5, f64::NEG_INFINITY, my - MIN_DIM);
                            solve_l_compensator(0, Some(5), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        }
                    }
                    HandleId::LTopRight => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            mx = dot(sub(q, world_tl), u).clamp(we + MIN_DIM, ea - MIN_DIM);
                            no = dot(sub(q, world_tl), v).min(my - MIN_DIM);
                            Ok(None)
                        } else if dominant_x {
                            mx = snap_x(snap, (no + my) * 0.5, (my - no) * 0.5, we + MIN_DIM, ea - MIN_DIM);
                            solve_l_compensator(1, Some(0), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            no = snap_y(snap, (we + mx) * 0.5, (mx - we) * 0.5, f64::NEG_INFINITY, my - MIN_DIM);
                            solve_l_compensator(0, Some(1), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        }
                    }
                    HandleId::InnerNotch => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            mx = dot(sub(q, world_tl), u).clamp(we + MIN_DIM, ea - MIN_DIM);
                            my = dot(sub(q, world_tl), v).clamp(no + MIN_DIM, so - MIN_DIM);
                            Ok(None)
                        } else if dominant_x {
                            mx = snap_x(snap, (no + my) * 0.5, (my - no) * 0.5, we + MIN_DIM, ea - MIN_DIM);
                            solve_l_compensator(1, Some(2), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            my = snap_y(snap, (mx + ea) * 0.5, (ea - mx) * 0.5, no + MIN_DIM, so - MIN_DIM);
                            solve_l_compensator(2, Some(1), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        }
                    }
                    HandleId::NE => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            ea = dot(sub(q, world_tl), u).max(mx + MIN_DIM);
                            my = dot(sub(q, world_tl), v).clamp(no + MIN_DIM, so - MIN_DIM);
                            Ok(None)
                        } else if dominant_x {
                            ea = snap_x(snap, (my + so) * 0.5, (so - my) * 0.5, mx + MIN_DIM, f64::INFINITY);
                            solve_l_compensator(3, Some(2), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            my = snap_y(snap, (mx + ea) * 0.5, (ea - mx) * 0.5, no + MIN_DIM, so - MIN_DIM);
                            solve_l_compensator(2, Some(3), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        }
                    }
                    HandleId::SE => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            ea = dot(sub(q, world_tl), u).max(mx + MIN_DIM);
                            so = dot(sub(q, world_tl), v).max(my + MIN_DIM);
                            Ok(None)
                        } else if dominant_x {
                            ea = snap_x(snap, (my + so) * 0.5, (so - my) * 0.5, mx + MIN_DIM, f64::INFINITY);
                            solve_l_compensator(3, Some(4), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            so = snap_y(snap, (we + ea) * 0.5, (ea - we) * 0.5, my + MIN_DIM, f64::INFINITY);
                            solve_l_compensator(4, Some(3), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        }
                    }
                    HandleId::SW => {
                        if !locked {
                            let q = snap.snap_point(pointer);
                            we = dot(sub(q, world_tl), u).min(mx - MIN_DIM);
                            so = dot(sub(q, world_tl), v).max(my + MIN_DIM);
                            Ok(None)
                        } else if dominant_x {
                            we = snap_x(snap, (no + so) * 0.5, (so - no) * 0.5, f64::NEG_INFINITY, mx - MIN_DIM);
                            solve_l_compensator(5, Some(4), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        } else {
                            so = snap_y(snap, (we + ea) * 0.5, (ea - we) * 0.5, my + MIN_DIM, f64::INFINITY);
                            solve_l_compensator(4, Some(5), &mut we, &mut mx, &mut ea, &mut no, &mut my, &mut so, target_area, frozen_edges)
                        }
                    }
                    _ => {
                        return DragResult {
                            geometry: g0.clone(),
                            drift: None,
                            rejected: false,
                            reject_reason: None,
                        };
                    }
                };

                match comp_res {
                    Ok(drift) => DragResult {
                        geometry: build_l(we, mx, ea, no, my, so),
                        drift,
                        rejected: false,
                        reject_reason: None,
                    },
                    Err(reason) => DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: true,
                        reject_reason: Some(reason),
                    },
                }
            }
            ShapeGeometry::Poly { pts } => {
                let prev_pts = match prev_geom {
                    Some(ShapeGeometry::Poly { pts: pp }) if pp.len() == pts.len() => {
                        Some(pp.as_slice())
                    }
                    _ => None,
                };
                let solved = match handle {
                    HandleId::Vertex(i) if i < pts.len() => drag_polygon_vertex_constrained(
                        pts,
                        prev_pts,
                        i,
                        pointer,
                        locked,
                        target_area,
                        MIN_POLY_AREA,
                        snap,
                        vertex_locks,
                        respect_vertex_lock,
                        "Lines cannot overlap or cross",
                    ),
                    HandleId::PolyMid(edge_i) if edge_i < pts.len() => {
                        drag_polygon_midpoint_constrained(
                            pts,
                            prev_pts,
                            edge_i,
                            pointer,
                            locked,
                            target_area,
                            MIN_POLY_AREA,
                            snap,
                            vertex_locks,
                            respect_vertex_lock,
                            "Lines cannot overlap or cross",
                        )
                    }
                    _ => {
                        return DragResult {
                            geometry: g0.clone(),
                            drift: None,
                            rejected: false,
                            reject_reason: None,
                        };
                    }
                };
                match solved {
                    Ok(next_pts) => DragResult {
                        geometry: ShapeGeometry::Poly { pts: next_pts },
                        drift: None,
                        rejected: false,
                        reject_reason: None,
                    },
                    Err(reason) => DragResult {
                        geometry: g0.clone(),
                        drift: None,
                        rejected: true,
                        reject_reason: Some(reason),
                    },
                }
            }
        }
    }

    /// Resize shape to match a new numeric `target_area` (m²), adjusting ONLY free (unglued) walls
    /// on `L` and `Rect` when `frozen_edges != 0` so glued walls never move orthogonally.
    /// Delegates to `scale_to_area_with_locks` when `frozen_edges == 0` or on `Tri`/`Poly`/`Circle`.
    pub fn scale_to_area_respecting_glues(
        &self,
        target_area: f64,
        vertex_locks: &[VertexLock],
        frozen_edges: u8,
    ) -> Result<(ShapeGeometry, bool), String> {
        if !target_area.is_finite() || target_area <= 0.0 {
            return Err("Area must be a positive number".into());
        }
        if frozen_edges == 0 {
            return self.scale_to_area_with_locks(target_area, vertex_locks);
        }
        match self {
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => Ok(scale_l_free_walls_to_area(
                *x,
                *y,
                *w,
                *h,
                *leg_w,
                *leg_h,
                *rotation,
                target_area,
                frozen_edges,
            )),
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => Ok(scale_rect_free_walls_to_area(
                *x,
                *y,
                *w,
                *h,
                *rotation,
                target_area,
                frozen_edges,
            )),
            _ => self.scale_to_area_with_locks(target_area, vertex_locks),
        }
    }

    /// Resize shape to match a new numeric `target_area` (m²), honoring per-vertex locks on
    /// `Tri` and `Poly` via the projected-gradient solver.
    pub fn scale_to_area_with_locks(
        &self,
        target_area: f64,
        vertex_locks: &[VertexLock],
    ) -> Result<(ShapeGeometry, bool), String> {
        if !target_area.is_finite() || target_area <= 0.0 {
            return Err("Area must be a positive number".into());
        }
        match self {
            ShapeGeometry::Tri { v } => {
                let fixed_mask = [false; 3];
                let sol = solve_polygon_area_lock(
                    v,
                    v,
                    &fixed_mask,
                    vertex_locks,
                    target_area,
                    0.05,
                );
                if sol.exact && sol.pts.len() == 3 {
                    Ok((
                        ShapeGeometry::Tri {
                            v: [sol.pts[0], sol.pts[1], sol.pts[2]],
                        },
                        true,
                    ))
                } else {
                    Err(sol
                        .failure_reason
                        .unwrap_or_else(|| "Cannot reach target area with current vertex locks".into()))
                }
            }
            ShapeGeometry::Poly { pts } => {
                let fixed_mask = vec![false; pts.len()];
                let sol = solve_polygon_area_lock(
                    pts,
                    pts,
                    &fixed_mask,
                    vertex_locks,
                    target_area,
                    MIN_POLY_AREA,
                );
                if sol.exact && sol.pts.len() == pts.len() {
                    Ok((ShapeGeometry::Poly { pts: sol.pts }, true))
                } else {
                    Err(sol
                        .failure_reason
                        .unwrap_or_else(|| "Cannot reach target area with current vertex locks".into()))
                }
            }
            _ => Ok(self.scale_to_area(target_area)),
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
// Wall-Glue Geometry Helpers (locked shared reference planes)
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
                HandleId::PolyMid(e) if e < 3 => vec![e],
                _ => Vec::new(),
            },
            ShapeGeometry::Poly { pts } => match handle {
                HandleId::Vertex(i) if i < pts.len() && pts.len() >= 3 => {
                    vec![i, (i + pts.len() - 1) % pts.len()]
                }
                HandleId::PolyMid(e) if e < pts.len() && pts.len() >= 3 => vec![e],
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
#[allow(clippy::too_many_arguments)]
pub fn move_wall_to_plane(
    g0: &ShapeGeometry,
    edge_index: usize,
    target_plane_pt: Vec2,
    locked: bool,
    target_area: f64,
    frozen_ortho_walls: bool,
    frozen_edges: u8,
    vertex_locks: &[VertexLock],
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

            let n_frozen = (frozen_edges & (1 << 0)) != 0;
            let e_frozen = (frozen_edges & (1 << 1)) != 0;
            let s_frozen = (frozen_edges & (1 << 2)) != 0;
            let w_frozen = (frozen_edges & (1 << 3)) != 0;

            match edge_index {
                // North (0): South fixed; if locked, let free East or West compensate if only one is glued!
                0 => {
                    let anchor = to_world(x + w * 0.5, y + h);
                    let nh = dot(sub(anchor, target_plane_pt), v);
                    if nh < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nh = nh.max(MIN_DIM);
                    let (nw, ortho_shift) = if locked {
                        if e_frozen && w_frozen && (nh - h).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nh;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        let shift = if w_frozen && !e_frozen {
                            (c - w) * 0.5
                        } else if e_frozen && !w_frozen {
                            -(c - w) * 0.5
                        } else {
                            0.0
                        };
                        (c, shift)
                    } else {
                        (w, 0.0)
                    };
                    let pivot1 = Vec2::new(
                        anchor.x - v.x * (nh * 0.5) + u.x * ortho_shift,
                        anchor.y - v.y * (nh * 0.5) + u.y * ortho_shift,
                    );
                    Ok(ShapeGeometry::Rect {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        rotation: rot,
                    })
                }
                // East (1): West fixed; if locked, let free South or North compensate if only one is glued!
                1 => {
                    let anchor = to_world(x, y + h * 0.5);
                    let nw = dot(sub(target_plane_pt, anchor), u);
                    if nw < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nw = nw.max(MIN_DIM);
                    let (nh, ortho_shift) = if locked {
                        if n_frozen && s_frozen && (nw - w).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nw;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        let shift = if n_frozen && !s_frozen {
                            (c - h) * 0.5
                        } else if s_frozen && !n_frozen {
                            -(c - h) * 0.5
                        } else {
                            0.0
                        };
                        (c, shift)
                    } else {
                        (h, 0.0)
                    };
                    let pivot1 = Vec2::new(
                        anchor.x + u.x * (nw * 0.5) + v.x * ortho_shift,
                        anchor.y + u.y * (nw * 0.5) + v.y * ortho_shift,
                    );
                    Ok(ShapeGeometry::Rect {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        rotation: rot,
                    })
                }
                // South (2): North fixed; if locked, let free East or West compensate if only one is glued!
                2 => {
                    let anchor = to_world(x + w * 0.5, y);
                    let nh = dot(sub(target_plane_pt, anchor), v);
                    if nh < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nh = nh.max(MIN_DIM);
                    let (nw, ortho_shift) = if locked {
                        if e_frozen && w_frozen && (nh - h).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nh;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        let shift = if w_frozen && !e_frozen {
                            (c - w) * 0.5
                        } else if e_frozen && !w_frozen {
                            -(c - w) * 0.5
                        } else {
                            0.0
                        };
                        (c, shift)
                    } else {
                        (w, 0.0)
                    };
                    let pivot1 = Vec2::new(
                        anchor.x + v.x * (nh * 0.5) + u.x * ortho_shift,
                        anchor.y + v.y * (nh * 0.5) + u.y * ortho_shift,
                    );
                    Ok(ShapeGeometry::Rect {
                        x: pivot1.x - nw * 0.5,
                        y: pivot1.y - nh * 0.5,
                        w: nw,
                        h: nh,
                        rotation: rot,
                    })
                }
                // West (3): East fixed; if locked, let free South or North compensate if only one is glued!
                3 => {
                    let anchor = to_world(x + w, y + h * 0.5);
                    let nw = dot(sub(anchor, target_plane_pt), u);
                    if nw < MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    let nw = nw.max(MIN_DIM);
                    let (nh, ortho_shift) = if locked {
                        if n_frozen && s_frozen && (nw - w).abs() > 1e-5 {
                            return Err(lock_err());
                        }
                        let c = target_area / nw;
                        if c < MIN_DIM - 1e-6 {
                            return Err(lock_err());
                        }
                        let shift = if n_frozen && !s_frozen {
                            (c - h) * 0.5
                        } else if s_frozen && !n_frozen {
                            -(c - h) * 0.5
                        } else {
                            0.0
                        };
                        (c, shift)
                    } else {
                        (h, 0.0)
                    };
                    let pivot1 = Vec2::new(
                        anchor.x - u.x * (nw * 0.5) + v.x * ortho_shift,
                        anchor.y - u.y * (nw * 0.5) + v.y * ortho_shift,
                    );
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
                0 => {
                    let target_no = dot(sub(target_plane_pt, world_tl), v);
                    if target_no > my - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    no = target_no.min(my - MIN_DIM);
                }
                1 => {
                    let target_mx = dot(sub(target_plane_pt, world_tl), u);
                    if target_mx < we + MIN_DIM - 1e-6 || target_mx > ea - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    mx = target_mx.clamp(we + MIN_DIM, ea - MIN_DIM);
                }
                2 => {
                    let target_my = dot(sub(target_plane_pt, world_tl), v);
                    if target_my < no + MIN_DIM - 1e-6 || target_my > so - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    my = target_my.clamp(no + MIN_DIM, so - MIN_DIM);
                }
                3 => {
                    let target_ea = dot(sub(target_plane_pt, world_tl), u);
                    if target_ea < mx + MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    ea = target_ea.max(mx + MIN_DIM);
                }
                4 => {
                    let target_so = dot(sub(target_plane_pt, world_tl), v);
                    if target_so < my + MIN_DIM - 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    so = target_so.max(my + MIN_DIM);
                }
                5 => {
                    let target_we = dot(sub(target_plane_pt, world_tl), u);
                    if target_we > mx - MIN_DIM + 1e-6 {
                        return Err(if locked { lock_err() } else { min_err() });
                    }
                    we = target_we.min(mx - MIN_DIM);
                }
                _ => return Err("Invalid L-room wall index".into()),
            }
            if locked {
                match solve_l_compensator(
                    edge_index,
                    None,
                    &mut we,
                    &mut mx,
                    &mut ea,
                    &mut no,
                    &mut my,
                    &mut so,
                    target_area,
                    frozen_edges,
                ) {
                    Ok(None) => {}
                    _ => return Err(lock_err()),
                }
            }
            Ok(build_l(we, mx, ea, no, my, so))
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
            let line_p = Vec2::new(a.x + n.x * delta, a.y + n.y * delta);

            // Slide endpoints along adjacent triangle legs when non-parallel so adjoining glued
            // walls stay strictly collinear (matches `ShapeGeometry::Poly`).
            let slide_endpoint = |other: Vec2, cur: Vec2| -> Vec2 {
                let adj = sub(cur, other);
                let alen = adj.x.hypot(adj.y);
                if alen <= 1e-6 {
                    return Vec2::new(cur.x + n.x * delta, cur.y + n.y * delta);
                }
                let adir = Vec2::new(adj.x / alen, adj.y / alen);
                let cross = adir.x * e_dir.y - adir.y * e_dir.x;
                if cross.abs() > 1e-4 {
                    let dx = line_p.x - other.x;
                    let dy = line_p.y - other.y;
                    let t = (dx * e_dir.y - dy * e_dir.x) / cross;
                    if t.is_finite() {
                        return Vec2::new(other.x + adir.x * t, other.y + adir.y * t);
                    }
                }
                Vec2::new(cur.x + n.x * delta, cur.y + n.y * delta)
            };

            let a1 = slide_endpoint(c, a);
            let b1 = slide_endpoint(c, b);
            let mut nv = *v;
            nv[i] = a1;
            nv[j] = b1;
            if locked {
                let mut fixed_mask = [false; 3];
                fixed_mask[i] = true;
                fixed_mask[j] = true;
                let sol = solve_polygon_area_lock(
                    v,
                    &nv,
                    &fixed_mask,
                    vertex_locks,
                    target_area,
                    0.05,
                );
                if sol.exact && sol.pts.len() == 3 {
                    nv = [sol.pts[0], sol.pts[1], sol.pts[2]];
                } else {
                    // Fallback when apex `k` cannot adjust (e.g. `k` is Fixed): if no other
                    // non-parallel wall is glued and endpoints `i`/`j` are permitted to slide
                    // along `e_dir`, adjust the pushed base length to preserve exact area!
                    let can_slide_along_e = |idx: usize| -> bool {
                        let lk = vertex_locks
                            .get(idx)
                            .copied()
                            .unwrap_or(VertexLock::Unlocked);
                        match lk {
                            VertexLock::Unlocked => true,
                            VertexLock::Fixed => false,
                            _ => lk
                                .axis_unit()
                                .is_some_and(|u| (u.x * e_dir.y - u.y * e_dir.x).abs() <= 1e-3),
                        }
                    };
                    if frozen_ortho_walls || !can_slide_along_e(i) || !can_slide_along_e(j) {
                        return Err(lock_err());
                    }
                    let len1 = 2.0 * target_area / h1;
                    if len1 < MIN_DIM - 1e-6 {
                        return Err(lock_err());
                    }
                    let mid = Vec2::new((a1.x + b1.x) * 0.5, (a1.y + b1.y) * 0.5);
                    nv[i] = Vec2::new(mid.x - e_dir.x * (len1 * 0.5), mid.y - e_dir.y * (len1 * 0.5));
                    nv[j] = Vec2::new(mid.x + e_dir.x * (len1 * 0.5), mid.y + e_dir.y * (len1 * 0.5));
                }
            }
            let cand = ShapeGeometry::Tri { v: nv };
            if !cand.is_valid() {
                return Err(if locked { lock_err() } else { min_err() });
            }
            Ok(cand)
        }
        ShapeGeometry::Poly { pts } => move_poly_walls_to_plane(
            pts,
            &[edge_index],
            target_plane_pt,
            locked,
            target_area,
            vertex_locks,
            room_label,
        ),
        ShapeGeometry::Circle { .. } => Err("Circles cannot be glued".into()),
    }
}

/// Move one or more collinear glued edges (`edge_indices`) of a Free-Draw polygon (`Poly`) to
/// `target_plane_pt` in a single unified pass, sliding moved endpoints along their adjacent
/// non-moved walls and running the area-lock solver ONCE with all moved endpoints fixed and all
/// stationary glued edges respected via `vertex_locks`.
#[allow(clippy::too_many_arguments)]
pub fn move_poly_walls_to_plane(
    pts: &[Vec2],
    edge_indices: &[usize],
    target_plane_pt: Vec2,
    locked: bool,
    target_area: f64,
    vertex_locks: &[VertexLock],
    room_label: &str,
) -> Result<ShapeGeometry, String> {
    let edge_targets: Vec<(usize, Vec2)> = edge_indices
        .iter()
        .map(|&e| (e, target_plane_pt))
        .collect();
    move_poly_walls_to_planes(
        pts,
        &edge_targets,
        locked,
        target_area,
        vertex_locks,
        room_label,
    )
}

/// Move one or more glued edges (`edge_targets = [(edge_index, target_plane_pt), ...]`) of a
/// Free-Draw polygon (`Poly`) simultaneously in a single unified pass:
/// - Endpoints shared by two non-parallel moved edges are placed at the exact intersection of
///   the two target wall planes (enabling simultaneous 2-wall corner drags such as `G4`/`G5`).
/// - Endpoints shared by two collinear moved edges translate along the shared plane normal.
/// - Endpoints touching one moved edge and one non-moved edge slide along the non-moved edge.
/// - The area-lock solver runs ONCE after all moved planes are positioned.
#[allow(clippy::too_many_arguments)]
pub fn move_poly_walls_to_planes(
    pts: &[Vec2],
    edge_targets: &[(usize, Vec2)],
    locked: bool,
    target_area: f64,
    vertex_locks: &[VertexLock],
    room_label: &str,
) -> Result<ShapeGeometry, String> {
    let n = pts.len();
    if n < 3 || edge_targets.is_empty() || edge_targets.iter().any(|&(e, _)| e >= n) {
        return Err("Invalid polygon edge index".into());
    }
    let dot = |a: Vec2, b: Vec2| a.x * b.x + a.y * b.y;
    let sub = |a: Vec2, b: Vec2| Vec2::new(a.x - b.x, a.y - b.y);
    let lock_err = || format!("Locked area on '{room_label}' prevents moving glued wall");
    let min_err = || format!("Glued room '{room_label}' reached minimum dimension");

    // Precompute each moved edge's target line `(line_p, e_dir, normal, delta)`.
    struct EdgePlane {
        line_p: Vec2,
        e_dir: Vec2,
        normal: Vec2,
        delta: f64,
    }
    let mut planes: Vec<Option<EdgePlane>> = (0..n).map(|_| None).collect();
    for &(edge_index, target_plane_pt) in edge_targets {
        let a = pts[edge_index];
        let b = pts[(edge_index + 1) % n];
        let elen = a.dist(b);
        if elen <= 1e-6 {
            return Err(min_err());
        }
        let e_dir = Vec2::new((b.x - a.x) / elen, (b.y - a.y) / elen);
        let normal = Vec2::new(-e_dir.y, e_dir.x);
        let delta = dot(sub(target_plane_pt, a), normal);
        let line_p = Vec2::new(a.x + normal.x * delta, a.y + normal.y * delta);
        planes[edge_index] = Some(EdgePlane {
            line_p,
            e_dir,
            normal,
            delta,
        });
    }

    let slide_along_adj = |other: Vec2, cur: Vec2, pl: &EdgePlane| -> Vec2 {
        let adj = sub(cur, other);
        let alen = adj.x.hypot(adj.y);
        if alen <= 1e-6 {
            return Vec2::new(cur.x + pl.normal.x * pl.delta, cur.y + pl.normal.y * pl.delta);
        }
        let adir = Vec2::new(adj.x / alen, adj.y / alen);
        let cross = adir.x * pl.e_dir.y - adir.y * pl.e_dir.x;
        if cross.abs() > 1e-4 {
            let dx = pl.line_p.x - other.x;
            let dy = pl.line_p.y - other.y;
            let t = (dx * pl.e_dir.y - dy * pl.e_dir.x) / cross;
            if t.is_finite() {
                return Vec2::new(other.x + adir.x * t, other.y + adir.y * t);
            }
        }
        Vec2::new(cur.x + pl.normal.x * pl.delta, cur.y + pl.normal.y * pl.delta)
    };

    let mut next_pts = pts.to_vec();
    let mut fixed_mask = vec![false; n];

    for v in 0..n {
        let prev_e = (v + n - 1) % n;
        let next_e = v;
        match (&planes[prev_e], &planes[next_e]) {
            (Some(p1), Some(p2)) => {
                // Vertex `v` is shared by TWO moved edges: intersect their target planes if
                // non-parallel (corner drag), or translate along normal if collinear!
                let cross = p1.e_dir.x * p2.e_dir.y - p1.e_dir.y * p2.e_dir.x;
                if cross.abs() > 1e-4 {
                    let dx = p2.line_p.x - p1.line_p.x;
                    let dy = p2.line_p.y - p1.line_p.y;
                    let t = (dx * p2.e_dir.y - dy * p2.e_dir.x) / cross;
                    if t.is_finite() {
                        next_pts[v] = Vec2::new(
                            p1.line_p.x + t * p1.e_dir.x,
                            p1.line_p.y + t * p1.e_dir.y,
                        );
                    } else {
                        return Err(min_err());
                    }
                } else {
                    next_pts[v] = Vec2::new(
                        pts[v].x + p1.normal.x * p1.delta,
                        pts[v].y + p1.normal.y * p1.delta,
                    );
                }
                fixed_mask[v] = true;
            }
            (Some(pl), None) => {
                // Incoming edge `prev_e` moved, outgoing edge `v -> next_v` is non-moved
                let next_v = (v + 1) % n;
                next_pts[v] = slide_along_adj(pts[next_v], pts[v], pl);
                fixed_mask[v] = true;
            }
            (None, Some(pl)) => {
                // Outgoing edge `v -> next_v` moved, incoming edge `prev_v -> v` is non-moved
                let prev_v = (v + n - 1) % n;
                next_pts[v] = slide_along_adj(pts[prev_v], pts[v], pl);
                fixed_mask[v] = true;
            }
            (None, None) => {}
        }
    }

    if locked {
        let sol = solve_polygon_area_lock(
            pts,
            &next_pts,
            &fixed_mask,
            vertex_locks,
            target_area,
            MIN_POLY_AREA,
        );
        if sol.exact && sol.pts.len() == n {
            next_pts = sol.pts;
        } else {
            return Err(lock_err());
        }
    }

    let mut edges_ok = polygon_is_simple(&next_pts) && polygon_area(&next_pts) >= MIN_POLY_AREA;
    if edges_ok {
        for &(edge_index, _) in edge_targets {
            let i = edge_index;
            let j = (i + 1) % n;
            let prev = (i + n - 1) % n;
            let next = (j + 1) % n;
            if next_pts[i].dist(next_pts[j]) < 0.05
                || next_pts[i].dist(next_pts[prev]) < 0.05
                || next_pts[j].dist(next_pts[next]) < 0.05
            {
                edges_ok = false;
                break;
            }
        }
    }
    if !edges_ok {
        return Err(format!("Glued room '{room_label}' cannot resize further"));
    }
    Ok(ShapeGeometry::Poly { pts: next_pts })
}

// =============================================================================
// L-Room Multi-Glued Area-Lock Compensator
// =============================================================================

/// Pick an unfrozen compensating wall on a locked L-room (`0=N, 1=InnerV, 2=InnerH, 3=E, 4=S, 5=W`)
/// after wall `driven_edge` moved. Respects `frozen_edges` bitmask so multi-glued L-rooms with any
/// two unglued walls (e.g., East + West free while N, InnerV, InnerH, S are glued) resize smoothly!
#[allow(clippy::too_many_arguments)]
fn solve_l_compensator(
    driven_edge: usize,
    preferred_edge: Option<usize>,
    we: &mut f64,
    mx: &mut f64,
    ea: &mut f64,
    no: &mut f64,
    my: &mut f64,
    so: &mut f64,
    target_area: f64,
    frozen_edges: u8,
) -> Result<Option<f64>, String> {
    let area_of = |we: f64, mx: f64, ea: f64, no: f64, my: f64, so: f64| {
        (ea - we) * (so - no) - (ea - mx) * (my - no)
    };
    let defaults: &[usize] = match driven_edge {
        0 => &[3, 4, 5, 2, 1],    // N -> prefer E, S, W, InnerH, InnerV
        1 => &[2, 3, 5, 0, 4],    // InnerV -> prefer InnerH, E, W, N, S
        2 => &[1, 4, 0, 3, 5],    // InnerH -> prefer InnerV, S, N, E, W
        3 => &[4, 5, 0, 2, 1],    // E -> prefer S, W, N, InnerH, InnerV
        4 => &[3, 0, 5, 2, 1],    // S -> prefer E, N, W, InnerH, InnerV
        5 => &[4, 3, 0, 2, 1],    // W -> prefer S, E, N, InnerH, InnerV
        _ => &[3, 5, 4, 0, 2, 1], // None excluded -> try all 6 unfrozen walls
    };
    let mut order = Vec::with_capacity(6);
    if let Some(p) = preferred_edge
        && p != driven_edge
    {
        order.push(p);
    }
    for &c in defaults {
        if c != driven_edge && !order.contains(&c) {
            order.push(c);
        }
    }

    let mut first_drifted: Option<(usize, f64, f64)> = None;
    for cand in order {
        if (frozen_edges & (1 << cand)) != 0 {
            continue;
        }
        let (val, drift) = match cand {
            0 => {
                let raw = *my - (target_area - (*ea - *we) * (*so - *my)) / (*mx - *we);
                let hi = *my - MIN_DIM;
                if raw > hi {
                    (hi, Some(area_of(*we, *mx, *ea, hi, *my, *so)))
                } else {
                    (raw, None)
                }
            }
            1 => {
                let raw = (target_area - *ea * (*so - *my) + *we * (*so - *no)) / (*my - *no);
                let lo = *we + MIN_DIM;
                let hi = *ea - MIN_DIM;
                if raw < lo {
                    (lo, Some(area_of(*we, lo, *ea, *no, *my, *so)))
                } else if raw > hi {
                    (hi, Some(area_of(*we, hi, *ea, *no, *my, *so)))
                } else {
                    (raw, None)
                }
            }
            2 => {
                let raw = *no + ((*ea - *we) * (*so - *no) - target_area) / (*ea - *mx);
                let lo = *no + MIN_DIM;
                let hi = *so - MIN_DIM;
                if raw < lo {
                    (lo, Some(area_of(*we, *mx, *ea, *no, lo, *so)))
                } else if raw > hi {
                    (hi, Some(area_of(*we, *mx, *ea, *no, hi, *so)))
                } else {
                    (raw, None)
                }
            }
            3 => {
                let raw = *we + (target_area - (*mx - *we) * (*my - *no)) / (*so - *my);
                let lo = *mx + MIN_DIM;
                if raw < lo {
                    (lo, Some(area_of(*we, *mx, lo, *no, *my, *so)))
                } else {
                    (raw, None)
                }
            }
            4 => {
                let raw = *my + (target_area - (*mx - *we) * (*my - *no)) / (*ea - *we);
                let lo = *my + MIN_DIM;
                if raw < lo {
                    (lo, Some(area_of(*we, *mx, *ea, *no, *my, lo)))
                } else {
                    (raw, None)
                }
            }
            5 => {
                let raw = *mx - (target_area - (*ea - *mx) * (*so - *my)) / (*so - *no);
                let hi = *mx - MIN_DIM;
                if raw > hi {
                    (hi, Some(area_of(hi, *mx, *ea, *no, *my, *so)))
                } else {
                    (raw, None)
                }
            }
            _ => continue,
        };
        if !val.is_finite() {
            continue;
        }
        if drift.is_none() {
            match cand {
                0 => *no = val,
                1 => *mx = val,
                2 => *my = val,
                3 => *ea = val,
                4 => *so = val,
                5 => *we = val,
                _ => {}
            }
            return Ok(None);
        }
        if first_drifted.is_none()
            && let Some(d) = drift
        {
            first_drifted = Some((cand, val, d));
        }
    }

    if let Some((cand, val, d)) = first_drifted {
        match cand {
            0 => *no = val,
            1 => *mx = val,
            2 => *my = val,
            3 => *ea = val,
            4 => *so = val,
            5 => *we = val,
            _ => {}
        }
        Ok(Some(d))
    } else {
        Err("Locked area conflicts with glued walls".into())
    }
}

// =============================================================================
// Projected-Gradient Polygon Area-Lock Solver (`Polygon-Area-Lock-Derivation.md`)
// =============================================================================

/// Solver stage that produced a `PolygonAreaSolveResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolygonAreaSolveStage {
    ZeroDeficit,
    SimultaneousGradient,
    SingleVertexFallback,
    TwoVertexPairFallback,
    ContinuityFromPrevious,
    Failed,
}

/// Result of solving for exact polygon area preservation under per-vertex locks.
#[derive(Debug, Clone)]
pub struct PolygonAreaSolveResult {
    pub pts: Vec<Vec2>,
    pub exact: bool,
    pub stage: PolygonAreaSolveStage,
    pub failure_reason: Option<String>,
}

/// Signed shoelace area `S(p) = 0.5 * sum((p_i - p_0) × (p_{i+1} - p_0))`.
/// Subtracting `p_0` preserves full `f64` precision even far from the world origin (e.g. UTM coordinates).
pub fn signed_polygon_area(pts: &[Vec2]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let origin = pts[0];
    let mut sum = 0.0;
    for i in 1..(n - 1) {
        let a = pts[i];
        let b = pts[i + 1];
        sum += (a.x - origin.x) * (b.y - origin.y) - (a.y - origin.y) * (b.x - origin.x);
    }
    0.5 * sum
}

/// Exact projected-gradient polygon area-lock solver implementing Sections 1–7 of
/// `Polygon-Area-Lock-Derivation.md` for both Free-Draw (`Poly`) and Triangle (`Tri`) rooms.
///
/// - `orig_pts`: pre-edit polygon vertices (determines preserved winding sign).
/// - `proposed_pts`: polygon vertices after substituting any directly-dragged vertex `h`.
/// - `fixed_mask`: indices that must receive zero solver displacement (`delta_k = 0`), e.g. dragged vertex.
/// - `locks`: per-vertex `VertexLock` constraints (missing indices default to `Unlocked`).
/// - `target_abs_area`: positive target footprint area in m².
/// - `min_area`: minimum valid non-degenerate polygon area.
pub fn solve_polygon_area_lock(
    orig_pts: &[Vec2],
    proposed_pts: &[Vec2],
    fixed_mask: &[bool],
    locks: &[VertexLock],
    target_abs_area: f64,
    min_area: f64,
) -> PolygonAreaSolveResult {
    solve_polygon_area_lock_with_prev(
        orig_pts,
        proposed_pts,
        None,
        fixed_mask,
        locks,
        target_abs_area,
        min_area,
    )
}

/// Exact projected-gradient polygon area-lock solver with optional previous accepted frame
/// (`prev_pts`) for continuous drag gestures:
/// - When `prev_pts` is `None`, preserves exact one-shot behavior (Stage 0 -> Stage 1 simultaneous
///   gradient -> Stage 2 single-vertex fallback -> Stage 3 two-vertex pair fallback minimizing
///   movement from `proposed_pts`).
/// - When `prev_pts` is `Some(prev)` during an ongoing drag gesture, includes continuity-preserving
///   candidates (holding one prior component and solving for the other when the denominator is safe,
///   the previous accepted correction direction, and local gradient/single-vertex updates from `prev`)
///   and ranks valid alternatives for smoothness relative to `prev` while keeping all validity,
///   lock, winding, area, and minimum edge-length checks intact.
#[allow(clippy::too_many_arguments)]
pub fn solve_polygon_area_lock_with_prev(
    orig_pts: &[Vec2],
    proposed_pts: &[Vec2],
    prev_pts: Option<&[Vec2]>,
    fixed_mask: &[bool],
    locks: &[VertexLock],
    target_abs_area: f64,
    min_area: f64,
) -> PolygonAreaSolveResult {
    let n = proposed_pts.len();
    if n < 3 || orig_pts.len() != n || !target_abs_area.is_finite() || target_abs_area < min_area {
        return PolygonAreaSolveResult {
            pts: orig_pts.to_vec(),
            exact: false,
            stage: PolygonAreaSolveStage::Failed,
            failure_reason: Some("Invalid polygon or target area".into()),
        };
    }

    let orig_signed = signed_polygon_area(orig_pts);
    let winding_sign = if orig_signed >= 0.0 { 1.0 } else { -1.0 };
    let s_star = winding_sign * target_abs_area;
    let s_prop = signed_polygon_area(proposed_pts);
    let e = s_star - s_prop;

    let is_valid_solution = |cand: &[Vec2]| -> bool {
        if cand.len() != n || !cand.iter().all(|p| p.is_finite()) {
            return false;
        }
        // Verify dragged/fixed vertex positions and per-vertex lock compliance against `proposed_pts`.
        for i in 0..n {
            let dp = Vec2::new(cand[i].x - proposed_pts[i].x, cand[i].y - proposed_pts[i].y);
            if fixed_mask.get(i).copied().unwrap_or(false) {
                if dp.x.hypot(dp.y) > 1e-7 {
                    return false;
                }
                continue;
            }
            let lock = locks.get(i).copied().unwrap_or(VertexLock::Unlocked);
            match lock {
                VertexLock::Fixed => {
                    if dp.x.hypot(dp.y) > 1e-7 {
                        return false;
                    }
                }
                VertexLock::Unlocked => {}
                _ => {
                    if let Some(u) = lock.axis_unit()
                        && (dp.x * u.y - dp.y * u.x).abs() > 1e-5
                    {
                        return false;
                    }
                }
            }
        }
        // Recompute signed area from candidate coordinates, preserving original winding sign.
        let s_cand = signed_polygon_area(cand);
        s_cand * winding_sign >= min_area
            && (s_cand - s_star).abs() <= AREA_EPS * 5.0
            && polygon_is_simple(cand)
    };

    let non_fixed_dist_sq = |a: &[Vec2], b: &[Vec2]| -> f64 {
        let mut sum = 0.0;
        for i in 0..n {
            if fixed_mask.get(i).copied().unwrap_or(false) {
                continue;
            }
            let dx = a[i].x - b[i].x;
            let dy = a[i].y - b[i].y;
            sum += dx * dx + dy * dy;
        }
        sum
    };

    struct DirectSolveOutcome {
        sol: Option<(Vec<Vec2>, PolygonAreaSolveStage)>,
        d: Vec<Vec2>,
        b: f64,
        any_movable: bool,
    }

    // Helper running Stage 0 (zero deficit), Stage 1 (simultaneous projected gradient),
    // and Stage 2 (single-vertex fallback) anchored at `base_pts`.
    let solve_direct_from = |base_pts: &[Vec2]| -> DirectSolveOutcome {
        let e_base = s_star - signed_polygon_area(base_pts);
        let mut d_vec = vec![Vec2::ZERO; n];
        let mut b_val = 0.0;
        let mut any_mov = false;
        for i in 0..n {
            if fixed_mask.get(i).copied().unwrap_or(false) {
                continue;
            }
            let lock = locks.get(i).copied().unwrap_or(VertexLock::Unlocked);
            if lock != VertexLock::Fixed {
                any_mov = true;
            }
            let prev = base_pts[(i + n - 1) % n];
            let next = base_pts[(i + 1) % n];
            let g = Vec2::new(0.5 * (next.y - prev.y), 0.5 * (prev.x - next.x));
            let di = lock.project_gradient(g);
            d_vec[i] = di;
            b_val += di.x * di.x + di.y * di.y;
        }

        // Stage 0: Zero deficit
        if e_base.abs() <= AREA_EPS * 0.1 {
            let sol = is_valid_solution(base_pts)
                .then(|| (base_pts.to_vec(), PolygonAreaSolveStage::ZeroDeficit));
            return DirectSolveOutcome {
                sol,
                d: d_vec,
                b: b_val,
                any_movable: any_mov,
            };
        }

        if !any_mov {
            return DirectSolveOutcome {
                sol: None,
                d: d_vec,
                b: b_val,
                any_movable: false,
            };
        }

        // Stage 1: Simultaneous scalar quadratic `a * t^2 + b * t - e_base = 0`
        if b_val > 1e-12 {
            let mut a = 0.0;
            for i in 0..n {
                let di = d_vec[i];
                let dj = d_vec[(i + 1) % n];
                a += di.x * dj.y - di.y * dj.x;
            }
            a *= 0.5;

            let disc = b_val * b_val + 4.0 * a * e_base;
            if disc >= 0.0 {
                let denom = b_val + disc.sqrt();
                if denom.abs() > 1e-14 {
                    let t = (2.0 * e_base) / denom;
                    let cand: Vec<Vec2> = (0..n)
                        .map(|i| {
                            Vec2::new(base_pts[i].x + t * d_vec[i].x, base_pts[i].y + t * d_vec[i].y)
                        })
                        .collect();
                    if is_valid_solution(&cand) {
                        return DirectSolveOutcome {
                            sol: Some((cand, PolygonAreaSolveStage::SimultaneousGradient)),
                            d: d_vec,
                            b: b_val,
                            any_movable: any_mov,
                        };
                    }
                }
            }
        }

        // Stage 2: Single-vertex fallback (`Single-Vertex-Area-Fallback.md`), sorted stably
        // descending by `w = ||d_i||^2` (smallest displacement `|e_base| / ||d_i||` first).
        let mut single_candidates: Vec<(usize, Vec2, f64)> = Vec::with_capacity(n);
        for (i, &di) in d_vec.iter().enumerate() {
            if fixed_mask.get(i).copied().unwrap_or(false) {
                continue;
            }
            let lock = locks.get(i).copied().unwrap_or(VertexLock::Unlocked);
            if lock == VertexLock::Fixed {
                continue;
            }
            let w = di.x * di.x + di.y * di.y;
            if w.is_finite() && w > 1e-12 {
                single_candidates.push((i, di, w));
            }
        }
        single_candidates.sort_by(|a, b| b.2.total_cmp(&a.2));
        for &(i, di, w) in &single_candidates {
            let scale = e_base / w;
            let mut q = base_pts.to_vec();
            q[i] = Vec2::new(base_pts[i].x + scale * di.x, base_pts[i].y + scale * di.y);
            if is_valid_solution(&q) {
                return DirectSolveOutcome {
                    sol: Some((q, PolygonAreaSolveStage::SingleVertexFallback)),
                    d: d_vec,
                    b: b_val,
                    any_movable: any_mov,
                };
            }
        }

        // Stage 2b (S4 monotonicity guarantee): for any `Unlocked` vertex whose perpendicular
        // minimum-norm step `p_base` crossed an edge, search its exact 1D iso-area line
        // `p(s) = p_base + s * t_i` (testing exact AxisX/AxisY intercepts + logarithmic sweep
        // with bisection toward `s = 0`) so relaxing an axis lock to `Unlocked` never drops a
        // legal solution!
        for &(i, di, w) in &single_candidates {
            if locks.get(i).copied().unwrap_or(VertexLock::Unlocked) != VertexLock::Unlocked {
                continue;
            }
            let g_len = w.sqrt();
            let base_step = e_base / w;
            let p_base = Vec2::new(
                base_pts[i].x + base_step * di.x,
                base_pts[i].y + base_step * di.y,
            );
            let t_dir = Vec2::new(-di.y / g_len, di.x / g_len);
            let step_mag = (e_base.abs() / g_len).max(0.25);

            let mut s_probes: Vec<f64> = Vec::with_capacity(32);
            // Exact AxisX intercept (`Δy = 0` -> `Δx = e_base / di.x`)
            if di.x.abs() > 1e-12 {
                let p_x = Vec2::new(base_pts[i].x + e_base / di.x, base_pts[i].y);
                s_probes.push((p_x.x - p_base.x) * t_dir.x + (p_x.y - p_base.y) * t_dir.y);
            }
            // Exact AxisY intercept (`Δx = 0` -> `Δy = e_base / di.y`)
            if di.y.abs() > 1e-12 {
                let p_y = Vec2::new(base_pts[i].x, base_pts[i].y + e_base / di.y);
                s_probes.push((p_y.x - p_base.x) * t_dir.x + (p_y.y - p_base.y) * t_dir.y);
            }
            // Geometric progression along both directions of the iso-area line
            let mut mag = step_mag * 0.05;
            for _ in 0..14 {
                s_probes.push(mag);
                s_probes.push(-mag);
                mag *= 2.0;
            }

            let mut best_rail: Option<(f64, Vec<Vec2>)> = None;
            for s in s_probes {
                if !s.is_finite() {
                    continue;
                }
                let mut q = base_pts.to_vec();
                q[i] = Vec2::new(p_base.x + s * t_dir.x, p_base.y + s * t_dir.y);
                let d2 = q[i].dist(base_pts[i]);
                if best_rail.as_ref().is_some_and(|(bd, _)| d2 >= *bd) {
                    continue;
                }
                if is_valid_solution(&q) {
                    // Bisect toward `s = 0` to find a compact legal solution along the iso-area line
                    let mut lo = 0.0;
                    let mut hi = s;
                    let mut best_q = q;
                    for _ in 0..10 {
                        let mid = 0.5 * (lo + hi);
                        let mut qm = base_pts.to_vec();
                        qm[i] = Vec2::new(p_base.x + mid * t_dir.x, p_base.y + mid * t_dir.y);
                        if is_valid_solution(&qm) {
                            hi = mid;
                            best_q = qm;
                        } else {
                            lo = mid;
                        }
                    }
                    let final_d = best_q[i].dist(base_pts[i]);
                    if best_rail.as_ref().is_none_or(|(bd, _)| final_d < *bd) {
                        best_rail = Some((final_d, best_q));
                    }
                }
            }
            if let Some((_, best_q)) = best_rail {
                return DirectSolveOutcome {
                    sol: Some((best_q, PolygonAreaSolveStage::SingleVertexFallback)),
                    d: d_vec,
                    b: b_val,
                    any_movable: any_mov,
                };
            }
        }

        DirectSolveOutcome {
            sol: None,
            d: d_vec,
            b: b_val,
            any_movable: any_mov,
        }
    };

    let DirectSolveOutcome {
        sol: direct_opt,
        d,
        b,
        any_movable,
    } = solve_direct_from(proposed_pts);

    // Zero deficit with invalid proposed polygon and no continuity hint -> immediate error.
    if prev_pts.is_none() && e.abs() <= AREA_EPS * 0.1 {
        if let Some((pts, stage)) = direct_opt {
            return PolygonAreaSolveResult {
                pts,
                exact: true,
                stage,
                failure_reason: None,
            };
        }
        return PolygonAreaSolveResult {
            pts: orig_pts.to_vec(),
            exact: false,
            stage: PolygonAreaSolveStage::Failed,
            failure_reason: Some("Lines cannot overlap or cross".into()),
        };
    }

    if !any_movable && direct_opt.is_none() {
        return PolygonAreaSolveResult {
            pts: orig_pts.to_vec(),
            exact: false,
            stage: PolygonAreaSolveStage::Failed,
            failure_reason: Some(
                "All other vertices are fixed — unlock or axis-lock a vertex to preserve area"
                    .into(),
            ),
        };
    }

    // Build lock-projected previous frame `prev_prop` when dragging continuously so accumulated
    // floating-point drift can never build up across frames.
    let prev_prop_opt: Option<Vec<Vec2>> = prev_pts
        .filter(|p| p.len() == n && p.iter().all(|v| v.is_finite()))
        .map(|prev| {
            let mut pp = proposed_pts.to_vec();
            for i in 0..n {
                if fixed_mask.get(i).copied().unwrap_or(false) {
                    continue;
                }
                let lock = locks.get(i).copied().unwrap_or(VertexLock::Unlocked);
                pp[i] = match lock {
                    VertexLock::Fixed => proposed_pts[i],
                    VertexLock::Unlocked => prev[i],
                    _ => {
                        if let Some(u) = lock.axis_unit() {
                            let s = (prev[i].x - proposed_pts[i].x) * u.x
                                + (prev[i].y - proposed_pts[i].y) * u.y;
                            Vec2::new(proposed_pts[i].x + s * u.x, proposed_pts[i].y + s * u.y)
                        } else {
                            prev[i]
                        }
                    }
                };
            }
            pp
        });

    // Characteristic polygon scale (used to detect near-singular Stage 1 spikes like S5 when a
    // much smaller multi-vertex bilinear solution may exist).
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for p in orig_pts {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    let poly_scale = (max_x - min_x).hypot(max_y - min_y).max(1.0);

    let movable_indices: Vec<usize> = (0..n)
        .filter(|&i| {
            !fixed_mask.get(i).copied().unwrap_or(false)
                && locks.get(i).copied().unwrap_or(VertexLock::Unlocked) != VertexLock::Fixed
        })
        .collect();

    // Without a previous frame (one-shot / numeric solve), accept Stage 0/1/2 immediately UNLESS
    // it spiked far beyond the polygon's scale while 2+ movable vertices exist (S5 guard: seed
    // `best_pair` and allow bilinear/multi-vertex search to find a nearby solution first!).
    let direct_is_spike = movable_indices.len() >= 2
        && direct_opt
            .as_ref()
            .is_some_and(|(pts, _)| non_fixed_dist_sq(pts, proposed_pts).sqrt() > 2.0 * poly_scale);

    let prev_direct_opt = if let Some(ref prev_prop) = prev_prop_opt {
        let pd_opt = solve_direct_from(prev_prop).sol;
        if let Some((ref direct_pts, direct_stage)) = direct_opt
            && !direct_is_spike
        {
            let d_direct = non_fixed_dist_sq(direct_pts, prev_prop).sqrt();
            let continuous = match &pd_opt {
                Some((pc_pts, _)) => {
                    let d_pc = non_fixed_dist_sq(pc_pts, prev_prop).sqrt();
                    d_direct <= 2.0 * d_pc + 0.002
                }
                None => d_direct <= 0.05,
            };
            if continuous {
                return PolygonAreaSolveResult {
                    pts: direct_pts.clone(),
                    exact: true,
                    stage: direct_stage,
                    failure_reason: None,
                };
            }
        }
        pd_opt
    } else {
        if let Some((ref pts, stage)) = direct_opt
            && !direct_is_spike
        {
            return PolygonAreaSolveResult {
                pts: pts.clone(),
                exact: true,
                stage,
                failure_reason: None,
            };
        }
        None
    };

    // Section 7 fallback (Full 2-Vertex General Quadratic Solver + Active-Set Multi-Vertex
    // Continuation + Continuity Ranking):
    // Covers `b == 0`, Edge Case 6, near-singular S5 spikes, S3 between-angle solutions, and
    // S1/S2/sawtooth 3+ vertex inequality-constrained area solves!

    let score_candidate = |cand: &[Vec2]| -> f64 {
        if let Some(ref prev_prop) = prev_prop_opt {
            non_fixed_dist_sq(cand, prev_prop) + 1e-9 * non_fixed_dist_sq(cand, proposed_pts)
        } else {
            non_fixed_dist_sq(cand, proposed_pts)
        }
    };

    let mut best_pair: Option<(f64, Vec<Vec2>, PolygonAreaSolveStage)> = None;
    let consider_candidate = |best_pair: &mut Option<(f64, Vec<Vec2>, PolygonAreaSolveStage)>,
                              cand: Vec<Vec2>,
                              stage: PolygonAreaSolveStage| {
        let cost = score_candidate(&cand);
        if !cost.is_finite() {
            return;
        }
        if best_pair.as_ref().is_some_and(|(bc, _, _)| cost >= *bc) {
            return;
        }
        if is_valid_solution(&cand) {
            *best_pair = Some((cost, cand, stage));
        }
    };

    // Seed with direct and previous-frame Stage 0/1/2 solutions when present.
    let fallback_stage = if direct_opt.is_some() && !direct_is_spike {
        PolygonAreaSolveStage::ContinuityFromPrevious
    } else {
        PolygonAreaSolveStage::TwoVertexPairFallback
    };
    if let Some((direct_pts, direct_stage)) = direct_opt {
        consider_candidate(&mut best_pair, direct_pts, direct_stage);
    }
    if let Some((prev_pts_sol, _)) = prev_direct_opt {
        consider_candidate(&mut best_pair, prev_pts_sol, fallback_stage);
    }

    // Active-set projected-gradient continuation helper for multi-vertex inequality barriers
    // (S1, S2, S3, and generalized sawteeth n = 2..65+):
    // Advances along the active projected-gradient direction, bisects to the geometric simplicity
    // boundary, freezes only the vertex(es) that hit a barrier (using O(n) local probes), and
    // redistributes the remaining area deficit to the surviving free vertices!
    let run_active_set = |start_pts: &[Vec2]| -> Option<Vec<Vec2>> {
        if !polygon_is_simple(start_pts)
            || signed_polygon_area(start_pts) * winding_sign < min_area
        {
            return None;
        }
        let mut cur = start_pts.to_vec();
        for &margin in &[0.985f64, 0.999] {
            let mut active = vec![false; n];
            for &mi in &movable_indices {
                active[mi] = true;
            }
            let max_iters = movable_indices.len().min(128) + 6;
            for _ in 0..max_iters {
                let e_rem = s_star - signed_polygon_area(&cur);
                if e_rem.abs() <= AREA_EPS * 0.1 {
                    if is_valid_solution(&cur) {
                        return Some(cur);
                    }
                    break;
                }
                let mut d_act = vec![Vec2::ZERO; n];
                let mut b_act = 0.0;
                let mut active_list: Vec<usize> = Vec::new();
                for (i, &is_act) in active.iter().enumerate() {
                    if !is_act {
                        continue;
                    }
                    let prev = cur[(i + n - 1) % n];
                    let next = cur[(i + 1) % n];
                    let g = Vec2::new(0.5 * (next.y - prev.y), 0.5 * (prev.x - next.x));
                    let lk = locks.get(i).copied().unwrap_or(VertexLock::Unlocked);
                    let di = lk.project_gradient(g);
                    let w = di.x * di.x + di.y * di.y;
                    if w > 1e-12 {
                        d_act[i] = di;
                        b_act += w;
                        active_list.push(i);
                    }
                }
                if b_act <= 1e-12 || active_list.is_empty() {
                    break;
                }

                let mut a_act = 0.0;
                for i in 0..n {
                    let di = d_act[i];
                    let dj = d_act[(i + 1) % n];
                    a_act += di.x * dj.y - di.y * dj.x;
                }
                a_act *= 0.5;
                let disc = b_act * b_act + 4.0 * a_act * e_rem;
                let t_full = if disc >= 0.0 {
                    let denom = b_act + disc.sqrt();
                    if denom.abs() > 1e-14 {
                        (2.0 * e_rem) / denom
                    } else {
                        e_rem / b_act
                    }
                } else {
                    e_rem / b_act
                };
                if !t_full.is_finite() || t_full.abs() <= 1e-14 {
                    break;
                }

                // 1. Try the full exact step directly!
                let cand_full: Vec<Vec2> = (0..n)
                    .map(|i| Vec2::new(cur[i].x + t_full * d_act[i].x, cur[i].y + t_full * d_act[i].y))
                    .collect();
                if is_valid_solution(&cand_full) {
                    return Some(cand_full);
                }

                // 2. Bisect `alpha in [0, 1]` for the largest strictly feasible fraction of `t_full`.
                let mut lo = 0.0;
                let mut hi = 1.0;
                for _ in 0..18 {
                    let mid = 0.5 * (lo + hi);
                    let cand_m: Vec<Vec2> = (0..n)
                        .map(|i| {
                            Vec2::new(
                                cur[i].x + (mid * t_full) * d_act[i].x,
                                cur[i].y + (mid * t_full) * d_act[i].y,
                            )
                        })
                        .collect();
                    let s_m = signed_polygon_area(&cand_m);
                    if s_m * winding_sign >= min_area && polygon_is_simple(&cand_m) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }

                let alpha_max = lo;
                if alpha_max <= 1e-7 {
                    // Already flush against a barrier: identify and freeze blocking vertex(es) in O(n).
                    let probe_t = 0.02 * t_full;
                    let mut froze_any = false;
                    for &vi in &active_list {
                        let p_try = Vec2::new(
                            cur[vi].x + probe_t * d_act[vi].x,
                            cur[vi].y + probe_t * d_act[vi].y,
                        );
                        if !vertex_move_is_locally_simple(&cur, vi, p_try) {
                            active[vi] = false;
                            froze_any = true;
                        }
                    }
                    if !froze_any {
                        // Pairwise collision: freeze highest-gradient active vertex to make strict progress.
                        if let Some(&worst) = active_list.iter().max_by(|&&a, &&b| {
                            let wa = d_act[a].x * d_act[a].x + d_act[a].y * d_act[a].y;
                            let wb = d_act[b].x * d_act[b].x + d_act[b].y * d_act[b].y;
                            wa.total_cmp(&wb)
                        }) {
                            active[worst] = false;
                        }
                    }
                    continue;
                }

                let alpha_safe = alpha_max * margin;
                let cur_next: Vec<Vec2> = (0..n)
                    .map(|i| {
                        Vec2::new(
                            cur[i].x + (alpha_safe * t_full) * d_act[i].x,
                            cur[i].y + (alpha_safe * t_full) * d_act[i].y,
                        )
                    })
                    .collect();

                // Probe slightly past `alpha_max` per active vertex in O(n) to freeze ONLY blockers.
                let alpha_over = (alpha_max + (1.0 - alpha_max).min(0.05)).min(1.0);
                let mut froze_any = false;
                for &vi in &active_list {
                    let p_over = Vec2::new(
                        cur[vi].x + (alpha_over * t_full) * d_act[vi].x,
                        cur[vi].y + (alpha_over * t_full) * d_act[vi].y,
                    );
                    if !vertex_move_is_locally_simple(&cur_next, vi, p_over) {
                        active[vi] = false;
                        froze_any = true;
                    }
                }
                if !froze_any
                    && let Some(&worst) = active_list.iter().max_by(|&&a, &&b| {
                        let wa = d_act[a].x * d_act[a].x + d_act[a].y * d_act[a].y;
                        let wb = d_act[b].x * d_act[b].x + d_act[b].y * d_act[b].y;
                        wa.total_cmp(&wb)
                    })
                {
                    active[worst] = false;
                }
                cur = cur_next;
            }
        }
        None
    };

    // For 3+ movable vertices (`S1`, `S2`, generalized sawteeth), try active-set continuation first
    // so multi-vertex inequality barriers resolve in O(m*n) without O(m^2) pair explosion!
    if movable_indices.len() >= 3 {
        if let Some(ref prev_prop) = prev_prop_opt
            && let Some(cand) = run_active_set(prev_prop)
        {
            consider_candidate(&mut best_pair, cand, fallback_stage);
        }
        if let Some(cand) = run_active_set(proposed_pts) {
            consider_candidate(&mut best_pair, cand, fallback_stage);
        }
        if let Some((_, cand, stage)) = best_pair {
            return PolygonAreaSolveResult {
                pts: cand,
                exact: true,
                stage,
                failure_reason: None,
            };
        }
    }

    // Bound exhaustive pair search to at most 12 highest-gradient movable vertices so huge polygons
    // (e.g., 65-tooth impossible negative controls) reject in milliseconds rather than O(m^2 * n^2).
    let pair_indices: Vec<usize> = if movable_indices.len() <= 12 {
        movable_indices.clone()
    } else {
        let mut ranked = movable_indices.clone();
        ranked.sort_by(|&a, &b| {
            let wa = d[a].x * d[a].x + d[a].y * d[a].y;
            let wb = d[b].x * d[b].x + d[b].y * d[b].y;
            wb.total_cmp(&wa)
        });
        ranked.truncate(12);
        ranked
    };

    let unit_dir_for = |idx: usize, partner_axis: Option<Vec2>, base_d: &[Vec2]| -> Vec2 {
        let lk = locks.get(idx).copied().unwrap_or(VertexLock::Unlocked);
        if let Some(u) = lk.axis_unit() {
            return u;
        }
        let g = base_d[idx];
        let gl = g.x.hypot(g.y);
        if gl > 1e-12 {
            return Vec2::new(g.x / gl, g.y / gl);
        }
        if let Some(pu) = partner_axis {
            return Vec2::new(-pu.y, pu.x);
        }
        Vec2::new(1.0, 0.0)
    };
    let area_grad_at = |pts_ref: &[Vec2], idx: usize| -> Vec2 {
        let prev = pts_ref[(idx + n - 1) % n];
        let next = pts_ref[(idx + 1) % n];
        Vec2::new(0.5 * (next.y - prev.y), 0.5 * (prev.x - next.x))
    };

    // Search movable pairs `(i, j)` anchored at `proposed_pts` (with exact previous-component
    // holds, previous correction direction, local gradient step, and angular half-circle samples).
    for m_a in 0..pair_indices.len() {
        for m_b in (m_a + 1)..pair_indices.len() {
            let i = pair_indices[m_a];
            let j = pair_indices[m_b];
            let li_axis = locks.get(i).copied().unwrap_or(VertexLock::Unlocked).axis_unit();
            let lj_axis = locks.get(j).copied().unwrap_or(VertexLock::Unlocked).axis_unit();
            let u = unit_dir_for(i, lj_axis, &d);
            let v = unit_dir_for(j, li_axis.or(Some(u)), &d);

            let gi = area_grad_at(proposed_pts, i);
            let gj = area_grad_at(proposed_pts, j);
            let bi = gi.x * u.x + gi.y * u.y;
            let bj = gj.x * v.x + gj.y * v.y;
            let cross_uv = u.x * v.y - u.y * v.x;
            let c_ij = if (i + 1) % n == j {
                0.5 * cross_uv
            } else if (j + 1) % n == i {
                -0.5 * cross_uv
            } else {
                0.0
            };

            let mut consider_alpha_beta = |alpha: f64, beta: f64| {
                if !alpha.is_finite() || !beta.is_finite() {
                    return;
                }
                let mut cand = proposed_pts.to_vec();
                cand[i] = Vec2::new(cand[i].x + alpha * u.x, cand[i].y + alpha * u.y);
                cand[j] = Vec2::new(cand[j].x + beta * v.x, cand[j].y + beta * v.y);
                consider_candidate(&mut best_pair, cand, fallback_stage);
            };

            // Solve `(bi * r_a + bj * r_b) * t + (c_ij * r_a * r_b) * t^2 = e` across a
            // deterministic set of unit direction ratios `(r_a, r_b)` on the half-circle,
            // augmented with exact continuity candidates from `prev_prop` during a drag!
            let mut ratios: Vec<(f64, f64)> = Vec::with_capacity(30);
            if let Some(ref prev_prop) = prev_prop_opt {
                let alpha_prev = (prev_prop[i].x - proposed_pts[i].x) * u.x
                    + (prev_prop[i].y - proposed_pts[i].y) * u.y;
                let beta_prev = (prev_prop[j].x - proposed_pts[j].x) * v.x
                    + (prev_prop[j].y - proposed_pts[j].y) * v.y;

                // 1. Hold prior component `alpha_prev` and solve linearly for `beta` when safe.
                let denom_b = bj + c_ij * alpha_prev;
                if denom_b.abs() > 1e-12 {
                    let beta = (e - bi * alpha_prev) / denom_b;
                    consider_alpha_beta(alpha_prev, beta);
                }

                // 2. Hold prior component `beta_prev` and solve linearly for `alpha` when safe.
                let denom_a = bi + c_ij * beta_prev;
                if denom_a.abs() > 1e-12 {
                    let alpha = (e - bj * beta_prev) / denom_a;
                    consider_alpha_beta(alpha, beta_prev);
                }

                // 3. Minimum-norm local gradient step starting from `(alpha_prev, beta_prev)`.
                let e_rem = e - (bi * alpha_prev + bj * beta_prev + c_ij * alpha_prev * beta_prev);
                let ga = denom_a;
                let gb = denom_b;
                let qa_loc = c_ij * ga * gb;
                let qb_loc = ga * ga + gb * gb;
                if qa_loc.abs() <= 1e-12 {
                    if qb_loc.abs() > 1e-12 {
                        let t = e_rem / qb_loc;
                        consider_alpha_beta(alpha_prev + ga * t, beta_prev + gb * t);
                    }
                } else {
                    let disc = qb_loc * qb_loc + 4.0 * qa_loc * e_rem;
                    if disc >= 0.0 {
                        let sq = disc.sqrt();
                        let t1 = (-qb_loc + sq) / (2.0 * qa_loc);
                        let t2 = (-qb_loc - sq) / (2.0 * qa_loc);
                        consider_alpha_beta(alpha_prev + ga * t1, beta_prev + gb * t1);
                        consider_alpha_beta(alpha_prev + ga * t2, beta_prev + gb * t2);
                    }
                }

                // 4. Previous accepted correction ray `(alpha_prev, beta_prev)` as a candidate direction.
                let pnorm = alpha_prev.hypot(beta_prev);
                if pnorm > 1e-12 {
                    ratios.push((alpha_prev / pnorm, beta_prev / pnorm));
                }
            }

            let gnorm = bi.hypot(bj);
            if gnorm > 1e-12 {
                ratios.push((bi / gnorm, bj / gnorm));
            }
            const INV_SQRT2: f64 = std::f64::consts::FRAC_1_SQRT_2;
            ratios.push((INV_SQRT2, INV_SQRT2));
            ratios.push((INV_SQRT2, -INV_SQRT2));
            const SAMPLES: usize = 24;
            for k in 0..SAMPLES {
                let phi = (k as f64) * std::f64::consts::PI / (SAMPLES as f64);
                ratios.push((phi.cos(), phi.sin()));
            }

            for (ra, rb) in ratios {
                let qa = c_ij * ra * rb;
                let qb = bi * ra + bj * rb;
                if qa.abs() <= 1e-12 {
                    if qb.abs() > 1e-12 {
                        let t = e / qb;
                        consider_alpha_beta(ra * t, rb * t);
                    }
                } else {
                    let disc = qb * qb + 4.0 * qa * e;
                    if disc >= 0.0 {
                        let sq = disc.sqrt();
                        let t1 = (-qb + sq) / (2.0 * qa);
                        let t2 = (-qb - sq) / (2.0 * qa);
                        consider_alpha_beta(ra * t1, rb * t1);
                        consider_alpha_beta(ra * t2, rb * t2);
                    }
                }
            }

            // For polygons with >2 movable vertices (or 2D unlocked vertices), also test pair updates
            // anchored at `prev_prop` so untouched movable vertices stay smoothly at their prior state.
            if let Some(ref prev_prop) = prev_prop_opt
                && (movable_indices.len() > 2 || li_axis.is_none() || lj_axis.is_none())
            {
                let e_prev = s_star - signed_polygon_area(prev_prop);
                let gi_p = area_grad_at(prev_prop, i);
                let gj_p = area_grad_at(prev_prop, j);
                let bi_p = gi_p.x * u.x + gi_p.y * u.y;
                let bj_p = gj_p.x * v.x + gj_p.y * v.y;
                let mut consider_delta_from_prev = |da: f64, db: f64| {
                    if !da.is_finite() || !db.is_finite() {
                        return;
                    }
                    let mut cand = prev_prop.clone();
                    cand[i] = Vec2::new(cand[i].x + da * u.x, cand[i].y + da * u.y);
                    cand[j] = Vec2::new(cand[j].x + db * v.x, cand[j].y + db * v.y);
                    consider_candidate(&mut best_pair, cand, fallback_stage);
                };
                if bi_p.abs() > 1e-12 {
                    consider_delta_from_prev(e_prev / bi_p, 0.0);
                }
                if bj_p.abs() > 1e-12 {
                    consider_delta_from_prev(0.0, e_prev / bj_p);
                }
                let gn_p = bi_p.hypot(bj_p);
                if gn_p > 1e-12 {
                    let ra = bi_p / gn_p;
                    let rb = bj_p / gn_p;
                    let qa = c_ij * ra * rb;
                    let qb = bi_p * ra + bj_p * rb;
                    if qa.abs() <= 1e-12 {
                        if qb.abs() > 1e-12 {
                            let t = e_prev / qb;
                            consider_delta_from_prev(ra * t, rb * t);
                        }
                    } else {
                        let disc = qb * qb + 4.0 * qa * e_prev;
                        if disc >= 0.0 {
                            let sq = disc.sqrt();
                            let t1 = (-qb + sq) / (2.0 * qa);
                            let t2 = (-qb - sq) / (2.0 * qa);
                            consider_delta_from_prev(ra * t1, rb * t1);
                            consider_delta_from_prev(ra * t2, rb * t2);
                        }
                    }
                }
            }
        }
    }
    if best_pair.is_none() && movable_indices.len() == 2 {
        // S3 fallback: when a 2-vertex feasible band falls between the 24 discrete search angles,
        // active-set continuation resolves the barrier continuously without angle discretization!
        if let Some(ref prev_prop) = prev_prop_opt
            && let Some(cand) = run_active_set(prev_prop)
        {
            consider_candidate(&mut best_pair, cand, fallback_stage);
        }
        if let Some(cand) = run_active_set(proposed_pts) {
            consider_candidate(&mut best_pair, cand, fallback_stage);
        }
    }

    if let Some((_, cand, stage)) = best_pair {
        return PolygonAreaSolveResult {
            pts: cand,
            exact: true,
            stage,
            failure_reason: None,
        };
    }

    let reason = if b <= 1e-12 {
        "Current vertex locks cannot change polygon area — unlock or adjust a vertex lock"
    } else {
        "Cannot maintain locked area without overlapping edges"
    };
    PolygonAreaSolveResult {
        pts: orig_pts.to_vec(),
        exact: false,
        stage: PolygonAreaSolveStage::Failed,
        failure_reason: Some(reason.into()),
    }
}

/// Unified constrained vertex drag for `Tri` and `Poly`:
/// - Supports `respect_vertex_lock` (`Shift` held mid-drag): snaps the dragged vertex onto its
///   own `VertexLock` axis passing through its original pre-drag position (or pins `Fixed` to `orig_pt`).
/// - When `locked == true` and vertex `i` is the ONLY movable vertex (all other vertices `Fixed`,
///   or no other vertex has non-zero projected area gradient), glides smoothly along the exact
///   iso-area line parallel to the chord connecting adjacent vertices `r_{i-1} -> r_{i+1}`,
///   snapping cleanly along that rail!
#[allow(clippy::too_many_arguments)]
fn drag_polygon_vertex_constrained(
    orig_pts: &[Vec2],
    prev_pts: Option<&[Vec2]>,
    i: usize,
    pointer: Vec2,
    locked: bool,
    target_area: f64,
    min_area: f64,
    snap: &mut dyn SnapProvider,
    vertex_locks: &[VertexLock],
    respect_vertex_lock: bool,
    invalid_msg: &str,
) -> Result<Vec<Vec2>, String> {
    let n = orig_pts.len();
    if n < 3 || i >= n {
        return Err("Invalid vertex index".into());
    }
    let orig_pt = orig_pts[i];
    let my_lock = vertex_locks.get(i).copied().unwrap_or(VertexLock::Unlocked);

    let project_on_axis = |origin: Vec2, u: Vec2, snap: &mut dyn SnapProvider| -> Vec2 {
        let t = (pointer.x - origin.x) * u.x + (pointer.y - origin.y) * u.y;
        let proj = Vec2::new(origin.x + t * u.x, origin.y + t * u.y);
        snap.snap_on_line(proj, origin, u.x, u.y)
    };

    // 1. Unlocked area: freely drag vertex `i` (or respect `Shift` constraint through `orig_pt`).
    if !locked {
        let q = if respect_vertex_lock {
            match my_lock {
                VertexLock::Fixed => orig_pt,
                VertexLock::Unlocked => snap.snap_point(pointer),
                _ => {
                    if let Some(u) = my_lock.axis_unit() {
                        project_on_axis(orig_pt, u, snap)
                    } else {
                        snap.snap_point(pointer)
                    }
                }
            }
        } else {
            snap.snap_point(pointer)
        };
        let mut proposed = orig_pts.to_vec();
        proposed[i] = q;
        if !polygon_is_simple(&proposed) || polygon_area(&proposed) < min_area {
            return Err(invalid_msg.into());
        }
        return Ok(proposed);
    }

    // Helper: glide vertex `i` smoothly along its exact iso-area line parallel to chord `prev -> next`.
    let try_iso_area_rail = |snap: &mut dyn SnapProvider| -> Result<Vec<Vec2>, String> {
        let prev = orig_pts[(i + n - 1) % n];
        let next = orig_pts[(i + 1) % n];
        let e = Vec2::new(next.x - prev.x, next.y - prev.y);
        let len2 = e.x * e.x + e.y * e.y;
        if len2 <= 1e-12 {
            return Err("Adjacent vertices coincide — cannot preserve locked area".into());
        }
        let e_len = len2.sqrt();
        let e_unit = Vec2::new(e.x / e_len, e.y / e_len);
        let g_i = Vec2::new(0.5 * e.y, -0.5 * e.x);
        let g_norm2 = 0.25 * len2;
        let s_orig = signed_polygon_area(orig_pts);
        let winding_sign = if s_orig >= 0.0 { 1.0 } else { -1.0 };
        let s_star = winding_sign * target_area;
        let s_def = s_star - s_orig;
        let rail_origin = Vec2::new(
            orig_pt.x + (s_def / g_norm2) * g_i.x,
            orig_pt.y + (s_def / g_norm2) * g_i.y,
        );

        let mut axis_conflict = false;
        let q = if respect_vertex_lock {
            match my_lock {
                VertexLock::Fixed => {
                    if s_def.abs() <= AREA_EPS * 5.0 {
                        return Ok(orig_pts.to_vec());
                    }
                    orig_pt
                }
                VertexLock::Unlocked => project_on_axis(rail_origin, e_unit, snap),
                _ => {
                    if let Some(u) = my_lock.axis_unit() {
                        // Only treat `u` as truly parallel to the iso-area line when sliding along
                        // `u` produces negligible area change (`|g_i · u| <= 1e-7`, Edge Case 9)!
                        let g_dot_u = g_i.x * u.x + g_i.y * u.y;
                        if g_dot_u.abs() <= 1e-7 {
                            // Lock axis is strictly parallel to the iso-area line!
                            if s_def.abs() <= AREA_EPS * 5.0 {
                                project_on_axis(orig_pt, u, snap)
                            } else {
                                axis_conflict = true;
                                orig_pt
                            }
                        } else {
                            // Unique intersection of lock axis through `orig_pt` and iso-area line
                            let t_int = s_def / g_dot_u;
                            Vec2::new(orig_pt.x + t_int * u.x, orig_pt.y + t_int * u.y)
                        }
                    } else {
                        project_on_axis(rail_origin, e_unit, snap)
                    }
                }
            }
        } else {
            project_on_axis(rail_origin, e_unit, snap)
        };

        let mut cand = orig_pts.to_vec();
        cand[i] = q;
        if cand.iter().all(|p| p.is_finite())
            && (signed_polygon_area(&cand) - s_star).abs() <= AREA_EPS * 5.0
            && polygon_area(&cand) >= min_area
            && polygon_is_simple(&cand)
        {
            Ok(cand)
        } else if axis_conflict || (respect_vertex_lock && my_lock.is_locked()) {
            Err("Shift lock axis conflicts with locked area — release Shift to glide freely".into())
        } else {
            Err(invalid_msg.into())
        }
    };

    // 2. Area Lock ON and every OTHER vertex is `Fixed`:
    //    Project directly onto the exact iso-area rail parallel to `prev -> next`!
    let all_others_fixed = (0..n).filter(|&j| j != i).all(|j| {
        vertex_locks.get(j).copied().unwrap_or(VertexLock::Unlocked) == VertexLock::Fixed
    });
    if all_others_fixed {
        return try_iso_area_rail(snap);
    }

    // 3. Area Lock ON with at least one other non-fixed vertex:
    let q = if respect_vertex_lock {
        match my_lock {
            VertexLock::Fixed => {
                if (polygon_area(orig_pts) - target_area).abs() <= AREA_EPS * 5.0 {
                    return Ok(orig_pts.to_vec());
                }
                orig_pt
            }
            VertexLock::Unlocked => snap.snap_point(pointer),
            _ => {
                if let Some(u) = my_lock.axis_unit() {
                    project_on_axis(orig_pt, u, snap)
                } else {
                    snap.snap_point(pointer)
                }
            }
        }
    } else {
        snap.snap_point(pointer)
    };

    let mut proposed = orig_pts.to_vec();
    proposed[i] = q;
    let mut fixed_mask = vec![false; n];
    fixed_mask[i] = true;
    let sol = solve_polygon_area_lock_with_prev(
        orig_pts,
        &proposed,
        prev_pts,
        &fixed_mask,
        vertex_locks,
        target_area,
        min_area,
    );
    if sol.exact && sol.pts.len() == n {
        return Ok(sol.pts);
    }

    // If no other vertex can contribute area change (e.g. only other non-fixed vertex is
    // axis-locked parallel to its own chord), gracefully fall back to gliding vertex `i`
    // along its exact iso-area rail instead of deadlocking!
    if sol
        .failure_reason
        .as_deref()
        .is_some_and(|r| r.contains("cannot change polygon area"))
        && let Ok(rail_pts) = try_iso_area_rail(snap)
    {
        return Ok(rail_pts);
    }

    Err(sol
        .failure_reason
        .unwrap_or_else(|| "Cannot maintain locked area".into()))
}

/// Shared midpoint-handle drag solver for `Tri` and `Poly`:
/// - **Normal mode (`!respect_vertex_lock`)**: translates edge `(i, j)` rigidly so the wall's
///   exact length `||B0 - A0||` is strictly preserved (whether area is locked or unlocked).
///   Under locked area, other unlocked/axis-locked vertices compensate via `solve_polygon_area_lock`;
///   if all other vertices are `Fixed`, the rigid side glides smoothly along its exact iso-area rail!
/// - **Shift mode (`respect_vertex_lock`)**: wall length is NOT forced constant; instead endpoints
///   `i` and `j` strictly conform to their vertex locks (`Fixed` stays pinned, `Axis*` glides along
///   its lock axis, `Unlocked` extends along its adjacent wall line when offsetting the wall parallel
///   to itself), with area-lock compensation on any other free vertices.
#[allow(clippy::too_many_arguments)]
fn drag_polygon_midpoint_constrained(
    orig_pts: &[Vec2],
    prev_pts: Option<&[Vec2]>,
    edge_i: usize,
    pointer: Vec2,
    locked: bool,
    target_area: f64,
    min_area: f64,
    snap: &mut dyn SnapProvider,
    vertex_locks: &[VertexLock],
    respect_vertex_lock: bool,
    invalid_msg: &str,
) -> Result<Vec<Vec2>, String> {
    let n = orig_pts.len();
    if n < 3 || edge_i >= n {
        return Err("Invalid edge index".into());
    }
    let i = edge_i;
    let j = (edge_i + 1) % n;
    let a0 = orig_pts[i];
    let b0 = orig_pts[j];
    let l0 = a0.dist(b0);
    if l0 <= 1e-6 {
        return Err(invalid_msg.into());
    }
    let m0 = Vec2::new((a0.x + b0.x) * 0.5, (a0.y + b0.y) * 0.5);
    let t_hat = Vec2::new((b0.x - a0.x) / l0, (b0.y - a0.y) / l0);
    let n_hat = Vec2::new(-t_hat.y, t_hat.x);
    let prev = orig_pts[(i + n - 1) % n];
    let next = orig_pts[(j + 1) % n];

    let s_orig = signed_polygon_area(orig_pts);
    let winding_sign = if s_orig >= 0.0 { 1.0 } else { -1.0 };
    let s_star = winding_sign * target_area;
    let s_def = s_star - s_orig;

    // -------------------------------------------------------------------------
    // 1. NORMAL MODE (!Shift): rigidly translate edge `(i, j)` preserving exact length `l0`!
    // -------------------------------------------------------------------------
    if !respect_vertex_lock {
        let try_rigid_iso_area_rail = |snap: &mut dyn SnapProvider| -> Result<Vec<Vec2>, String> {
            // Exact linear area gradient for rigid translation `A = a0 + Δ, B = b0 + Δ`:
            // `dS/dΔx = 0.5 * ((next.y - prev.y) + (b0.y - a0.y))`
            // `dS/dΔy = -0.5 * ((next.x - prev.x) + (b0.x - a0.x))`
            let gx = 0.5 * ((next.y - prev.y) + (b0.y - a0.y));
            let gy = -0.5 * ((next.x - prev.x) + (b0.x - a0.x));
            let g_norm2 = gx * gx + gy * gy;

            let m_snapped = if g_norm2 <= 1e-12 {
                // Parallelogram case: rigid edge translation causes zero area change!
                if s_def.abs() > AREA_EPS * 5.0 {
                    return Err("Cannot change locked area by translating this parallel side".into());
                }
                snap.snap_point(pointer)
            } else {
                let g_len = g_norm2.sqrt();
                let rail_dir = Vec2::new(-gy / g_len, gx / g_len);
                let rail_origin = Vec2::new(
                    m0.x + (s_def / g_norm2) * gx,
                    m0.y + (s_def / g_norm2) * gy,
                );
                let t = (pointer.x - rail_origin.x) * rail_dir.x
                    + (pointer.y - rail_origin.y) * rail_dir.y;
                let proj = Vec2::new(
                    rail_origin.x + t * rail_dir.x,
                    rail_origin.y + t * rail_dir.y,
                );
                snap.snap_on_line(proj, rail_origin, rail_dir.x, rail_dir.y)
            };

            let dx = m_snapped.x - m0.x;
            let dy = m_snapped.y - m0.y;
            let mut cand = orig_pts.to_vec();
            cand[i] = Vec2::new(a0.x + dx, a0.y + dy);
            cand[j] = Vec2::new(b0.x + dx, b0.y + dy);
            if cand.iter().all(|p| p.is_finite())
                && (signed_polygon_area(&cand) - s_star).abs() <= AREA_EPS * 5.0
                && polygon_area(&cand) >= min_area
                && polygon_is_simple(&cand)
            {
                Ok(cand)
            } else {
                Err(invalid_msg.into())
            }
        };

        if !locked {
            let m_target = snap.snap_point(pointer);
            let dx = m_target.x - m0.x;
            let dy = m_target.y - m0.y;
            let mut cand = orig_pts.to_vec();
            cand[i] = Vec2::new(a0.x + dx, a0.y + dy);
            cand[j] = Vec2::new(b0.x + dx, b0.y + dy);
            if polygon_is_simple(&cand) && polygon_area(&cand) >= min_area {
                return Ok(cand);
            }
            return Err(invalid_msg.into());
        }

        let all_others_fixed = (0..n).filter(|&k| k != i && k != j).all(|k| {
            vertex_locks.get(k).copied().unwrap_or(VertexLock::Unlocked) == VertexLock::Fixed
        });
        if all_others_fixed {
            return try_rigid_iso_area_rail(snap);
        }

        let m_target = snap.snap_point(pointer);
        let dx = m_target.x - m0.x;
        let dy = m_target.y - m0.y;
        let mut proposed = orig_pts.to_vec();
        proposed[i] = Vec2::new(a0.x + dx, a0.y + dy);
        proposed[j] = Vec2::new(b0.x + dx, b0.y + dy);
        let mut forced_moved = vec![false; n];
        forced_moved[i] = true;
        forced_moved[j] = true;
        let sol = solve_polygon_area_lock_with_prev(
            orig_pts,
            &proposed,
            prev_pts,
            &forced_moved,
            vertex_locks,
            target_area,
            min_area,
        );
        if sol.exact && sol.pts.len() == n {
            return Ok(sol.pts);
        }
        if sol
            .failure_reason
            .as_deref()
            .is_some_and(|r| r.contains("cannot change polygon area"))
            && let Ok(rail_pts) = try_rigid_iso_area_rail(snap)
        {
            return Ok(rail_pts);
        }
        return Err(sol
            .failure_reason
            .unwrap_or_else(|| "Cannot maintain locked area".into()));
    }

    // -------------------------------------------------------------------------
    // 2. SHIFT MODE (respect_vertex_lock == true): wall length adapts to endpoints' locks!
    // -------------------------------------------------------------------------
    let lock_i = vertex_locks.get(i).copied().unwrap_or(VertexLock::Unlocked);
    let lock_j = vertex_locks.get(j).copied().unwrap_or(VertexLock::Unlocked);

    // Both endpoints Free-locked (`Fixed`): wall stays strictly pinned!
    if lock_i == VertexLock::Fixed && lock_j == VertexLock::Fixed {
        if !locked || s_def.abs() <= AREA_EPS * 5.0 {
            return Ok(orig_pts.to_vec());
        }
        return Err("Both endpoints of this wall have a Free lock".into());
    }

    // Helper: move a single non-fixed endpoint `mov_idx` while `pin_idx` stays fixed at `orig_pts[pin_idx]`.
    let solve_one_pinned =
        |pin_idx: usize, mov_idx: usize, mov_lock: VertexLock, snap: &mut dyn SnapProvider| -> Result<Vec<Vec2>, String> {
            let p_pin = orig_pts[pin_idx];
            let p_mov0 = orig_pts[mov_idx];
            let mov_want = Vec2::new(2.0 * pointer.x - p_pin.x, 2.0 * pointer.y - p_pin.y);

            let p_mov = if let Some(u) = mov_lock.axis_unit() {
                // Midpoint moves along `(m0, u)` at half the rate of `p_mov`, so snapping `m`
                // onto `(m0, u)` guarantees `p_mov` lands strictly on `(p_mov0, u)`!
                let t_m = (pointer.x - m0.x) * u.x + (pointer.y - m0.y) * u.y;
                let m_proj = Vec2::new(m0.x + t_m * u.x, m0.y + t_m * u.y);
                let m_snap = snap.snap_on_line(m_proj, m0, u.x, u.y);
                let s = 2.0 * ((m_snap.x - m0.x) * u.x + (m_snap.y - m0.y) * u.y);
                Vec2::new(p_mov0.x + s * u.x, p_mov0.y + s * u.y)
            } else {
                // Unlocked endpoint: try snapping the midpoint target directly
                let m_snap = snap.snap_point(pointer);
                let cand_v = Vec2::new(2.0 * m_snap.x - p_pin.x, 2.0 * m_snap.y - p_pin.y);
                if cand_v.dist(p_pin) >= 0.10 {
                    cand_v
                } else {
                    mov_want
                }
            };

            if p_mov.dist(p_pin) < 0.10 {
                return Err(invalid_msg.into());
            }
            if !locked {
                let mut cand = orig_pts.to_vec();
                cand[mov_idx] = p_mov;
                if polygon_is_simple(&cand) && polygon_area(&cand) >= min_area {
                    return Ok(cand);
                }
                return Err(invalid_msg.into());
            }

            // Locked area: solve using other vertices, or fall back to single-vertex constrained drag
            // (which already handles iso-area rail when all other vertices are Fixed!).
            let mut proposed = orig_pts.to_vec();
            proposed[mov_idx] = p_mov;
            let mut forced_moved = vec![false; n];
            forced_moved[pin_idx] = true;
            forced_moved[mov_idx] = true;
            let sol = solve_polygon_area_lock_with_prev(
                orig_pts,
                &proposed,
                prev_pts,
                &forced_moved,
                vertex_locks,
                target_area,
                min_area,
            );
            if sol.exact && sol.pts.len() == n {
                return Ok(sol.pts);
            }
            drag_polygon_vertex_constrained(
                orig_pts,
                prev_pts,
                mov_idx,
                mov_want,
                true,
                target_area,
                min_area,
                snap,
                vertex_locks,
                true,
                invalid_msg,
            )
        };

    if lock_i == VertexLock::Fixed {
        return solve_one_pinned(i, j, lock_j, snap);
    }
    if lock_j == VertexLock::Fixed {
        return solve_one_pinned(j, i, lock_i, snap);
    }

    // Neither endpoint is Fixed: choose each endpoint's constraint direction!
    // Explicit axis locks ALWAYS take priority; Unlocked endpoints extend along their adjacent wall
    // (falling back to edge normal `n_hat` if the adjacent wall is collinear with edge `(i, j)`).
    let slide_dir = |v0: Vec2, adj: Vec2, lk: VertexLock| -> Vec2 {
        if let Some(u) = lk.axis_unit() {
            return u;
        }
        let d = v0.dist(adj);
        if d > 1e-6 {
            let adj_u = Vec2::new((v0.x - adj.x) / d, (v0.y - adj.y) / d);
            if (adj_u.x * n_hat.x + adj_u.y * n_hat.y).abs() > 0.08 {
                return adj_u;
            }
        }
        n_hat
    };

    let u_i = slide_dir(a0, prev, lock_i);
    let u_j = slide_dir(b0, next, lock_j);
    let dot_i = u_i.x * n_hat.x + u_i.y * n_hat.y;
    let dot_j = u_j.x * n_hat.x + u_j.y * n_hat.y;
    let axes_parallel = (u_i.x * u_j.y - u_i.y * u_j.x).abs() <= 1e-9;

    let (a_prop, b_prop) = if axes_parallel && dot_i.abs() <= 0.1 {
        // Both endpoints share the exact same shallow/tangential axis `u_i`: project directly
        // onto `u_i` (never reinterpreting a user custom angle as `t_hat`!).
        let raw_s = (pointer.x - m0.x) * u_i.x + (pointer.y - m0.y) * u_i.y;
        let proj = Vec2::new(m0.x + raw_s * u_i.x, m0.y + raw_s * u_i.y);
        let m_snap = snap.snap_on_line(proj, m0, u_i.x, u_i.y);
        let s = (m_snap.x - m0.x) * u_i.x + (m_snap.y - m0.y) * u_i.y;
        (
            Vec2::new(a0.x + s * u_i.x, a0.y + s * u_i.y),
            Vec2::new(b0.x + s * u_i.x, b0.y + s * u_i.y),
        )
    } else if dot_i.abs() <= 1e-9 && dot_j.abs() <= 1e-9 {
        // Both axis locks are strictly parallel to edge `(i, j)` -> slide along edge tangent `t_hat`.
        let raw_t = (pointer.x - m0.x) * t_hat.x + (pointer.y - m0.y) * t_hat.y;
        let proj = Vec2::new(m0.x + raw_t * t_hat.x, m0.y + raw_t * t_hat.y);
        let m_snap = snap.snap_on_line(proj, m0, t_hat.x, t_hat.y);
        let s = (m_snap.x - m0.x) * t_hat.x + (m_snap.y - m0.y) * t_hat.y;
        (
            Vec2::new(a0.x + s * t_hat.x, a0.y + s * t_hat.y),
            Vec2::new(b0.x + s * t_hat.x, b0.y + s * t_hat.y),
        )
    } else if dot_i.abs() <= 1e-9 {
        // Endpoint `i` is axis-locked along edge `(i, j)` and cannot leave the wall line; pin `i` & glide `j`
        return solve_one_pinned(i, j, lock_j, snap);
    } else if dot_j.abs() <= 1e-9 {
        // Endpoint `j` is axis-locked along edge `(i, j)` and cannot leave the wall line; pin `j` & glide `i`
        return solve_one_pinned(j, i, lock_i, snap);
    } else {
        // General parallel wall offset: offset wall by `d` along `n_hat`, intersecting each vertex's line!
        let raw_d = (pointer.x - m0.x) * n_hat.x + (pointer.y - m0.y) * n_hat.y;
        let d = snap.snap_along_axis(
            m0,
            n_hat,
            raw_d,
            l0 * 0.5,
            f64::NEG_INFINITY,
            f64::INFINITY,
        );
        let s_i = d / dot_i;
        let s_j = d / dot_j;
        (
            Vec2::new(a0.x + s_i * u_i.x, a0.y + s_i * u_i.y),
            Vec2::new(b0.x + s_j * u_j.x, b0.y + s_j * u_j.y),
        )
    };

    if a_prop.dist(b_prop) < 0.10 {
        return Err(invalid_msg.into());
    }

    let mut proposed = orig_pts.to_vec();
    proposed[i] = a_prop;
    proposed[j] = b_prop;

    if !locked {
        if polygon_is_simple(&proposed) && polygon_area(&proposed) >= min_area {
            return Ok(proposed);
        }
        return Err(invalid_msg.into());
    }

    let mut forced_moved = vec![false; n];
    forced_moved[i] = true;
    forced_moved[j] = true;
    let sol = solve_polygon_area_lock_with_prev(
        orig_pts,
        &proposed,
        prev_pts,
        &forced_moved,
        vertex_locks,
        target_area,
        min_area,
    );
    if sol.exact && sol.pts.len() == n {
        return Ok(sol.pts);
    }
    Err(sol.failure_reason.unwrap_or_else(|| {
        "Shift vertex constraints conflict with locked area — release Shift to glide freely".into()
    }))
}

// =============================================================================
// Glued L-Room & Rect Target-Area Solvers (Free-Wall First + Last-Resort Helper)
// =============================================================================

/// Adjust ONLY free (unglued) walls of an `L`-shaped room (`0=N, 1=InnerV, 2=InnerH, 3=E, 4=S, 5=W`)
/// to reach `target_area` without moving any glued wall (`(frozen_edges & (1 << e)) != 0`) orthogonally.
#[allow(clippy::too_many_arguments)]
fn scale_l_free_walls_to_area(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    leg_w: f64,
    leg_h: f64,
    rot: f64,
    target_area: f64,
    frozen_edges: u8,
) -> (ShapeGeometry, bool) {
    let pivot0 = Vec2::new(x + w * 0.5, y + h * 0.5);
    let (sin_r, cos_r) = rot.sin_cos();
    let u = Vec2::new(cos_r, sin_r);
    let v = Vec2::new(-sin_r, cos_r);
    let world_tl = rotate_pt(Vec2::new(x, y), pivot0, rot);

    let build_l = |walls: [f64; 6]| {
        let [no, mx, my, ea, so, we] = walls;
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
    let area_of = |walls: [f64; 6]| {
        let [no, mx, my, ea, so, we] = walls;
        (ea - we) * (so - no) - (ea - mx) * (my - no)
    };

    // walls = [0: no, 1: mx, 2: my, 3: ea, 4: so, 5: we]
    let mut walls = [0.0, leg_w, h - leg_h, w, h, 0.0];
    let mut clamped = [false; 6];
    for (c, slot) in clamped.iter_mut().enumerate() {
        if (frozen_edges & (1 << c)) != 0 {
            *slot = true;
        }
    }

    const PAIRS: [(usize, usize); 4] = [(5, 1), (1, 3), (0, 2), (2, 4)];

    for _ in 0..10 {
        let a0 = area_of(walls);
        let deficit = target_area - a0;
        if deficit.abs() <= AREA_EPS * 0.25 {
            break;
        }
        let [no, mx, my, ea, so, we] = walls;
        let raw_g = [
            -(mx - we),  // 0: ∂A/∂no
            my - no,     // 1: ∂A/∂mx
            -(ea - mx),  // 2: ∂A/∂my
            so - my,     // 3: ∂A/∂ea
            ea - we,     // 4: ∂A/∂so
            -(so - no),  // 5: ∂A/∂we
        ];
        let mut g = [0.0; 6];
        let mut b_lin = 0.0;
        for c in 0..6 {
            if !clamped[c] {
                g[c] = raw_g[c];
                b_lin += g[c] * g[c];
            }
        }
        if b_lin <= 1e-12 {
            break;
        }

        // Exact quadratic coefficients of A(walls + t * g) = a*t^2 + b*t + a0
        let mut wp = walls;
        let mut wm = walls;
        for c in 0..6 {
            wp[c] += g[c];
            wm[c] -= g[c];
        }
        let ap = area_of(wp);
        let am = area_of(wm);
        let b = 0.5 * (ap - am);
        let a = 0.5 * (ap + am) - a0;

        let sign_t = if deficit > 0.0 { 1.0 } else { -1.0 };
        let disc = b * b + 4.0 * a * deficit;
        let mut desired_abs_t = if disc >= 0.0 {
            let denom = b + disc.sqrt();
            if denom.abs() > 1e-14 {
                ((2.0 * deficit) / denom).abs()
            } else {
                (deficit / b_lin).abs()
            }
        } else if a.abs() > 1e-12 {
            // Move as far toward the parabola extremum as bounds allow
            (-b / (2.0 * a)).abs()
        } else {
            (deficit / b_lin).abs()
        };

        // Check all 4 MIN_DIM separation bounds `(lo, hi)` -> `walls[hi] - walls[lo] >= MIN_DIM`
        let mut hit_pair: Option<(usize, usize)> = None;
        for &(lo, hi) in &PAIRS {
            let rate = g[hi] - g[lo];
            if sign_t * rate < -1e-12 {
                let slack = (walls[hi] - walls[lo] - MIN_DIM).max(0.0);
                let lim = slack / (sign_t * rate).abs();
                if lim <= desired_abs_t + 1e-12 {
                    desired_abs_t = lim;
                    hit_pair = Some((lo, hi));
                }
            }
        }

        let t_step = sign_t * desired_abs_t;
        for c in 0..6 {
            walls[c] += t_step * g[c];
        }

        if let Some((lo, hi)) = hit_pair {
            let hi_pushing = !clamped[hi] && sign_t * g[hi] < -1e-12;
            let lo_pushing = !clamped[lo] && sign_t * g[lo] > 1e-12;
            if hi_pushing {
                clamped[hi] = true;
            }
            if lo_pushing {
                clamped[lo] = true;
            }
            if !hi_pushing && !lo_pushing {
                break;
            }
        } else {
            break;
        }
    }

    // Safety exact pass: if quadratic stopped short (e.g. negative discriminant without hitting a bound),
    // try exact single-wall compensation across any free wall!
    if (area_of(walls) - target_area).abs() > AREA_EPS {
        let [mut no, mut mx, mut my, mut ea, mut so, mut we] = walls;
        if let Ok(None) = solve_l_compensator(
            6, // no driven edge excluded; frozen_edges excludes all glued walls
            None,
            &mut we,
            &mut mx,
            &mut ea,
            &mut no,
            &mut my,
            &mut so,
            target_area,
            frozen_edges,
        ) {
            walls = [no, mx, my, ea, so, we];
        }
    }

    let ng = build_l(walls);
    let exact = ng.is_valid() && (ng.area() - target_area).abs() <= AREA_EPS;
    if ng.is_valid() {
        (ng, exact)
    } else {
        (
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation: rot,
            },
            false,
        )
    }
}

/// Adjust ONLY free (unglued) walls of a `Rect` (`0=N, 1=E, 2=S, 3=W`) to reach `target_area`
/// without moving any glued wall orthogonally.
fn scale_rect_free_walls_to_area(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rot: f64,
    target_area: f64,
    frozen_edges: u8,
) -> (ShapeGeometry, bool) {
    let pivot0 = Vec2::new(x + w * 0.5, y + h * 0.5);
    let (sin_r, cos_r) = rot.sin_cos();
    let u = Vec2::new(cos_r, sin_r);
    let v = Vec2::new(-sin_r, cos_r);
    let world_tl = rotate_pt(Vec2::new(x, y), pivot0, rot);

    let build_rect = |walls: [f64; 4]| {
        let [no, ea, so, we] = walls;
        let nw = ea - we;
        let nh = so - no;
        let cx_l = (we + ea) * 0.5;
        let cy_l = (no + so) * 0.5;
        let pivot1 = Vec2::new(
            world_tl.x + u.x * cx_l + v.x * cy_l,
            world_tl.y + u.y * cx_l + v.y * cy_l,
        );
        ShapeGeometry::Rect {
            x: pivot1.x - nw * 0.5,
            y: pivot1.y - nh * 0.5,
            w: nw,
            h: nh,
            rotation: rot,
        }
    };
    let area_of = |walls: [f64; 4]| (walls[1] - walls[3]) * (walls[2] - walls[0]);

    // walls = [0: no, 1: ea, 2: so, 3: we]
    let mut walls = [0.0, w, h, 0.0];
    let mut clamped = [false; 4];
    for (c, slot) in clamped.iter_mut().enumerate() {
        if (frozen_edges & (1 << c)) != 0 {
            *slot = true;
        }
    }
    const PAIRS: [(usize, usize); 2] = [(3, 1), (0, 2)];

    for _ in 0..6 {
        let a0 = area_of(walls);
        let deficit = target_area - a0;
        if deficit.abs() <= AREA_EPS * 0.25 {
            break;
        }
        let [no, ea, so, we] = walls;
        let raw_g = [-(ea - we), so - no, ea - we, -(so - no)];
        let mut g = [0.0; 4];
        let mut b_lin = 0.0;
        for c in 0..4 {
            if !clamped[c] {
                g[c] = raw_g[c];
                b_lin += g[c] * g[c];
            }
        }
        if b_lin <= 1e-12 {
            break;
        }

        let mut wp = walls;
        let mut wm = walls;
        for c in 0..4 {
            wp[c] += g[c];
            wm[c] -= g[c];
        }
        let ap = area_of(wp);
        let am = area_of(wm);
        let b = 0.5 * (ap - am);
        let a = 0.5 * (ap + am) - a0;
        let sign_t = if deficit > 0.0 { 1.0 } else { -1.0 };
        let disc = b * b + 4.0 * a * deficit;
        let mut desired_abs_t = if disc >= 0.0 {
            let denom = b + disc.sqrt();
            if denom.abs() > 1e-14 {
                ((2.0 * deficit) / denom).abs()
            } else {
                (deficit / b_lin).abs()
            }
        } else if a.abs() > 1e-12 {
            (-b / (2.0 * a)).abs()
        } else {
            (deficit / b_lin).abs()
        };

        let mut hit_pair: Option<(usize, usize)> = None;
        for &(lo, hi) in &PAIRS {
            let rate = g[hi] - g[lo];
            if sign_t * rate < -1e-12 {
                let slack = (walls[hi] - walls[lo] - MIN_DIM).max(0.0);
                let lim = slack / (sign_t * rate).abs();
                if lim <= desired_abs_t + 1e-12 {
                    desired_abs_t = lim;
                    hit_pair = Some((lo, hi));
                }
            }
        }

        let t_step = sign_t * desired_abs_t;
        for c in 0..4 {
            walls[c] += t_step * g[c];
        }

        if let Some((lo, hi)) = hit_pair {
            let hi_pushing = !clamped[hi] && sign_t * g[hi] < -1e-12;
            let lo_pushing = !clamped[lo] && sign_t * g[lo] > 1e-12;
            if hi_pushing {
                clamped[hi] = true;
            }
            if lo_pushing {
                clamped[lo] = true;
            }
            if !hi_pushing && !lo_pushing {
                break;
            }
        } else {
            break;
        }
    }

    let ng = build_rect(walls);
    let exact = ng.is_valid() && (ng.area() - target_area).abs() <= AREA_EPS;
    if ng.is_valid() {
        (ng, exact)
    } else {
        (
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation: rot,
            },
            false,
        )
    }
}

/// Last-resort helper for `set_area_target`: move ONLY wall `edge_index` orthogonally on a `Rect`
/// or `L` to hit exact `target_area`. Returns `Some((new_geom, new_wall_midpoint, abs_ortho_shift))`.
pub fn solve_single_wall_to_area(
    geom: &ShapeGeometry,
    edge_index: usize,
    target_area: f64,
) -> Option<(ShapeGeometry, Vec2, f64)> {
    if !target_area.is_finite() || target_area <= 0.0 {
        return None;
    }
    let old_edge = geom.wall_edge(edge_index)?;
    let (new_geom, exact) = match geom {
        ShapeGeometry::Rect {
            x,
            y,
            w,
            h,
            rotation,
        } if edge_index < 4 => {
            let freeze_others = 0b1111u8 & !(1u8 << edge_index);
            scale_rect_free_walls_to_area(*x, *y, *w, *h, *rotation, target_area, freeze_others)
        }
        ShapeGeometry::L {
            x,
            y,
            w,
            h,
            leg_w,
            leg_h,
            rotation,
        } if edge_index < 6 => {
            let freeze_others = 0b11_1111u8 & !(1u8 << edge_index);
            scale_l_free_walls_to_area(
                *x,
                *y,
                *w,
                *h,
                *leg_w,
                *leg_h,
                *rotation,
                target_area,
                freeze_others,
            )
        }
        _ => return None,
    };
    if !exact || !new_geom.is_valid() {
        return None;
    }
    let new_edge = new_geom.wall_edge(edge_index)?;
    let new_mid = Vec2::new(
        (new_edge.0.x + new_edge.1.x) * 0.5,
        (new_edge.0.y + new_edge.1.y) * 0.5,
    );
    let old_len = old_edge.0.dist(old_edge.1);
    if old_len <= 1e-9 {
        return None;
    }
    let nx = -(old_edge.1.y - old_edge.0.y) / old_len;
    let ny = (old_edge.1.x - old_edge.0.x) / old_len;
    let disp = ((new_mid.x - old_edge.0.x) * nx + (new_mid.y - old_edge.0.y) * ny).abs();
    Some((new_geom, new_mid, disp))
}

/// Last-resort Pass 2 helper for glued `Poly` and `Tri` rooms during `set_area_target`:
/// Moves ONLY wall `edge_index = (i -> j)` orthogonally to hit exact `target_area`.
/// - **Hard invariant:** Any MANUALLY locked endpoint (`vertex_locks_manual[vi] == true`) whose
///   lock forbids moving off the edge plane (`Fixed`, or an axis parallel to the edge) 100% stays
///   locked (`return None`).
/// - Automatically-set locks (`vertex_locks_manual[vi] == false`) may be overwritten to slide
///   endpoints along their adjacent edges and push the wall cleanly!
pub fn solve_poly_or_tri_single_wall_to_area(
    geom: &ShapeGeometry,
    edge_index: usize,
    target_area: f64,
    vertex_locks: &[VertexLock],
    vertex_locks_manual: &[bool],
) -> Option<(ShapeGeometry, Vec2, f64)> {
    if !target_area.is_finite() || target_area <= 0.0 {
        return None;
    }
    let (pts, min_area, is_tri) = match geom {
        ShapeGeometry::Poly { pts } => (pts.clone(), MIN_POLY_AREA, false),
        ShapeGeometry::Tri { v } => (v.to_vec(), 0.05, true),
        _ => return None,
    };
    let n = pts.len();
    if n < 3 || edge_index >= n || target_area < min_area {
        return None;
    }
    let i = edge_index;
    let j = (i + 1) % n;
    let prev = (i + n - 1) % n;
    let next = (j + 1) % n;
    let a = pts[i];
    let b = pts[j];
    let elen = a.dist(b);
    if elen <= 1e-6 {
        return None;
    }
    let e_dir = Vec2::new((b.x - a.x) / elen, (b.y - a.y) / elen);
    let n_vec = Vec2::new(-e_dir.y, e_dir.x);

    // Compute per-unit-normal-shift motion vector for endpoint `vi` (neighbor `adj_other`).
    let endpoint_rate = |vi: usize, adj_other: Vec2| -> Option<Vec2> {
        let is_manual = vertex_locks_manual.get(vi).copied().unwrap_or(false);
        if is_manual {
            let lock = vertex_locks.get(vi).copied().unwrap_or(VertexLock::Unlocked);
            match lock {
                VertexLock::Fixed => return None,
                VertexLock::Unlocked => {}
                _ => {
                    let u = lock.axis_unit()?;
                    let denom = u.x * n_vec.x + u.y * n_vec.y;
                    if denom.abs() <= 0.15 {
                        // Manual axis lock is parallel to the glued wall -> cannot move off plane!
                        return None;
                    }
                    return Some(Vec2::new(u.x / denom, u.y / denom));
                }
            }
        }
        // Auto lock or manual Unlocked: slide cleanly along adjacent edge when non-parallel!
        let cur = pts[vi];
        let adj = Vec2::new(cur.x - adj_other.x, cur.y - adj_other.y);
        let alen = adj.x.hypot(adj.y);
        if alen > 1e-6 {
            let adir = Vec2::new(adj.x / alen, adj.y / alen);
            let denom = adir.x * n_vec.x + adir.y * n_vec.y;
            if denom.abs() > 0.15 {
                return Some(Vec2::new(adir.x / denom, adir.y / denom));
            }
        }
        Some(n_vec)
    };

    let rate_i = endpoint_rate(i, pts[prev])?;
    let rate_j = endpoint_rate(j, pts[next])?;

    let eval_pts = |delta: f64| -> Vec<Vec2> {
        let mut p = pts.clone();
        p[i] = Vec2::new(pts[i].x + rate_i.x * delta, pts[i].y + rate_i.y * delta);
        p[j] = Vec2::new(pts[j].x + rate_j.x * delta, pts[j].y + rate_j.y * delta);
        p
    };

    let s0 = signed_polygon_area(&pts);
    let winding_sign = if s0 >= 0.0 { 1.0 } else { -1.0 };
    let s_star = winding_sign * target_area;
    let deficit = s_star - s0;

    let sp = signed_polygon_area(&eval_pts(1.0));
    let sm = signed_polygon_area(&eval_pts(-1.0));
    let b_coef = 0.5 * (sp - sm);
    let a_coef = 0.5 * (sp + sm) - s0;

    let mut roots: Vec<f64> = Vec::with_capacity(2);
    if a_coef.abs() <= 1e-12 {
        if b_coef.abs() > 1e-12 {
            roots.push(deficit / b_coef);
        }
    } else {
        let disc = b_coef * b_coef + 4.0 * a_coef * deficit;
        if disc >= 0.0 {
            let sq = disc.sqrt();
            roots.push((-b_coef + sq) / (2.0 * a_coef));
            roots.push((-b_coef - sq) / (2.0 * a_coef));
        }
    }
    roots.sort_by(|x, y| x.abs().total_cmp(&y.abs()));

    for delta in roots {
        if !delta.is_finite() {
            continue;
        }
        let cand = eval_pts(delta);
        if !cand.iter().all(|p| p.is_finite()) {
            continue;
        }
        let sc = signed_polygon_area(&cand);
        if sc * winding_sign < min_area || (sc - s_star).abs() > AREA_EPS * 5.0 {
            continue;
        }
        if !polygon_is_simple(&cand)
            || cand[i].dist(cand[j]) < 0.05
            || cand[i].dist(cand[prev]) < 0.05
            || cand[j].dist(cand[next]) < 0.05
        {
            continue;
        }
        let next_geom = if is_tri {
            ShapeGeometry::Tri {
                v: [cand[0], cand[1], cand[2]],
            }
        } else {
            ShapeGeometry::Poly { pts: cand.clone() }
        };
        if !next_geom.is_valid() {
            continue;
        }
        let mid = Vec2::new((cand[i].x + cand[j].x) * 0.5, (cand[i].y + cand[j].y) * 0.5);
        return Some((next_geom, mid, delta.abs()));
    }
    None
}
