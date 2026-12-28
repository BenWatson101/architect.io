//! Pure shape geometry engine implementing INV1 (area-lock fidelity),
//! INV6 (shape-generic resize pipeline), room rotation with 45° snapping,
//! free-draw simple-polygon validation, and exact per-shape collision/hit testing.

use crate::model::{BBox, ShapeGeometry, ShapeKind, SymbolKind, Vec2};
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

/// Compute a crisp architectural leader polyline `(start, optional_elbow, tip)` in 2D screen or sheet units.
/// Uses a horizontal shoulder next to the text label when the tip is laterally clear of the text box.
pub fn compute_leader_elbow(
    text_center: (f64, f64),
    text_half_w: f64,
    tip: (f64, f64),
    shoulder_len: f64,
    gap: f64,
) -> LeaderPolyline {
    let dx = tip.0 - text_center.0;
    let dir = if dx >= 0.0 { 1.0 } else { -1.0 };
    let start_x = text_center.0 + dir * (text_half_w + gap);
    let elbow_x = start_x + dir * shoulder_len;
    if dx.abs() >= text_half_w + gap + shoulder_len * 0.65 {
        ((start_x, text_center.1), Some((elbow_x, text_center.1)), tip)
    } else {
        // Tip sits almost directly above or below text: exit cleanly from top/bottom center.
        let dy = tip.1 - text_center.1;
        let v_dir = if dy >= 0.0 { 1.0 } else { -1.0 };
        let start_y = text_center.1 + v_dir * (gap + 7.0);
        ((text_center.0, start_y), None, tip)
    }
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

/// Guaranteed interior label anchor for arbitrary (including concave) simple polygons.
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

    // 1. Area-weighted centroid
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
        let centroid = Vec2::new(cx / (3.0 * a2), cy / (3.0 * a2));
        if point_in_polygon(centroid, pts) {
            return centroid;
        }
    }

    // 2. Concave fallback: widest horizontal interior chord across 11 scanlines.
    let mut min_y = pts[0].y;
    let mut max_y = pts[0].y;
    for p in &pts[1..] {
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    let mut best_span = -1.0_f64;
    let mut best_pt = pts[0];
    let samples = 11;
    for s in 1..=samples {
        let y = min_y + (max_y - min_y) * (s as f64 / (samples + 1) as f64);
        let mut xs = Vec::new();
        for i in 0..n {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            if (a.y <= y && b.y > y) || (b.y <= y && a.y > y) {
                let t = (y - a.y) / (b.y - a.y);
                xs.push(a.x + t * (b.x - a.x));
            }
        }
        xs.sort_by(|u, v| u.total_cmp(v));
        for pair in xs.as_chunks::<2>().0 {
            let span = pair[1] - pair[0];
            if span > best_span {
                best_span = span;
                best_pt = Vec2::new((pair[0] + pair[1]) * 0.5, y);
            }
        }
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
                vec![
                    Handle {
                        id: HandleId::E,
                        pos: r(x + w, y + h - leg_h * 0.5),
                        dir: HandleDir::EW,
                        rejected: false,
                    },
                    Handle {
                        id: HandleId::S,
                        pos: r(x + w * 0.5, y + h),
                        dir: HandleDir::NS,
                        rejected: false,
                    },
                    Handle {
                        id: HandleId::InnerNotch,
                        pos: r(x + leg_w, y + h - leg_h),
                        dir: HandleDir::Move,
                        rejected: false,
                    },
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
            } if rotation.abs() > 1e-12 => {
                // World-space oriented resize with full CAD snapping along the rotated axes
                // (INV1: snap DRIVEN dimension first, then invert compensator without snapping).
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
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                let (x, y, w, h, rot) = (*x, *y, *w, *h, *rotation);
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
                        let sx = snap.snap_scalar(pointer.x, Axis::X, y + h * 0.5);
                        let (nx, nw) = if handle == HandleId::E {
                            (x, (sx - x).max(MIN_DIM))
                        } else {
                            let nw = (x + w - sx).max(MIN_DIM);
                            (x + w - nw, nw)
                        };
                        let (nh, drift) = if locked { compensate(nw) } else { (h, None) };
                        DragResult {
                            geometry: ShapeGeometry::Rect {
                                x: nx,
                                y,
                                w: nw,
                                h: nh,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::N | HandleId::S => {
                        let sy = snap.snap_scalar(pointer.y, Axis::Y, x + w * 0.5);
                        let (ny, nh) = if handle == HandleId::S {
                            (y, (sy - y).max(MIN_DIM))
                        } else {
                            let nh = (y + h - sy).max(MIN_DIM);
                            (y + h - nh, nh)
                        };
                        let (nw, drift) = if locked { compensate(nh) } else { (w, None) };
                        DragResult {
                            geometry: ShapeGeometry::Rect {
                                x,
                                y: ny,
                                w: nw,
                                h: nh,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::NE | HandleId::NW | HandleId::SE | HandleId::SW => {
                        let dominant_x = (pointer.x - p0.x).abs() >= (pointer.y - p0.y).abs();
                        let fixed_x = if matches!(handle, HandleId::NW | HandleId::SW) {
                            x + w
                        } else {
                            x
                        };
                        let fixed_y = if matches!(handle, HandleId::NW | HandleId::NE) {
                            y + h
                        } else {
                            y
                        };
                        let mut px = pointer.x;
                        let mut py = pointer.y;
                        if dominant_x {
                            px = snap.snap_scalar(px, Axis::X, py);
                        } else {
                            py = snap.snap_scalar(py, Axis::Y, px);
                        }
                        let mut nw = (px - fixed_x).abs().max(MIN_DIM);
                        let mut nh = (py - fixed_y).abs().max(MIN_DIM);
                        let mut drift = None;
                        if locked {
                            if dominant_x {
                                let (c, d) = compensate(nw);
                                nh = c;
                                drift = d;
                            } else {
                                let (c, d) = compensate(nh);
                                nw = c;
                                drift = d;
                            }
                        }
                        let nx = if px >= fixed_x { fixed_x } else { fixed_x - nw };
                        let ny = if py >= fixed_y { fixed_y } else { fixed_y - nh };
                        DragResult {
                            geometry: ShapeGeometry::Rect {
                                x: nx,
                                y: ny,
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
            } if rotation.abs() > 1e-12 => {
                // World-space oriented resize for rotated L-shapes with full snapping (INV1 + INV2).
                let (x, y, w, h, leg_w, leg_h, rot) = (*x, *y, *w, *h, *leg_w, *leg_h, *rotation);
                let pivot0 = Vec2::new(x + w * 0.5, y + h * 0.5);
                let (sin_r, cos_r) = rot.sin_cos();
                let u = Vec2::new(cos_r, sin_r);
                let v = Vec2::new(-sin_r, cos_r);
                let world_tl = rotate_pt(Vec2::new(x, y), pivot0, rot);
                let dot = |a: Vec2, b: Vec2| a.x * b.x + a.y * b.y;
                let sub = |a: Vec2, b: Vec2| Vec2::new(a.x - b.x, a.y - b.y);
                let min_w = leg_w + MIN_DIM;
                let min_h = leg_h + MIN_DIM;

                match handle {
                    HandleId::E => {
                        let origin = Vec2::new(
                            world_tl.x + v.x * (h - leg_h * 0.5),
                            world_tl.y + v.y * (h - leg_h * 0.5),
                        );
                        let raw_w = dot(sub(pointer, origin), u);
                        let nw = snap
                            .snap_along_axis(origin, u, raw_w, leg_h * 0.5, min_w, f64::INFINITY)
                            .max(min_w);
                        let mut nh = h;
                        let mut drift = None;
                        if locked {
                            let c = leg_h + (target_area - nw * leg_h) / leg_w;
                            if c < min_h {
                                nh = min_h;
                                drift = Some(l_area(nw, nh, leg_w, leg_h));
                            } else {
                                nh = c;
                            }
                        }
                        let pivot1 = Vec2::new(
                            world_tl.x + u.x * (nw * 0.5) + v.x * (nh * 0.5),
                            world_tl.y + u.y * (nw * 0.5) + v.y * (nh * 0.5),
                        );
                        DragResult {
                            geometry: ShapeGeometry::L {
                                x: pivot1.x - nw * 0.5,
                                y: pivot1.y - nh * 0.5,
                                w: nw,
                                h: nh,
                                leg_w,
                                leg_h,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::S => {
                        let origin = Vec2::new(
                            world_tl.x + u.x * (w * 0.5),
                            world_tl.y + u.y * (w * 0.5),
                        );
                        let raw_h = dot(sub(pointer, origin), v);
                        let nh = snap
                            .snap_along_axis(origin, v, raw_h, w * 0.5, min_h, f64::INFINITY)
                            .max(min_h);
                        let mut nw = w;
                        let mut drift = None;
                        if locked {
                            let c = leg_w + (target_area - leg_w * nh) / leg_h;
                            if c < min_w {
                                nw = min_w;
                                drift = Some(l_area(nw, nh, leg_w, leg_h));
                            } else {
                                nw = c;
                            }
                        }
                        let pivot1 = Vec2::new(
                            world_tl.x + u.x * (nw * 0.5) + v.x * (nh * 0.5),
                            world_tl.y + u.y * (nw * 0.5) + v.y * (nh * 0.5),
                        );
                        DragResult {
                            geometry: ShapeGeometry::L {
                                x: pivot1.x - nw * 0.5,
                                y: pivot1.y - nh * 0.5,
                                w: nw,
                                h: nh,
                                leg_w,
                                leg_h,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::InnerNotch => {
                        let max_leg_w = (w - MIN_DIM).max(MIN_DIM);
                        let max_leg_h = (h - MIN_DIM).max(MIN_DIM);
                        let world_bl = Vec2::new(world_tl.x + v.x * h, world_tl.y + v.y * h);
                        let neg_v = Vec2::new(-v.x, -v.y);
                        let raw_leg_w = dot(sub(pointer, world_tl), u);
                        let raw_leg_h = dot(sub(pointer, world_bl), neg_v);
                        let n_leg_w;
                        let n_leg_h;
                        let mut drift = None;

                        if !locked {
                            let q = snap.snap_point(pointer);
                            n_leg_w = dot(sub(q, world_tl), u).clamp(MIN_DIM, max_leg_w);
                            n_leg_h = dot(sub(q, world_bl), neg_v).clamp(MIN_DIM, max_leg_h);
                        } else {
                            let dominant_x =
                                dot(sub(pointer, p0), u).abs() >= dot(sub(pointer, p0), v).abs();
                            if dominant_x {
                                let orig_x = Vec2::new(
                                    world_tl.x + v.x * ((h - leg_h) * 0.5),
                                    world_tl.y + v.y * ((h - leg_h) * 0.5),
                                );
                                n_leg_w = snap
                                    .snap_along_axis(
                                        orig_x,
                                        u,
                                        raw_leg_w,
                                        (h - leg_h) * 0.5,
                                        MIN_DIM,
                                        max_leg_w,
                                    )
                                    .clamp(MIN_DIM, max_leg_w);
                                let c = (target_area - n_leg_w * h) / (w - n_leg_w);
                                if c < MIN_DIM {
                                    n_leg_h = MIN_DIM;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else if c > max_leg_h {
                                    n_leg_h = max_leg_h;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else {
                                    n_leg_h = c;
                                }
                            } else {
                                let orig_y = Vec2::new(
                                    world_bl.x + u.x * (leg_w + (w - leg_w) * 0.5),
                                    world_bl.y + u.y * (leg_w + (w - leg_w) * 0.5),
                                );
                                n_leg_h = snap
                                    .snap_along_axis(
                                        orig_y,
                                        neg_v,
                                        raw_leg_h,
                                        (w - leg_w) * 0.5,
                                        MIN_DIM,
                                        max_leg_h,
                                    )
                                    .clamp(MIN_DIM, max_leg_h);
                                let c = (target_area - n_leg_h * w) / (h - n_leg_h);
                                if c < MIN_DIM {
                                    n_leg_w = MIN_DIM;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else if c > max_leg_w {
                                    n_leg_w = max_leg_w;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else {
                                    n_leg_w = c;
                                }
                            }
                        }

                        DragResult {
                            geometry: ShapeGeometry::L {
                                x,
                                y,
                                w,
                                h,
                                leg_w: n_leg_w,
                                leg_h: n_leg_h,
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
                let min_w = leg_w + MIN_DIM;
                let min_h = leg_h + MIN_DIM;
                match handle {
                    HandleId::E => {
                        let sx = snap.snap_scalar(pointer.x, Axis::X, y + h - leg_h * 0.5);
                        let nw = (sx - x).max(min_w);
                        let mut nh = h;
                        let mut drift = None;
                        if locked {
                            let c = leg_h + (target_area - nw * leg_h) / leg_w;
                            if c < min_h {
                                nh = min_h;
                                drift = Some(l_area(nw, nh, leg_w, leg_h));
                            } else {
                                nh = c;
                            }
                        }
                        DragResult {
                            geometry: ShapeGeometry::L {
                                x,
                                y,
                                w: nw,
                                h: nh,
                                leg_w,
                                leg_h,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::S => {
                        let sy = snap.snap_scalar(pointer.y, Axis::Y, x + w * 0.5);
                        let nh = (sy - y).max(min_h);
                        let mut nw = w;
                        let mut drift = None;
                        if locked {
                            let c = leg_w + (target_area - leg_w * nh) / leg_h;
                            if c < min_w {
                                nw = min_w;
                                drift = Some(l_area(nw, nh, leg_w, leg_h));
                            } else {
                                nw = c;
                            }
                        }
                        DragResult {
                            geometry: ShapeGeometry::L {
                                x,
                                y,
                                w: nw,
                                h: nh,
                                leg_w,
                                leg_h,
                                rotation: rot,
                            },
                            drift,
                            rejected: false,
                        }
                    }
                    HandleId::InnerNotch => {
                        let max_leg_w = (w - MIN_DIM).max(MIN_DIM);
                        let max_leg_h = (h - MIN_DIM).max(MIN_DIM);
                        let n_leg_w;
                        let n_leg_h;
                        let mut drift = None;

                        if !locked {
                            let q = snap.snap_point(pointer);
                            n_leg_w = (q.x - x).clamp(MIN_DIM, max_leg_w);
                            n_leg_h = (y + h - q.y).clamp(MIN_DIM, max_leg_h);
                        } else {
                            let dominant_x = (pointer.x - p0.x).abs() >= (pointer.y - p0.y).abs();
                            if dominant_x {
                                let sx = snap.snap_scalar(pointer.x, Axis::X, y + h - leg_h);
                                n_leg_w = (sx - x).clamp(MIN_DIM, max_leg_w);
                                let c = (target_area - n_leg_w * h) / (w - n_leg_w);
                                if c < MIN_DIM {
                                    n_leg_h = MIN_DIM;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else if c > max_leg_h {
                                    n_leg_h = max_leg_h;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else {
                                    n_leg_h = c;
                                }
                            } else {
                                let sy = snap.snap_scalar(pointer.y, Axis::Y, x + leg_w);
                                n_leg_h = (y + h - sy).clamp(MIN_DIM, max_leg_h);
                                let c = (target_area - n_leg_h * w) / (h - n_leg_h);
                                if c < MIN_DIM {
                                    n_leg_w = MIN_DIM;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else if c > max_leg_w {
                                    n_leg_w = max_leg_w;
                                    drift = Some(l_area(w, h, n_leg_w, n_leg_h));
                                } else {
                                    n_leg_w = c;
                                }
                            }
                        }

                        DragResult {
                            geometry: ShapeGeometry::L {
                                x,
                                y,
                                w,
                                h,
                                leg_w: n_leg_w,
                                leg_h: n_leg_h,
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
            ShapeKind::Tri => {
                let bb = BBox::from_points(start, end);
                ShapeGeometry::Tri {
                    v: [
                        Vec2::new(bb.x, bb.y),
                        Vec2::new(bb.x + bb.w, bb.y),
                        Vec2::new(bb.x, bb.y + bb.h),
                    ],
                }
            }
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
