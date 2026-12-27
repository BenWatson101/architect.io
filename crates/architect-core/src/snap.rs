//! CAD-like pure-data snapping engine (INV2).
//!
//! Priority: Vertex / Midpoint / Center > Alignment > Grid.
//! Tolerance is fixed in screen pixels (~8 px) converted to world meters by zoom.

use crate::geometry::{Axis, SnapProvider};
use crate::model::{BBox, Project, Vec2};

pub const SNAP_TOLERANCE_PX: f64 = 8.0;
pub const MIN_GRID_CELL_PX: f64 = 14.0;
pub const MIN_SNAP_CELL_PX: f64 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapKind {
    Vertex,
    Midpoint,
    Center,
    AlignX,
    AlignY,
    Grid,
}

impl SnapKind {
    pub fn label(self) -> &'static str {
        match self {
            SnapKind::Vertex => "Vertex",
            SnapKind::Midpoint => "Midpoint",
            SnapKind::Center => "Center",
            SnapKind::AlignX | SnapKind::AlignY => "Align",
            SnapKind::Grid => "Grid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGuide {
    pub from: Vec2,
    pub to: Vec2,
    pub kind: SnapKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SnapHit {
    pub point: Vec2,
    pub kind: SnapKind,
    pub guides: Vec<SnapGuide>,
}

#[derive(Debug, Clone, Copy)]
struct CandidatePoint {
    pos: Vec2,
    kind: SnapKind,
    priority: u8, // lower = higher priority
}

/// Compute effective rendered & snapped grid interval by coarsening in ×5 steps
/// while grid cells are smaller than 14 screen pixels (adaptive infinite-canvas rule).
pub fn effective_grid_step(base_step_m: f64, zoom_px_per_m: f64) -> Option<f64> {
    if !base_step_m.is_finite() || base_step_m <= 0.0 || !zoom_px_per_m.is_finite() || zoom_px_per_m <= 0.0 {
        return None;
    }
    let mut step = base_step_m;
    for _ in 0..16 {
        if step * zoom_px_per_m >= MIN_GRID_CELL_PX {
            break;
        }
        step *= 5.0;
    }
    if step * zoom_px_per_m < MIN_SNAP_CELL_PX {
        None
    } else {
        Some(step)
    }
}

pub struct SnapContext {
    enabled: bool,
    tol_world: f64,
    grid_step: Option<f64>,
    candidates: Vec<CandidatePoint>,
    hits: Vec<SnapHit>,
}

impl SnapContext {
    pub fn build(
        project: &Project,
        floor_id: &str,
        exclude_fp_ids: &[String],
        enabled: bool,
        grid_enabled: bool,
        base_grid_step_m: f64,
        zoom_px_per_m: f64,
    ) -> Self {
        let tol_world = if zoom_px_per_m > 1e-6 {
            SNAP_TOLERANCE_PX / zoom_px_per_m
        } else {
            0.25
        };

        let grid_step = if enabled && grid_enabled {
            effective_grid_step(base_grid_step_m, zoom_px_per_m)
        } else {
            None
        };

        let mut candidates = Vec::new();
        if enabled
            && let Some(floor) = project.floor(floor_id) {
                for pr in &floor.rooms {
                    if exclude_fp_ids.iter().any(|id| id == &pr.fp_id) {
                        continue;
                    }
                    let Some(fp) = project.footprint(&pr.fp_id) else {
                        continue;
                    };
                    for pt in fp.geometry.points() {
                        candidates.push(CandidatePoint {
                            pos: pt,
                            kind: SnapKind::Vertex,
                            priority: 0,
                        });
                    }
                    for pt in fp.geometry.midpoints() {
                        candidates.push(CandidatePoint {
                            pos: pt,
                            kind: SnapKind::Midpoint,
                            priority: 1,
                        });
                    }
                    candidates.push(CandidatePoint {
                        pos: fp.geometry.center(),
                        kind: SnapKind::Center,
                        priority: 2,
                    });
                }
            }

        Self {
            enabled,
            tol_world,
            grid_step,
            candidates,
            hits: Vec::new(),
        }
    }

    pub fn take_hits(&mut self) -> Vec<SnapHit> {
        std::mem::take(&mut self.hits)
    }

    /// Add extra vertex candidates (e.g. already-placed vertices of an in-progress Free-Draw
    /// sketch or non-dragged vertices of a polygon being edited) so users can snap to them too.
    pub fn add_extra_points(&mut self, pts: &[Vec2]) {
        if !self.enabled {
            return;
        }
        for &pt in pts {
            self.candidates.push(CandidatePoint {
                pos: pt,
                kind: SnapKind::Vertex,
                priority: 0,
            });
        }
    }

    fn nearest_grid_scalar(&self, val: f64) -> Option<f64> {
        let step = self.grid_step?;
        let snapped = (val / step).round() * step;
        if (snapped - val).abs() <= self.tol_world {
            Some(snapped)
        } else {
            None
        }
    }

    /// Snap a moving anchor bounding box (corners, center, and edges) and return snapped `(dx, dy)`.
    pub fn snap_bbox_move(&mut self, bbox0: BBox, dx: f64, dy: f64) -> (f64, f64) {
        if !self.enabled {
            return (dx, dy);
        }

        let moved = BBox {
            x: bbox0.x + dx,
            y: bbox0.y + dy,
            w: bbox0.w,
            h: bbox0.h,
        };

        let key_points = [
            Vec2::new(moved.x, moved.y),
            Vec2::new(moved.max_x(), moved.y),
            Vec2::new(moved.max_x(), moved.max_y()),
            Vec2::new(moved.x, moved.max_y()),
            moved.center(),
        ];

        // 1. Direct point-to-point snap (Vertex / Midpoint / Center)
        let mut best_pt: Option<(u8, f64, Vec2, CandidatePoint)> = None;
        for kp in key_points {
            for &cand in &self.candidates {
                let d = kp.dist(cand.pos);
                if d <= self.tol_world {
                    let better = match best_pt {
                        None => true,
                        Some((bp, bd, _, _)) => cand.priority < bp || (cand.priority == bp && d < bd),
                    };
                    if better {
                        best_pt = Some((cand.priority, d, kp, cand));
                    }
                }
            }
        }
        if let Some((_, _, kp, cand)) = best_pt {
            let sdx = dx + (cand.pos.x - kp.x);
            let sdy = dy + (cand.pos.y - kp.y);
            self.hits.push(SnapHit {
                point: cand.pos,
                kind: cand.kind,
                guides: Vec::new(),
            });
            return (sdx, sdy);
        }

        // 2. Axis alignment against edges/centers of other rooms (X and Y independently)
        let x_edges = [moved.x, moved.center().x, moved.max_x()];
        let y_edges = [moved.y, moved.center().y, moved.max_y()];

        let mut best_x: Option<(f64, f64, Vec2, f64)> = None; // (dist, delta_x, cand_pos, edge_y)
        for &ex in &x_edges {
            for &cand in &self.candidates {
                let d = (cand.pos.x - ex).abs();
                if d <= self.tol_world
                    && best_x.is_none_or(|(bd, _, _, _)| d < bd) {
                        best_x = Some((d, cand.pos.x - ex, cand.pos, moved.center().y));
                    }
            }
        }

        let mut best_y: Option<(f64, f64, Vec2, f64)> = None;
        for &ey in &y_edges {
            for &cand in &self.candidates {
                let d = (cand.pos.y - ey).abs();
                if d <= self.tol_world
                    && best_y.is_none_or(|(bd, _, _, _)| d < bd) {
                        best_y = Some((d, cand.pos.y - ey, cand.pos, moved.center().x));
                    }
            }
        }

        let mut out_dx = dx;
        let mut out_dy = dy;
        let mut snapped_x = false;
        let mut snapped_y = false;

        if let Some((_, ddx, cand_pos, ref_y)) = best_x {
            out_dx += ddx;
            snapped_x = true;
            self.hits.push(SnapHit {
                point: Vec2::new(cand_pos.x, ref_y),
                kind: SnapKind::AlignX,
                guides: vec![SnapGuide {
                    from: cand_pos,
                    to: Vec2::new(cand_pos.x, ref_y),
                    kind: SnapKind::AlignX,
                }],
            });
        }
        if let Some((_, ddy, cand_pos, ref_x)) = best_y {
            out_dy += ddy;
            snapped_y = true;
            self.hits.push(SnapHit {
                point: Vec2::new(ref_x, cand_pos.y),
                kind: SnapKind::AlignY,
                guides: vec![SnapGuide {
                    from: cand_pos,
                    to: Vec2::new(ref_x, cand_pos.y),
                    kind: SnapKind::AlignY,
                }],
            });
        }

        // 3. Grid fallback for unsnapped axis (snap top-left corner of anchor room)
        if !snapped_x
            && let Some(gx) = self.nearest_grid_scalar(moved.x) {
                out_dx += gx - moved.x;
                snapped_x = true;
            }
        if !snapped_y
            && let Some(gy) = self.nearest_grid_scalar(moved.y) {
                out_dy += gy - moved.y;
                snapped_y = true;
            }
        if (snapped_x || snapped_y) && self.hits.is_empty() {
            self.hits.push(SnapHit {
                point: Vec2::new(bbox0.x + out_dx, bbox0.y + out_dy),
                kind: SnapKind::Grid,
                guides: Vec::new(),
            });
        }

        (out_dx, out_dy)
    }
}

impl SnapProvider for SnapContext {
    fn snap_point(&mut self, p: Vec2) -> Vec2 {
        if !self.enabled {
            return p;
        }

        // 1. Direct candidate point match (Vertex > Midpoint > Center)
        let mut best: Option<(u8, f64, CandidatePoint)> = None;
        for &cand in &self.candidates {
            let d = p.dist(cand.pos);
            if d <= self.tol_world {
                let better = match best {
                    None => true,
                    Some((bp, bd, _)) => cand.priority < bp || (cand.priority == bp && d < bd),
                };
                if better {
                    best = Some((cand.priority, d, cand));
                }
            }
        }
        if let Some((_, _, cand)) = best {
            self.hits.push(SnapHit {
                point: cand.pos,
                kind: cand.kind,
                guides: Vec::new(),
            });
            return cand.pos;
        }

        // 2. Axis alignment (X and Y independently)
        let mut sx = p.x;
        let mut sy = p.y;
        let mut guides = Vec::new();
        let mut got_align_x = false;
        let mut got_align_y = false;

        let mut best_ax: Option<(f64, Vec2)> = None;
        let mut best_ay: Option<(f64, Vec2)> = None;
        for &cand in &self.candidates {
            let dx = (cand.pos.x - p.x).abs();
            if dx <= self.tol_world && best_ax.is_none_or(|(bd, _)| dx < bd) {
                best_ax = Some((dx, cand.pos));
            }
            let dy = (cand.pos.y - p.y).abs();
            if dy <= self.tol_world && best_ay.is_none_or(|(bd, _)| dy < bd) {
                best_ay = Some((dy, cand.pos));
            }
        }

        if let Some((_, cp)) = best_ax {
            sx = cp.x;
            got_align_x = true;
            guides.push(SnapGuide {
                from: cp,
                to: Vec2::new(sx, sy),
                kind: SnapKind::AlignX,
            });
        }
        if let Some((_, cp)) = best_ay {
            sy = cp.y;
            got_align_y = true;
            guides.push(SnapGuide {
                from: cp,
                to: Vec2::new(sx, sy),
                kind: SnapKind::AlignY,
            });
        }

        // 3. Grid fallback per unsnapped axis
        let mut got_grid = false;
        if !got_align_x
            && let Some(gx) = self.nearest_grid_scalar(sx) {
                sx = gx;
                got_grid = true;
            }
        if !got_align_y
            && let Some(gy) = self.nearest_grid_scalar(sy) {
                sy = gy;
                got_grid = true;
            }

        let out = Vec2::new(sx, sy);
        if got_align_x || got_align_y {
            // Update guide endpoints to final snapped intersection.
            for g in &mut guides {
                g.to = out;
            }
            self.hits.push(SnapHit {
                point: out,
                kind: if got_align_x {
                    SnapKind::AlignX
                } else {
                    SnapKind::AlignY
                },
                guides,
            });
        } else if got_grid {
            self.hits.push(SnapHit {
                point: out,
                kind: SnapKind::Grid,
                guides: Vec::new(),
            });
        }

        out
    }

    fn snap_scalar(&mut self, val: f64, axis: Axis, other_coord: f64) -> f64 {
        if !self.enabled {
            return val;
        }

        // 1. Align to any vertex/midpoint/center coordinate along `axis`.
        let mut best: Option<(u8, f64, CandidatePoint)> = None;
        for &cand in &self.candidates {
            let coord = match axis {
                Axis::X => cand.pos.x,
                Axis::Y => cand.pos.y,
            };
            let d = (coord - val).abs();
            if d <= self.tol_world {
                let better = match best {
                    None => true,
                    Some((bp, bd, _)) => cand.priority < bp || (cand.priority == bp && d < bd),
                };
                if better {
                    best = Some((cand.priority, d, cand));
                }
            }
        }
        if let Some((_, _, cand)) = best {
            let snapped = match axis {
                Axis::X => cand.pos.x,
                Axis::Y => cand.pos.y,
            };
            let hit_pt = match axis {
                Axis::X => Vec2::new(snapped, other_coord),
                Axis::Y => Vec2::new(other_coord, snapped),
            };
            let kind = match axis {
                Axis::X => SnapKind::AlignX,
                Axis::Y => SnapKind::AlignY,
            };
            self.hits.push(SnapHit {
                point: hit_pt,
                kind,
                guides: vec![SnapGuide {
                    from: cand.pos,
                    to: hit_pt,
                    kind,
                }],
            });
            return snapped;
        }

        // 2. Grid fallback
        if let Some(g) = self.nearest_grid_scalar(val) {
            let hit_pt = match axis {
                Axis::X => Vec2::new(g, other_coord),
                Axis::Y => Vec2::new(other_coord, g),
            };
            self.hits.push(SnapHit {
                point: hit_pt,
                kind: SnapKind::Grid,
                guides: Vec::new(),
            });
            return g;
        }

        val
    }

    fn snap_radius(&mut self, r: f64, center: Vec2) -> f64 {
        if !self.enabled {
            return r;
        }
        // Snap handle point (cx + r, cy) to alignment or grid step increments.
        let handle_x = center.x + r;
        let snapped_x = self.snap_scalar(handle_x, Axis::X, center.y);
        if (snapped_x - handle_x).abs() > 1e-9 && snapped_x > center.x {
            return snapped_x - center.x;
        }
        if let Some(step) = self.grid_step {
            let sr = (r / step).round() * step;
            if (sr - r).abs() <= self.tol_world && sr > 0.0 {
                self.hits.push(SnapHit {
                    point: Vec2::new(center.x + sr, center.y),
                    kind: SnapKind::Grid,
                    guides: Vec::new(),
                });
                return sr;
            }
        }
        r
    }

    fn snap_on_line(&mut self, projected: Vec2, origin: Vec2, dir_x: f64, dir_y: f64) -> Vec2 {
        if !self.enabled {
            return projected;
        }
        let len2 = dir_x * dir_x + dir_y * dir_y;
        if len2 <= 1e-12 {
            return projected;
        }

        // Try snapping to intersection of candidate X or Y lines with the constant-area line!
        let mut best: Option<(f64, Vec2, SnapKind, Option<Vec2>)> = None;

        for &cand in &self.candidates {
            if dir_x.abs() > 1e-9 {
                let t = (cand.pos.x - origin.x) / dir_x;
                let q = Vec2::new(origin.x + t * dir_x, origin.y + t * dir_y);
                let d = q.dist(projected);
                if d <= self.tol_world && best.is_none_or(|(bd, _, _, _)| d < bd) {
                    best = Some((d, q, SnapKind::AlignX, Some(cand.pos)));
                }
            }
            if dir_y.abs() > 1e-9 {
                let t = (cand.pos.y - origin.y) / dir_y;
                let q = Vec2::new(origin.x + t * dir_x, origin.y + t * dir_y);
                let d = q.dist(projected);
                if d <= self.tol_world && best.is_none_or(|(bd, _, _, _)| d < bd) {
                    best = Some((d, q, SnapKind::AlignY, Some(cand.pos)));
                }
            }
        }

        if let Some((_, q, kind, from_opt)) = best {
            let guides = from_opt
                .map(|from| vec![SnapGuide { from, to: q, kind }])
                .unwrap_or_default();
            self.hits.push(SnapHit {
                point: q,
                kind,
                guides,
            });
            return q;
        }

        // Grid line intersection fallback along the constant-area locus.
        if let Some(step) = self.grid_step {
            let gx = (projected.x / step).round() * step;
            if dir_x.abs() > 1e-9 {
                let t = (gx - origin.x) / dir_x;
                let q = Vec2::new(origin.x + t * dir_x, origin.y + t * dir_y);
                if q.dist(projected) <= self.tol_world {
                    self.hits.push(SnapHit {
                        point: q,
                        kind: SnapKind::Grid,
                        guides: Vec::new(),
                    });
                    return q;
                }
            }
            let gy = (projected.y / step).round() * step;
            if dir_y.abs() > 1e-9 {
                let t = (gy - origin.y) / dir_y;
                let q = Vec2::new(origin.x + t * dir_x, origin.y + t * dir_y);
                if q.dist(projected) <= self.tol_world {
                    self.hits.push(SnapHit {
                        point: q,
                        kind: SnapKind::Grid,
                        guides: Vec::new(),
                    });
                    return q;
                }
            }
        }

        projected
    }
}
