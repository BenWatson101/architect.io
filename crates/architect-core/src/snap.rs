//! CAD-like pure-data snapping engine (INV2).
//!
//! Priority: Vertex / Midpoint / Center > Edge-Extension Lines & Edges > Grid.
//! Every non-circle room (`Rect`, `Tri`, `L`, and optionally `Poly`) shoots out infinite
//! snapping lines from each of its straight edges — rotating automatically when the room
//! rotates and following sloped edges on triangles and free-draw rooms.
//! Tolerance is fixed in screen pixels (~8 px) converted to world meters by zoom.

use crate::geometry::{point_in_rect, segment_intersects_rect, Axis, SnapProvider};
use crate::model::{BBox, Project, ShapeGeometry, Vec2};

pub const SNAP_TOLERANCE_PX: f64 = 8.0;
pub const MIN_GRID_CELL_PX: f64 = 14.0;
pub const MIN_SNAP_CELL_PX: f64 = 6.0;

/// Easy off-switch for whether Free-Draw (`ShapeGeometry::Poly`) room edges shoot out infinite
/// extension snapping lines. Even when set to `false`, finite edge segments and midpoints of
/// Free-Draw rooms remain directly snappable when drawing or editing vertices.
pub const FREE_DRAW_SHOOT_SNAP_LINES: bool = true;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapKind {
    Vertex,
    Midpoint,
    Center,
    /// Direct snap onto a finite straight geometry edge segment.
    Edge,
    AlignX,
    AlignY,
    /// Extension snapping line shot out from a sloped or rotated straight edge.
    AlignLine,
    Grid,
}

impl SnapKind {
    pub fn label(self) -> &'static str {
        match self {
            SnapKind::Vertex => "Vertex",
            SnapKind::Midpoint => "Midpoint",
            SnapKind::Center => "Center",
            SnapKind::Edge => "Edge",
            SnapKind::AlignX | SnapKind::AlignY | SnapKind::AlignLine => "Align",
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

#[derive(Debug, Clone, Copy)]
struct SnapEdge {
    a: Vec2,
    b: Vec2,
    dir: Vec2,
    len: f64,
    shoots_line: bool,
}

impl SnapEdge {
    fn new(a: Vec2, b: Vec2, shoots_line: bool) -> Option<Self> {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = dx.hypot(dy);
        if len <= 1e-6 {
            return None;
        }
        Some(Self {
            a,
            b,
            dir: Vec2::new(dx / len, dy / len),
            len,
            shoots_line,
        })
    }

    fn align_kind(self) -> SnapKind {
        if self.dir.x.abs() < 1e-6 {
            SnapKind::AlignX
        } else if self.dir.y.abs() < 1e-6 {
            SnapKind::AlignY
        } else {
            SnapKind::AlignLine
        }
    }

    /// Project `p` onto the infinite line passing through `a` along `dir`.
    /// Returns `(projected_pt, signed_distance_along_dir, perp_distance)`.
    fn project_line(self, p: Vec2) -> (Vec2, f64, f64) {
        let rx = p.x - self.a.x;
        let ry = p.y - self.a.y;
        let s = rx * self.dir.x + ry * self.dir.y;
        let proj = Vec2::new(self.a.x + self.dir.x * s, self.a.y + self.dir.y * s);
        (proj, s, p.dist(proj))
    }

    /// Project `p` onto the finite segment `[a, b]`.
    /// Returns `(closest_pt, clamped_s, distance)`.
    fn project_segment(self, p: Vec2) -> (Vec2, f64, f64) {
        let rx = p.x - self.a.x;
        let ry = p.y - self.a.y;
        let s = (rx * self.dir.x + ry * self.dir.y).clamp(0.0, self.len);
        let proj = Vec2::new(self.a.x + self.dir.x * s, self.a.y + self.dir.y * s);
        (proj, s, p.dist(proj))
    }

    /// Endpoint of this edge closest to signed coordinate `s` along the line.
    fn guide_anchor_for(self, s: f64) -> Vec2 {
        if s <= self.len * 0.5 {
            self.a
        } else {
            self.b
        }
    }

    /// Intersect the infinite lines of `self` and `other` when non-parallel (`|cross| > 0.08`).
    fn intersect_line(self, other: SnapEdge) -> Option<(Vec2, f64, f64)> {
        let cross = self.dir.x * other.dir.y - self.dir.y * other.dir.x;
        if cross.abs() <= 0.08 {
            return None;
        }
        let dx = other.a.x - self.a.x;
        let dy = other.a.y - self.a.y;
        let s_self = (dx * other.dir.y - dy * other.dir.x) / cross;
        let s_other = (dx * self.dir.y - dy * self.dir.x) / cross;
        let pt = Vec2::new(
            self.a.x + self.dir.x * s_self,
            self.a.y + self.dir.y * s_self,
        );
        Some((pt, s_self, s_other))
    }
}

/// Compute effective rendered & snapped grid interval by coarsening in ×5 steps
/// while grid cells are smaller than 14 screen pixels (adaptive infinite-canvas rule).
pub fn effective_grid_step(base_step_m: f64, zoom_px_per_m: f64) -> Option<f64> {
    if !base_step_m.is_finite()
        || base_step_m <= 0.0
        || !zoom_px_per_m.is_finite()
        || zoom_px_per_m <= 0.0
    {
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
    free_draw_shoot_lines: bool,
    visible_bounds: Option<BBox>,
    candidates: Vec<CandidatePoint>,
    edges: Vec<SnapEdge>,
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
        Self::build_with_viewport(
            project,
            floor_id,
            exclude_fp_ids,
            enabled,
            grid_enabled,
            base_grid_step_m,
            zoom_px_per_m,
            FREE_DRAW_SHOOT_SNAP_LINES,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_with_options(
        project: &Project,
        floor_id: &str,
        exclude_fp_ids: &[String],
        enabled: bool,
        grid_enabled: bool,
        base_grid_step_m: f64,
        zoom_px_per_m: f64,
        free_draw_shoot_lines: bool,
    ) -> Self {
        Self::build_with_viewport(
            project,
            floor_id,
            exclude_fp_ids,
            enabled,
            grid_enabled,
            base_grid_step_m,
            zoom_px_per_m,
            free_draw_shoot_lines,
            None,
        )
    }

    /// Build a snapping context optionally restricted to features currently visible inside
    /// `visible_bounds` (AutoCAD-style viewport-only snapping: off-screen edges and points never
    /// shoot snap lines or pull geometry onto the screen).
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_viewport(
        project: &Project,
        floor_id: &str,
        exclude_fp_ids: &[String],
        enabled: bool,
        grid_enabled: bool,
        base_grid_step_m: f64,
        zoom_px_per_m: f64,
        free_draw_shoot_lines: bool,
        visible_bounds: Option<BBox>,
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
        let mut edges = Vec::new();
        if enabled
            && let Some(floor) = project.floor(floor_id)
        {
            for pr in &floor.rooms {
                if exclude_fp_ids.iter().any(|id| id == &pr.fp_id) {
                    continue;
                }
                let Some(fp) = project.footprint(&pr.fp_id) else {
                    continue;
                };
                // Fast reject rooms completely outside the visible viewport!
                if let Some(vis) = visible_bounds
                    && !fp.geometry.bbox().intersects(vis)
                {
                    continue;
                }
                // Straight edges: Rect, Tri, L always shoot out infinite snapping lines;
                // Free-Draw (`Poly`) respects `free_draw_shoot_lines` while always keeping
                // finite edges snappable; Circle has no straight edges (out of scope).
                if let Some(poly) = fp.geometry.outline_polygon() {
                    let shoots_line = match fp.geometry {
                        ShapeGeometry::Poly { .. } => free_draw_shoot_lines,
                        ShapeGeometry::Circle { .. } => false,
                        _ => true,
                    };
                    for i in 0..poly.len() {
                        let a = poly[i];
                        let b = poly[(i + 1) % poly.len()];
                        if visible_bounds.is_none_or(|vis| segment_intersects_rect(a, b, vis))
                            && let Some(e) = SnapEdge::new(a, b, shoots_line)
                        {
                            edges.push(e);
                        }
                    }
                }
                for pt in fp.geometry.points() {
                    if visible_bounds.is_none_or(|vis| point_in_rect(pt, vis)) {
                        candidates.push(CandidatePoint {
                            pos: pt,
                            kind: SnapKind::Vertex,
                            priority: 0,
                        });
                    }
                }
                for pt in fp.geometry.midpoints() {
                    if visible_bounds.is_none_or(|vis| point_in_rect(pt, vis)) {
                        candidates.push(CandidatePoint {
                            pos: pt,
                            kind: SnapKind::Midpoint,
                            priority: 1,
                        });
                    }
                }
                let center = fp.geometry.center();
                if visible_bounds.is_none_or(|vis| point_in_rect(center, vis)) {
                    candidates.push(CandidatePoint {
                        pos: center,
                        kind: SnapKind::Center,
                        priority: 2,
                    });
                }
            }
        }

        Self {
            enabled,
            tol_world,
            grid_step,
            free_draw_shoot_lines,
            visible_bounds,
            candidates,
            edges,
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
            if self.visible_bounds.is_none_or(|vis| point_in_rect(pt, vis)) {
                self.candidates.push(CandidatePoint {
                    pos: pt,
                    kind: SnapKind::Vertex,
                    priority: 0,
                });
            }
        }
    }

    /// Add extra straight edges (e.g. already-placed segments of an in-progress Free-Draw sketch
    /// or non-adjacent edges of a Free-Draw room being edited), registering both their midpoints
    /// and edge snap lines (respecting `free_draw_shoot_lines`).
    pub fn add_extra_edges(&mut self, segs: &[(Vec2, Vec2)]) {
        if !self.enabled {
            return;
        }
        for &(a, b) in segs {
            if self
                .visible_bounds
                .is_none_or(|vis| segment_intersects_rect(a, b, vis))
                && let Some(edge) = SnapEdge::new(a, b, self.free_draw_shoot_lines)
            {
                let mid = Vec2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
                if self.visible_bounds.is_none_or(|vis| point_in_rect(mid, vis)) {
                    self.candidates.push(CandidatePoint {
                        pos: mid,
                        kind: SnapKind::Midpoint,
                        priority: 1,
                    });
                }
                self.edges.push(edge);
            }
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

    /// Snap a point along an edge's infinite line to the nearest crossing world grid line if within
    /// `tol_world`, keeping the resulting point strictly ON the edge line.
    fn snap_point_on_edge_to_grid(&self, edge: SnapEdge, proj: Vec2, s: f64) -> (Vec2, f64) {
        let Some(step) = self.grid_step else {
            return (proj, s);
        };
        let mut best: Option<(f64, Vec2, f64)> = None;
        if edge.dir.x.abs() > 1e-6 {
            let gx = (proj.x / step).round() * step;
            let ds = (gx - proj.x) / edge.dir.x;
            let q = Vec2::new(proj.x + edge.dir.x * ds, proj.y + edge.dir.y * ds);
            let d = q.dist(proj);
            if d <= self.tol_world {
                best = Some((d, q, s + ds));
            }
        }
        if edge.dir.y.abs() > 1e-6 {
            let gy = (proj.y / step).round() * step;
            let ds = (gy - proj.y) / edge.dir.y;
            let q = Vec2::new(proj.x + edge.dir.x * ds, proj.y + edge.dir.y * ds);
            let d = q.dist(proj);
            if d <= self.tol_world && best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, q, s + ds));
            }
        }
        if let Some((_, q, ns)) = best {
            (q, ns)
        } else {
            (proj, s)
        }
    }

    /// Snap a moving anchor shape (actual vertices + edge midpoints + center for direct snaps,
    /// edge-extension lines & finite edges for geometry alignment, plus grid fallback).
    pub fn snap_geom_move(&mut self, geom0: &ShapeGeometry, dx: f64, dy: f64) -> (f64, f64) {
        if !self.enabled {
            return (dx, dy);
        }

        let bbox0 = geom0.bbox();
        let mut key_points: Vec<Vec2> = geom0
            .points()
            .into_iter()
            .map(|p| Vec2::new(p.x + dx, p.y + dy))
            .collect();
        for m in geom0.midpoints() {
            key_points.push(Vec2::new(m.x + dx, m.y + dy));
        }
        let moved_center = geom0.center();
        key_points.push(Vec2::new(moved_center.x + dx, moved_center.y + dy));

        if let Some(vis) = self.visible_bounds {
            let vis_pad = BBox {
                x: vis.x - self.tol_world,
                y: vis.y - self.tol_world,
                w: vis.w + self.tol_world * 2.0,
                h: vis.h + self.tol_world * 2.0,
            };
            let visible_kps: Vec<Vec2> = key_points
                .iter()
                .copied()
                .filter(|&kp| point_in_rect(kp, vis_pad))
                .collect();
            if !visible_kps.is_empty() {
                return self.snap_move_with_key_points(bbox0, &visible_kps, dx, dy);
            }
        }

        self.snap_move_with_key_points(bbox0, &key_points, dx, dy)
    }

    /// Snap a moving anchor bounding box (corners, midpoints, center, and edges) and return snapped `(dx, dy)`.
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
            Vec2::new(moved.center().x, moved.y),
            Vec2::new(moved.max_x(), moved.center().y),
            Vec2::new(moved.center().x, moved.max_y()),
            Vec2::new(moved.x, moved.center().y),
            moved.center(),
        ];
        self.snap_move_with_key_points(bbox0, &key_points, dx, dy)
    }

    fn snap_move_with_key_points(
        &mut self,
        bbox0: BBox,
        key_points: &[Vec2],
        dx: f64,
        dy: f64,
    ) -> (f64, f64) {
        let moved = BBox {
            x: bbox0.x + dx,
            y: bbox0.y + dy,
            w: bbox0.w,
            h: bbox0.h,
        };

        // 1. Direct point-to-point snap (Vertex > Midpoint > Center)
        let mut best_pt: Option<(u8, f64, Vec2, CandidatePoint)> = None;
        for &kp in key_points {
            for &cand in &self.candidates {
                let d = kp.dist(cand.pos);
                if d <= self.tol_world {
                    let better = match best_pt {
                        None => true,
                        Some((bp, bd, _, _)) => {
                            cand.priority < bp || (cand.priority == bp && d < bd)
                        }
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

        // 2. Edge-extension lines & finite geometry edge snapping (up to 2 non-parallel edges!).
        let mut best_e1: Option<(bool, f64, Vec2, SnapEdge, Vec2, f64)> = None; // (is_finite_edge, dist, kp, edge, proj, s)
        for &kp in key_points {
            for &edge in &self.edges {
                let (proj, s, d) = if edge.shoots_line {
                    edge.project_line(kp)
                } else {
                    edge.project_segment(kp)
                };
                if d <= self.tol_world {
                    let on_seg = s >= -1e-4 && s <= edge.len + 1e-4;
                    let is_finite_only = !edge.shoots_line;
                    let better = match best_e1 {
                        None => true,
                        Some((b_fin, bd, _, _, _, _)) => {
                            (on_seg && !b_fin && d + 1e-4 < bd) || d < bd
                        }
                    };
                    if better {
                        best_e1 = Some((is_finite_only, d, kp, edge, proj, s));
                    }
                }
            }
        }

        if let Some((_, _, kp1, e1, proj1, _)) = best_e1 {
            let s1x = proj1.x - kp1.x;
            let s1y = proj1.y - kp1.y;

            // Try to satisfy a SECOND non-parallel edge line simultaneously!
            let n1 = Vec2::new(-e1.dir.y, e1.dir.x);
            let c1 = (e1.a.x - kp1.x) * n1.x + (e1.a.y - kp1.y) * n1.y;
            let mut best_e2: Option<(f64, Vec2, SnapEdge, f64, f64)> = None; // (dist, kp2, e2, ddx, ddy)
            for &kp2 in key_points {
                let kp2_shifted = Vec2::new(kp2.x + s1x, kp2.y + s1y);
                for &e2 in &self.edges {
                    let det = e1.dir.x * e2.dir.y - e1.dir.y * e2.dir.x;
                    if det.abs() <= 0.08 {
                        continue;
                    }
                    let (_, s2_test, d2) = if e2.shoots_line {
                        e2.project_line(kp2_shifted)
                    } else {
                        e2.project_segment(kp2_shifted)
                    };
                    if d2 > self.tol_world {
                        continue;
                    }
                    let n2 = Vec2::new(-e2.dir.y, e2.dir.x);
                    let c2 = (e2.a.x - kp2.x) * n2.x + (e2.a.y - kp2.y) * n2.y;
                    let det_n = n1.x * n2.y - n1.y * n2.x;
                    if det_n.abs() <= 0.08 {
                        continue;
                    }
                    let ddx = (c1 * n2.y - c2 * n1.y) / det_n;
                    let ddy = (n1.x * c2 - n2.x * c1) / det_n;
                    if ddx.hypot(ddy) > self.tol_world * 1.5 {
                        continue;
                    }
                    if !e2.shoots_line {
                        let p2_fin = Vec2::new(kp2.x + ddx, kp2.y + ddy);
                        let (_, s2_fin, _) = e2.project_line(p2_fin);
                        if s2_fin < -self.tol_world || s2_fin > e2.len + self.tol_world {
                            continue;
                        }
                    }
                    let _ = s2_test;
                    if best_e2.is_none_or(|(bd, _, _, _, _)| d2 < bd) {
                        best_e2 = Some((d2, kp2, e2, ddx, ddy));
                    }
                }
            }

            if let Some((_, kp2, e2, ddx, ddy)) = best_e2 {
                let p1_fin = Vec2::new(kp1.x + ddx, kp1.y + ddy);
                let p2_fin = Vec2::new(kp2.x + ddx, kp2.y + ddy);
                let (_, s1_fin, _) = e1.project_line(p1_fin);
                let (_, s2_fin, _) = e2.project_line(p2_fin);
                let mut guides = Vec::new();
                if e1.shoots_line {
                    guides.push(SnapGuide {
                        from: e1.guide_anchor_for(s1_fin),
                        to: p1_fin,
                        kind: e1.align_kind(),
                    });
                }
                if e2.shoots_line {
                    guides.push(SnapGuide {
                        from: e2.guide_anchor_for(s2_fin),
                        to: p2_fin,
                        kind: e2.align_kind(),
                    });
                }
                let hit_kind = if e1.shoots_line {
                    e1.align_kind()
                } else {
                    SnapKind::Edge
                };
                self.hits.push(SnapHit {
                    point: p1_fin,
                    kind: hit_kind,
                    guides,
                });
                return (dx + ddx, dy + ddy);
            }

            // Single edge snap; if vertical/horizontal, still allow Grid fallback on the free axis!
            let mut out_dx = dx + s1x;
            let mut out_dy = dy + s1y;
            if e1.dir.x.abs() < 1e-6
                && let Some(gy) = self.nearest_grid_scalar(moved.y + s1y)
            {
                out_dy = dx_or_dy_from_grid(bbox0.y, gy);
            } else if e1.dir.y.abs() < 1e-6
                && let Some(gx) = self.nearest_grid_scalar(moved.x + s1x)
            {
                out_dx = dx_or_dy_from_grid(bbox0.x, gx);
            }
            let p1_fin = Vec2::new(kp1.x + (out_dx - dx), kp1.y + (out_dy - dy));
            let (_, s1_fin, _) = e1.project_line(p1_fin);
            let on_seg = s1_fin >= -1e-4 && s1_fin <= e1.len + 1e-4;
            if !e1.shoots_line || (on_seg && p1_fin.dist(e1.guide_anchor_for(s1_fin)) > self.tol_world)
            {
                if !e1.shoots_line {
                    self.hits.push(SnapHit {
                        point: p1_fin,
                        kind: SnapKind::Edge,
                        guides: Vec::new(),
                    });
                } else {
                    let kind = e1.align_kind();
                    self.hits.push(SnapHit {
                        point: p1_fin,
                        kind,
                        guides: vec![SnapGuide {
                            from: e1.guide_anchor_for(s1_fin),
                            to: p1_fin,
                            kind,
                        }],
                    });
                }
            } else {
                let kind = e1.align_kind();
                self.hits.push(SnapHit {
                    point: p1_fin,
                    kind,
                    guides: vec![SnapGuide {
                        from: e1.guide_anchor_for(s1_fin),
                        to: p1_fin,
                        kind,
                    }],
                });
            }
            return (out_dx, out_dy);
        }

        // 3. Grid fallback (preserves exact current grid snapping behavior!)
        let mut out_dx = dx;
        let mut out_dy = dy;
        let mut snapped_x = false;
        let mut snapped_y = false;
        if let Some(gx) = self.nearest_grid_scalar(moved.x) {
            out_dx += gx - moved.x;
            snapped_x = true;
        }
        if let Some(gy) = self.nearest_grid_scalar(moved.y) {
            out_dy += gy - moved.y;
            snapped_y = true;
        }
        if snapped_x || snapped_y {
            self.hits.push(SnapHit {
                point: Vec2::new(bbox0.x + out_dx, bbox0.y + out_dy),
                kind: SnapKind::Grid,
                guides: Vec::new(),
            });
        }

        (out_dx, out_dy)
    }
}

fn dx_or_dy_from_grid(origin_coord: f64, grid_val: f64) -> f64 {
    grid_val - origin_coord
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

        // Collect all edges within tolerance of `p`:
        // - Infinite extension line when `edge.shoots_line == true`
        // - Finite edge segment `[a, b]` ALWAYS (so Free-Draw vertices still snap to another
        //   Free-Draw room's edges even when `FREE_DRAW_SHOOT_SNAP_LINES == false`!).
        let mut active: Vec<(SnapEdge, Vec2, f64, f64, bool)> = Vec::new(); // (edge, proj, s, dist, on_segment)
        for &edge in &self.edges {
            let (seg_proj, seg_s, seg_d) = edge.project_segment(p);
            if seg_d <= self.tol_world {
                active.push((edge, seg_proj, seg_s, seg_d, true));
            } else if edge.shoots_line {
                let (line_proj, line_s, line_d) = edge.project_line(p);
                if line_d <= self.tol_world {
                    active.push((edge, line_proj, line_s, line_d, false));
                }
            }
        }

        // 2. Intersection of TWO non-parallel edge-extension lines / edge segments!
        let mut best_ix: Option<(f64, Vec2, SnapEdge, f64, SnapEdge, f64)> = None;
        for i in 0..active.len() {
            for j in (i + 1)..active.len() {
                let e1 = active[i].0;
                let e2 = active[j].0;
                if let Some((ix, s1, s2)) = e1.intersect_line(e2) {
                    if !e1.shoots_line && (s1 < -self.tol_world || s1 > e1.len + self.tol_world) {
                        continue;
                    }
                    if !e2.shoots_line && (s2 < -self.tol_world || s2 > e2.len + self.tol_world) {
                        continue;
                    }
                    let d = p.dist(ix);
                    if d <= self.tol_world * 1.45 && best_ix.is_none_or(|(bd, _, _, _, _, _)| d < bd)
                    {
                        best_ix = Some((d, ix, e1, s1, e2, s2));
                    }
                }
            }
        }
        if let Some((_, ix, e1, s1, e2, s2)) = best_ix {
            let mut guides = Vec::new();
            if e1.shoots_line || s1 < 0.0 || s1 > e1.len {
                guides.push(SnapGuide {
                    from: e1.guide_anchor_for(s1),
                    to: ix,
                    kind: e1.align_kind(),
                });
            }
            if e2.shoots_line || s2 < 0.0 || s2 > e2.len {
                guides.push(SnapGuide {
                    from: e2.guide_anchor_for(s2),
                    to: ix,
                    kind: e2.align_kind(),
                });
            }
            let kind = if e1.shoots_line {
                e1.align_kind()
            } else if e2.shoots_line {
                e2.align_kind()
            } else {
                SnapKind::Edge
            };
            self.hits.push(SnapHit {
                point: ix,
                kind,
                guides,
            });
            return ix;
        }

        // 3. Direct finite edge-segment snap (closest point on any geometry wall segment)
        if let Some((edge, proj, s, _, _)) = active
            .iter()
            .filter(|a| a.4)
            .min_by(|a, b| a.3.total_cmp(&b.3))
            .copied()
        {
            let (final_pt, _) = self.snap_point_on_edge_to_grid(edge, proj, s);
            // Keep finite edge snap strictly within the segment bounds!
            let (clamped_pt, _, _) = edge.project_segment(final_pt);
            self.hits.push(SnapHit {
                point: clamped_pt,
                kind: SnapKind::Edge,
                guides: Vec::new(),
            });
            return clamped_pt;
        }

        // 4. Single edge-extension snapping line (vertical, horizontal, rotated, or sloped!)
        if let Some((edge, proj, s, _, _)) = active
            .iter()
            .filter(|a| a.0.shoots_line)
            .min_by(|a, b| a.3.total_cmp(&b.3))
            .copied()
        {
            let (final_pt, final_s) = self.snap_point_on_edge_to_grid(edge, proj, s);
            let kind = edge.align_kind();
            self.hits.push(SnapHit {
                point: final_pt,
                kind,
                guides: vec![SnapGuide {
                    from: edge.guide_anchor_for(final_s),
                    to: final_pt,
                    kind,
                }],
            });
            return final_pt;
        }

        // 5. World Grid fallback (preserves exact current grid snapping behavior!)
        let mut sx = p.x;
        let mut sy = p.y;
        let mut got_grid = false;
        if let Some(gx) = self.nearest_grid_scalar(sx) {
            sx = gx;
            got_grid = true;
        }
        if let Some(gy) = self.nearest_grid_scalar(sy) {
            sy = gy;
            got_grid = true;
        }
        let out = Vec2::new(sx, sy);
        if got_grid {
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
        let (origin, dir) = match axis {
            Axis::X => (Vec2::new(0.0, other_coord), Vec2::new(1.0, 0.0)),
            Axis::Y => (Vec2::new(other_coord, 0.0), Vec2::new(0.0, 1.0)),
        };
        self.snap_along_axis(origin, dir, val, 0.0, f64::NEG_INFINITY, f64::INFINITY)
    }

    fn snap_along_axis(
        &mut self,
        origin: Vec2,
        dir: Vec2,
        raw_dist: f64,
        half_span: f64,
        min_dist: f64,
        max_dist: f64,
    ) -> f64 {
        if !self.enabled {
            return raw_dist;
        }
        let len = dir.x.hypot(dir.y);
        if len <= 1e-12 {
            return raw_dist;
        }
        let dir = Vec2::new(dir.x / len, dir.y / len);
        let perp = Vec2::new(-dir.y, dir.x);

        // 1. Direct edge-contact snap: any candidate Vertex / Midpoint / Center physically
        // touching the moving edge segment (within `half_span + tol_world` perpendicular).
        let mut best_contact: Option<(u8, f64, f64, CandidatePoint)> = None;
        for &cand in &self.candidates {
            let rel_x = cand.pos.x - origin.x;
            let rel_y = cand.pos.y - origin.y;
            let cand_dist = rel_x * dir.x + rel_y * dir.y;
            if cand_dist < min_dist - 1e-6 || cand_dist > max_dist + 1e-6 {
                continue;
            }
            let d = (cand_dist - raw_dist).abs();
            if d <= self.tol_world {
                let perp_offset = (rel_x * perp.x + rel_y * perp.y).abs();
                if perp_offset <= half_span + self.tol_world {
                    let better = match best_contact {
                        None => true,
                        Some((bp, bd, _, _)) => {
                            cand.priority < bp || (cand.priority == bp && d < bd)
                        }
                    };
                    if better {
                        best_contact = Some((cand.priority, d, cand_dist, cand));
                    }
                }
            }
        }
        if let Some((_, _, cand_dist, cand)) = best_contact {
            self.hits.push(SnapHit {
                point: cand.pos,
                kind: cand.kind,
                guides: Vec::new(),
            });
            return cand_dist;
        }

        // 2. Edge-extension lines & finite geometry edges!
        //    Every straight edge of Rect, Tri, L (and Poly when FREE_DRAW_SHOOT_SNAP_LINES)
        //    shoots out an infinite snapping line in its own orientation (orthogonal, rotated,
        //    or sloped!). Moving handle AND both moving corners snap to all of them.
        let anchors = if half_span > 1e-6 {
            vec![
                origin,
                Vec2::new(origin.x + perp.x * half_span, origin.y + perp.y * half_span),
                Vec2::new(origin.x - perp.x * half_span, origin.y - perp.y * half_span),
            ]
        } else {
            vec![origin]
        };

        struct AxisEdgeSnap {
            tier: u8,
            dist: f64,
            anchor_idx: usize,
            snapped_dist: f64,
            hit_pt: Vec2,
            guide: Option<SnapGuide>,
            kind: SnapKind,
        }
        // tier 0 = parallel wall alignment, tier 1 = finite edge hit / extension line intersection
        let mut best_edge_hit: Option<AxisEdgeSnap> = None;
        let consider = |best: &mut Option<AxisEdgeSnap>, cand: AxisEdgeSnap| {
            let better = match best {
                None => true,
                Some(b) => {
                    cand.tier < b.tier
                        || (cand.tier == b.tier
                            && (cand.dist + 1e-4 < b.dist
                                || ((cand.dist - b.dist).abs() <= 1e-4
                                    && cand.anchor_idx < b.anchor_idx)))
                }
            };
            if better {
                *best = Some(cand);
            }
        };

        for &edge in &self.edges {
            // (a) Wall parallel to our moving wall (perpendicular to `dir`, ~0.5° tol) -> exact collinear snap!
            if (edge.dir.x * dir.x + edge.dir.y * dir.y).abs() <= 0.009 {
                let wall_dist =
                    (edge.a.x - origin.x) * dir.x + (edge.a.y - origin.y) * dir.y;
                if wall_dist >= min_dist - 1e-6 && wall_dist <= max_dist + 1e-6 {
                    let d = (wall_dist - raw_dist).abs();
                    if d <= self.tol_world {
                        let edge_mid = Vec2::new(
                            origin.x + dir.x * wall_dist,
                            origin.y + dir.y * wall_dist,
                        );
                        let (_, s_mid, _) = edge.project_line(edge_mid);
                        let on_seg = s_mid >= -half_span - self.tol_world
                            && s_mid <= edge.len + half_span + self.tol_world;
                        if edge.shoots_line || on_seg {
                            let src_pt = edge.guide_anchor_for(s_mid);
                            let kind = if edge.shoots_line {
                                edge.align_kind()
                            } else {
                                SnapKind::Edge
                            };
                            let guide = edge.shoots_line.then_some(SnapGuide {
                                from: src_pt,
                                to: edge_mid,
                                kind,
                            });
                            consider(
                                &mut best_edge_hit,
                                AxisEdgeSnap {
                                    tier: 0,
                                    dist: d,
                                    anchor_idx: 0,
                                    snapped_dist: wall_dist,
                                    hit_pt: edge_mid,
                                    guide,
                                    kind,
                                },
                            );
                        }
                    }
                }
                continue;
            }

            // (b) Oblique / perpendicular edge shooting out a snapping line (e.g. rotated rect edge,
            //     triangle hypotenuse, diagonal free-draw edge, or vertical/horizontal wall).
            let cross = dir.x * edge.dir.y - dir.y * edge.dir.x;
            if cross.abs() <= 0.08 {
                continue;
            }
            for (a_idx, &anchor) in anchors.iter().enumerate() {
                let dx = edge.a.x - anchor.x;
                let dy = edge.a.y - anchor.y;
                let t = (dx * edge.dir.y - dy * edge.dir.x) / cross;
                if t < min_dist - 1e-6 || t > max_dist + 1e-6 {
                    continue;
                }
                let d = (t - raw_dist).abs();
                if d > self.tol_world {
                    continue;
                }
                let u = (dx * dir.y - dy * dir.x) / cross;
                let on_seg = u >= -self.tol_world && u <= edge.len + self.tol_world;
                if !edge.shoots_line && !on_seg {
                    continue;
                }
                let q = Vec2::new(anchor.x + dir.x * t, anchor.y + dir.y * t);
                let (kind, guide) = if !edge.shoots_line {
                    (SnapKind::Edge, None)
                } else {
                    let k = edge.align_kind();
                    (
                        k,
                        Some(SnapGuide {
                            from: edge.guide_anchor_for(u),
                            to: q,
                            kind: k,
                        }),
                    )
                };
                consider(
                    &mut best_edge_hit,
                    AxisEdgeSnap {
                        tier: 1,
                        dist: d,
                        anchor_idx: a_idx,
                        snapped_dist: t,
                        hit_pt: q,
                        guide,
                        kind,
                    },
                );
            }
        }

        if let Some(hit) = best_edge_hit {
            self.hits.push(SnapHit {
                point: hit.hit_pt,
                kind: hit.kind,
                guides: hit.guide.into_iter().collect(),
            });
            return hit.snapped_dist;
        }

        // 3. World grid line fallback (consistent across 0° and any rotation, no extra bracket!).
        if let Some(step) = self.grid_step {
            let mut best_grid: Option<(f64, f64)> = None;
            if dir.x.abs() > 1e-6 {
                let raw_x = origin.x + dir.x * raw_dist;
                let gx = (raw_x / step).round() * step;
                let t = (gx - origin.x) / dir.x;
                let d = (t - raw_dist).abs();
                if d <= self.tol_world && t >= min_dist - 1e-6 && t <= max_dist + 1e-6 {
                    best_grid = Some((d, t));
                }
            }
            if dir.y.abs() > 1e-6 {
                let raw_y = origin.y + dir.y * raw_dist;
                let gy = (raw_y / step).round() * step;
                let t = (gy - origin.y) / dir.y;
                let d = (t - raw_dist).abs();
                if d <= self.tol_world
                    && t >= min_dist - 1e-6
                    && t <= max_dist + 1e-6
                    && best_grid.is_none_or(|(bd, _)| d < bd)
                {
                    best_grid = Some((d, t));
                }
            }

            if let Some((_, snapped_dist)) = best_grid {
                let hit_pt = Vec2::new(
                    origin.x + dir.x * snapped_dist,
                    origin.y + dir.y * snapped_dist,
                );
                self.hits.push(SnapHit {
                    point: hit_pt,
                    kind: SnapKind::Grid,
                    guides: Vec::new(),
                });
                return snapped_dist;
            }
        }

        raw_dist
    }

    fn snap_radius(&mut self, r: f64, center: Vec2) -> f64 {
        if !self.enabled {
            return r;
        }
        // Keep Circle radius snapping behavior: align handle point (cx + r, cy) or grid step.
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
        let len = dir_x.hypot(dir_y);
        if len <= 1e-12 {
            return projected;
        }
        let dir = Vec2::new(dir_x / len, dir_y / len);
        let raw_t = (projected.x - origin.x) * dir.x + (projected.y - origin.y) * dir.y;
        let snapped_t = self.snap_along_axis(
            origin,
            dir,
            raw_t,
            0.0,
            f64::NEG_INFINITY,
            f64::INFINITY,
        );
        Vec2::new(origin.x + dir.x * snapped_t, origin.y + dir.y * snapped_t)
    }
}
