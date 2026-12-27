//! Pure shape geometry engine implementing INV1 (area-lock fidelity),
//! INV6 (shape-generic resize pipeline), and exact per-shape hit testing.

use crate::model::{BBox, ShapeGeometry, ShapeKind, Vec2};
use crate::units::{format_length, UnitSystem};

/// Minimum non-degenerate dimension for room sides, circle radius, and L arms/notches (meters).
pub const MIN_DIM: f64 = 0.5;
/// Exactness tolerance for area-lock comparisons (m²).
pub const AREA_EPS: f64 = 1e-6;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleDir {
    EW,
    NS,
    NWSE,
    NESW,
    Move,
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
    /// True when the handle cannot move under lock (e.g. circle radius).
    pub rejected: bool,
}

/// Abstract snapping interface passed into the shape-generic drag pipeline (INV2).
pub trait SnapProvider {
    fn snap_point(&mut self, p: Vec2) -> Vec2;
    fn snap_scalar(&mut self, val: f64, axis: Axis, other_coord: f64) -> f64;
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
    fn snap_radius(&mut self, r: f64, _center: Vec2) -> f64 {
        r
    }
    fn snap_on_line(&mut self, projected: Vec2, _origin: Vec2, _dir_x: f64, _dir_y: f64) -> Vec2 {
        projected
    }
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

fn dist_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-12 {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    p.dist(Vec2::new(a.x + t * abx, a.y + t * aby))
}

fn point_in_triangle(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> bool {
    let sign = |p1: Vec2, p2: Vec2, p3: Vec2| (p1.x - p3.x) * (p2.y - p3.y) - (p2.x - p3.x) * (p1.y - p3.y);
    let d1 = sign(p, a, b);
    let d2 = sign(p, b, c);
    let d3 = sign(p, c, a);
    let has_neg = (d1 < -1e-9) || (d2 < -1e-9) || (d3 < -1e-9);
    let has_pos = (d1 > 1e-9) || (d2 > 1e-9) || (d3 > 1e-9);
    !(has_neg && has_pos)
}

impl ShapeGeometry {
    pub fn kind(&self) -> ShapeKind {
        match self {
            ShapeGeometry::Rect { .. } => ShapeKind::Rect,
            ShapeGeometry::Circle { .. } => ShapeKind::Circle,
            ShapeGeometry::Tri { .. } => ShapeKind::Tri,
            ShapeGeometry::L { .. } => ShapeKind::L,
        }
    }

    pub fn area(&self) -> f64 {
        match *self {
            ShapeGeometry::Rect { w, h, .. } => (w * h).abs(),
            ShapeGeometry::Circle { r, .. } => std::f64::consts::PI * r * r,
            ShapeGeometry::Tri { v } => {
                let [a, b, c] = v;
                ((b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y)).abs() * 0.5
            }
            ShapeGeometry::L {
                w, h, leg_w, leg_h, ..
            } => l_area(w, h, leg_w, leg_h).abs(),
        }
    }

    pub fn bbox(&self) -> BBox {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } | ShapeGeometry::L { x, y, w, h, .. } => {
                BBox { x, y, w, h }
            }
            ShapeGeometry::Circle { cx, cy, r } => BBox {
                x: cx - r,
                y: cy - r,
                w: 2.0 * r,
                h: 2.0 * r,
            },
            ShapeGeometry::Tri { v } => {
                let x0 = v[0].x.min(v[1].x).min(v[2].x);
                let x1 = v[0].x.max(v[1].x).max(v[2].x);
                let y0 = v[0].y.min(v[1].y).min(v[2].y);
                let y1 = v[0].y.max(v[1].y).max(v[2].y);
                BBox {
                    x: x0,
                    y: y0,
                    w: x1 - x0,
                    h: y1 - y0,
                }
            }
        }
    }

    /// Interior label anchor. For L-shapes, uses polygon centroid when inside the filled L,
    /// otherwise falls back to the left vertical arm centre so labels never float in the notch.
    pub fn center(&self) -> Vec2 {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => Vec2::new(x + w * 0.5, y + h * 0.5),
            ShapeGeometry::Circle { cx, cy, .. } => Vec2::new(cx, cy),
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
            } => {
                // Place label anchor centered inside the larger solid arm so text never
                // straddles the inner notch corner.
                let left_arm_area = leg_w * h;
                let bottom_arm_area = w * leg_h;
                if bottom_arm_area >= left_arm_area {
                    Vec2::new(x + w * 0.5, y + h - leg_h * 0.5)
                } else {
                    Vec2::new(x + leg_w * 0.5, y + h * 0.5)
                }
            }
        }
    }

    /// Snap vertex points for this shape.
    pub fn points(&self) -> Vec<Vec2> {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => vec![
                Vec2::new(x, y),
                Vec2::new(x + w, y),
                Vec2::new(x + w, y + h),
                Vec2::new(x, y + h),
            ],
            ShapeGeometry::Circle { cx, cy, r } => vec![
                Vec2::new(cx, cy),
                Vec2::new(cx + r, cy),
                Vec2::new(cx - r, cy),
                Vec2::new(cx, cy + r),
                Vec2::new(cx, cy - r),
            ],
            ShapeGeometry::Tri { v } => v.to_vec(),
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
            } => l_outline(x, y, w, h, leg_w, leg_h).to_vec(),
        }
    }

    /// Snap edge midpoints for this shape.
    pub fn midpoints(&self) -> Vec<Vec2> {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => vec![
                Vec2::new(x + w * 0.5, y),
                Vec2::new(x + w, y + h * 0.5),
                Vec2::new(x + w * 0.5, y + h),
                Vec2::new(x, y + h * 0.5),
            ],
            ShapeGeometry::Circle { .. } => Vec::new(),
            ShapeGeometry::Tri { v } => vec![
                Vec2::new((v[0].x + v[1].x) * 0.5, (v[0].y + v[1].y) * 0.5),
                Vec2::new((v[1].x + v[2].x) * 0.5, (v[1].y + v[2].y) * 0.5),
                Vec2::new((v[2].x + v[0].x) * 0.5, (v[2].y + v[0].y) * 0.5),
            ],
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
            } => {
                let pts = l_outline(x, y, w, h, leg_w, leg_h);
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
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => Some(vec![
                Vec2::new(x, y),
                Vec2::new(x + w, y),
                Vec2::new(x + w, y + h),
                Vec2::new(x, y + h),
            ]),
            ShapeGeometry::Circle { .. } => None,
            ShapeGeometry::Tri { v } => Some(v.to_vec()),
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
            } => Some(l_outline(x, y, w, h, leg_w, leg_h).to_vec()),
        }
    }

    pub fn handles(&self, locked: bool) -> Vec<Handle> {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => vec![
                Handle { id: HandleId::E, pos: Vec2::new(x + w, y + h * 0.5), dir: HandleDir::EW, rejected: false },
                Handle { id: HandleId::W, pos: Vec2::new(x, y + h * 0.5), dir: HandleDir::EW, rejected: false },
                Handle { id: HandleId::S, pos: Vec2::new(x + w * 0.5, y + h), dir: HandleDir::NS, rejected: false },
                Handle { id: HandleId::N, pos: Vec2::new(x + w * 0.5, y), dir: HandleDir::NS, rejected: false },
                Handle { id: HandleId::SE, pos: Vec2::new(x + w, y + h), dir: HandleDir::NWSE, rejected: false },
                Handle { id: HandleId::SW, pos: Vec2::new(x, y + h), dir: HandleDir::NESW, rejected: false },
                Handle { id: HandleId::NE, pos: Vec2::new(x + w, y), dir: HandleDir::NESW, rejected: false },
                Handle { id: HandleId::NW, pos: Vec2::new(x, y), dir: HandleDir::NWSE, rejected: false },
            ],
            ShapeGeometry::Circle { cx, cy, r } => vec![Handle {
                id: HandleId::Radius,
                pos: Vec2::new(cx + r, cy),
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
            } => vec![
                Handle {
                    id: HandleId::E,
                    pos: Vec2::new(x + w, y + h - leg_h * 0.5),
                    dir: HandleDir::EW,
                    rejected: false,
                },
                Handle {
                    id: HandleId::S,
                    pos: Vec2::new(x + w * 0.5, y + h),
                    dir: HandleDir::NS,
                    rejected: false,
                },
                Handle {
                    id: HandleId::InnerNotch,
                    pos: Vec2::new(x + leg_w, y + h - leg_h),
                    dir: HandleDir::Move,
                    rejected: false,
                },
            ],
        }
    }

    pub fn hit_test(&self, pt: Vec2, edge_tol_world: f64) -> bool {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => {
                pt.x >= x - edge_tol_world
                    && pt.x <= x + w + edge_tol_world
                    && pt.y >= y - edge_tol_world
                    && pt.y <= y + h + edge_tol_world
            }
            ShapeGeometry::Circle { cx, cy, r } => pt.dist(Vec2::new(cx, cy)) <= r + edge_tol_world,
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
            } => {
                let xm = x + leg_w;
                let ym = y + h - leg_h;
                let in_left = pt.x >= x - edge_tol_world
                    && pt.x <= xm + edge_tol_world
                    && pt.y >= y - edge_tol_world
                    && pt.y <= y + h + edge_tol_world;
                let in_bottom = pt.x >= x - edge_tol_world
                    && pt.x <= x + w + edge_tol_world
                    && pt.y >= ym - edge_tol_world
                    && pt.y <= y + h + edge_tol_world;
                in_left || in_bottom
            }
        }
    }

    pub fn intersects_rect(&self, r: BBox) -> bool {
        self.bbox().intersects(r)
    }

    pub fn translate(&self, dx: f64, dy: f64) -> Self {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => ShapeGeometry::Rect {
                x: x + dx,
                y: y + dy,
                w,
                h,
            },
            ShapeGeometry::Circle { cx, cy, r } => ShapeGeometry::Circle {
                cx: cx + dx,
                cy: cy + dy,
                r,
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
            } => ShapeGeometry::L {
                x: x + dx,
                y: y + dy,
                w,
                h,
                leg_w,
                leg_h,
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
        match *g0 {
            ShapeGeometry::Rect { x, y, w, h } => {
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
                            geometry: ShapeGeometry::Rect { x: nx, y, w: nw, h: nh },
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
                            geometry: ShapeGeometry::Rect { x, y: ny, w: nw, h: nh },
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
                let raw_r = pointer.dist(Vec2::new(cx, cy));
                let r = snap.snap_radius(raw_r, Vec2::new(cx, cy)).max(MIN_DIM);
                DragResult {
                    geometry: ShapeGeometry::Circle { cx, cy, r },
                    drift: None,
                    rejected: false,
                }
            }
            ShapeGeometry::Tri { v } => {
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
                    // Guard against collapsing triangle to zero area.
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

                // Locked triangle: vertex slides along the line parallel to its opposite edge
                // (constant perpendicular height => exact constant area, INV1).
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
            } => {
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
        }
    }

    /// Resize shape to match a new numeric `target_area` (m²).
    /// Returns `(new_geometry, is_exact)`.
    pub fn scale_to_area(&self, target_area: f64) -> (ShapeGeometry, bool) {
        if !target_area.is_finite() || target_area <= 0.0 {
            return (self.clone(), false);
        }
        match *self {
            ShapeGeometry::Rect { x, y, w, h: _ } => {
                let mut nh = target_area / w;
                let mut exact = true;
                if nh < MIN_DIM {
                    nh = MIN_DIM;
                    exact = false;
                }
                let ng = ShapeGeometry::Rect { x, y, w, h: nh };
                (ng, exact && (w * nh - target_area).abs() <= AREA_EPS)
            }
            ShapeGeometry::Circle { cx, cy, .. } => {
                let raw_r = (target_area / std::f64::consts::PI).sqrt();
                let exact = raw_r >= MIN_DIM;
                let r = raw_r.max(MIN_DIM);
                let ng = ShapeGeometry::Circle { cx, cy, r };
                let ok = exact && (ng.area() - target_area).abs() <= AREA_EPS;
                (ng, ok)
            }
            ShapeGeometry::Tri { v } => {
                // Re-solve perpendicular height of v[2] from opposite edge v[0]..v[1].
                let a = v[0];
                let b = v[1];
                let c = v[2];
                let ex = b.x - a.x;
                let ey = b.y - a.y;
                let base = (ex * ex + ey * ey).sqrt();
                if base <= 1e-9 {
                    return (self.clone(), false);
                }
                // Unit normal pointing toward existing v[2]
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
            } => {
                let a = l_area(w, h, leg_w, leg_h);
                if a <= 1e-12 {
                    return (self.clone(), false);
                }
                let mut k = (target_area / a).sqrt();
                let min_span = leg_w.min(w - leg_w).min(leg_h).min(h - leg_h);
                let k_min = MIN_DIM / min_span.max(1e-9);
                let mut exact = true;
                if k < k_min {
                    k = k_min;
                    exact = false;
                }
                let ng = ShapeGeometry::L {
                    x,
                    y,
                    w: w * k,
                    h: h * k,
                    leg_w: leg_w * k,
                    leg_h: leg_h * k,
                };
                if !ng.is_valid() {
                    return (self.clone(), false);
                }
                let achieved = ng.area();
                (ng, exact && (achieved - target_area).abs() <= AREA_EPS)
            }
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
                }
            }
        }
    }

    pub fn is_valid(&self) -> bool {
        match *self {
            ShapeGeometry::Rect { x, y, w, h } => {
                x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()
                    && w >= MIN_DIM - 1e-9
                    && h >= MIN_DIM - 1e-9
            }
            ShapeGeometry::Circle { cx, cy, r } => {
                cx.is_finite() && cy.is_finite() && r.is_finite() && r >= MIN_DIM - 1e-9
            }
            ShapeGeometry::Tri { v } => {
                v.iter().all(|p| p.is_finite()) && self.area() >= 0.05
            }
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
            } => {
                x.is_finite()
                    && y.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && leg_w.is_finite()
                    && leg_h.is_finite()
                    && leg_w >= MIN_DIM - 1e-9
                    && leg_h >= MIN_DIM - 1e-9
                    && (w - leg_w) >= MIN_DIM - 1e-9
                    && (h - leg_h) >= MIN_DIM - 1e-9
            }
        }
    }

    pub fn is_valid_draft(&self) -> bool {
        match *self {
            ShapeGeometry::Tri { .. } => {
                let bb = self.bbox();
                self.is_valid() && bb.w >= MIN_DIM && bb.h >= MIN_DIM
            }
            _ => self.is_valid(),
        }
    }

    /// Derived live dimension readout formatted in the active display unit.
    pub fn dims_readout(&self, unit: UnitSystem) -> String {
        match *self {
            ShapeGeometry::Rect { w, h, .. } => {
                format!("{} × {}", format_length(w, unit), format_length(h, unit))
            }
            ShapeGeometry::Circle { r, .. } => {
                format!("Ø {}", format_length(2.0 * r, unit))
            }
            ShapeGeometry::Tri { .. } => {
                let bb = self.bbox();
                format!("{} × {}", format_length(bb.w, unit), format_length(bb.h, unit))
            }
            ShapeGeometry::L { w, h, .. } => {
                format!("{} × {} (L)", format_length(w, unit), format_length(h, unit))
            }
        }
    }
}
