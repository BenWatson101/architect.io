//! Pure renderer-agnostic Editor state machine.
//!
//! Owns active project, floor navigation, per-floor viewports, multi-selection,
//! tool & drag state, shape-generic resize/draw/move pipeline, multi-floor Option B
//! presence actions, floor-local layer ordering, colour/category edits, and history.

use crate::color::{normalize_hex, MAX_PALETTE, MAX_RECENTS};
use crate::geometry::{
    closest_point_on_segment, normalize_angle_rad, polygon_area, polygon_is_simple,
    polyline_segment_intersects_existing, project_point_to_segment, rotate_pt, snap_angle_45,
    Handle, HandleId, NoSnap, AREA_EPS, MIN_DIM, MIN_POLY_AREA,
};
use crate::history::HistoryStack;
use crate::model::{
    now_ms, Annotation, AnnotationKind, AppSettings, ArrowEnd, BBox, Category, Floor, Footprint,
    LeaderAnchorMode, LeaderAttachment, Presence, PresenceRole, Project, ShapeGeometry, ShapeKind,
    SymbolKind, Vec2,
};
use crate::snap::{SnapContext, SnapHit, SnapKind};
use std::collections::{HashMap, HashSet};

/// Pixels per meter at 100% zoom.
pub const BASE_PX_PER_M: f64 = 40.0;
pub const MIN_ZOOM_PCT: f64 = 5.0;
pub const MAX_ZOOM_PCT: f64 = 800.0;
pub const HANDLE_HIT_RADIUS_PX: f64 = 9.0;
pub const SHAPE_EDGE_HIT_PX: f64 = 6.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Select,
    Rect,
    Circle,
    Tri,
    L,
    FreeDraw,
    AnnotLine,
    AnnotText,
    AnnotScribble,
    AnnotHighlighter,
    AnnotSymbol,
}

impl Tool {
    pub fn draw_kind(self) -> Option<ShapeKind> {
        match self {
            Tool::Rect => Some(ShapeKind::Rect),
            Tool::Circle => Some(ShapeKind::Circle),
            Tool::Tri => Some(ShapeKind::Tri),
            Tool::L => Some(ShapeKind::L),
            _ => None,
        }
    }

    pub fn is_annotation(self) -> bool {
        matches!(
            self,
            Tool::AnnotLine
                | Tool::AnnotText
                | Tool::AnnotScribble
                | Tool::AnnotHighlighter
                | Tool::AnnotSymbol
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Rect => "Rectangle",
            Tool::Circle => "Circle",
            Tool::Tri => "Triangle",
            Tool::L => "L-Room",
            Tool::FreeDraw => "Free-Draw",
            Tool::AnnotLine => "Line / Arrow",
            Tool::AnnotText => "Text Note",
            Tool::AnnotScribble => "Scribble",
            Tool::AnnotHighlighter => "Highlighter",
            Tool::AnnotSymbol => "Symbol",
        }
    }
}

/// Active defaults used when drawing new annotations on any floor.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnotationToolConfig {
    pub color: String,
    pub stroke_width: f64,
    pub highlighter_color: String,
    pub highlighter_width: f64,
    pub start_arrow: ArrowEnd,
    pub end_arrow: ArrowEnd,
    pub line_dashed: bool,
    pub text_size: f64,
    pub text_bold: bool,
    pub text_has_leader: bool,
    pub text_leader_arrow: ArrowEnd,
    pub symbol: SymbolKind,
    pub symbol_filled: bool,
}

impl Default for AnnotationToolConfig {
    fn default() -> Self {
        Self {
            color: "#DC2626".into(),
            stroke_width: 2.4,
            highlighter_color: "#FDE047".into(),
            highlighter_width: 16.0,
            start_arrow: ArrowEnd::None,
            end_arrow: ArrowEnd::FilledArrow,
            line_dashed: false,
            text_size: 14.0,
            text_bold: false,
            text_has_leader: false,
            text_leader_arrow: ArrowEnd::FilledArrow,
            symbol: SymbolKind::BreakArrow,
            symbol_filled: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnnotHandle {
    LineStart,
    LineEnd,
    SymbolCornerSE,
    SymbolRotate,
    LeaderTip,
    /// Dedicated move handle beside an unattached-leader text box: drags ONLY the text position
    /// while leaving the leader tip fixed in world space.
    TextMoveOnly,
}

#[derive(Debug, Clone)]
pub struct FreeDrawDraft {
    pub pts: Vec<Vec2>,
    pub preview_pt: Option<Vec2>,
    pub closing_hover: bool,
    pub invalid_segment: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerAction {
    BringToFront,
    BringForward,
    SendBackward,
    SendToBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub message: String,
    pub level: ToastLevel,
}

impl Toast {
    pub fn info(msg: impl Into<String>) -> Self {
        Self { message: msg.into(), level: ToastLevel::Info }
    }
    pub fn success(msg: impl Into<String>) -> Self {
        Self { message: msg.into(), level: ToastLevel::Success }
    }
    pub fn warning(msg: impl Into<String>) -> Self {
        Self { message: msg.into(), level: ToastLevel::Warning }
    }
    pub fn error(msg: impl Into<String>) -> Self {
        Self { message: msg.into(), level: ToastLevel::Error }
    }
}

/// Infinite-canvas per-floor viewport.
/// `screen = world * zoom + (pan_x, pan_y)` in canvas-local logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub pan_x: f64,
    pub pan_y: f64,
    /// Pixels per meter (`BASE_PX_PER_M` = 100%).
    pub zoom: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            pan_x: 80.0,
            pan_y: 80.0,
            zoom: BASE_PX_PER_M,
        }
    }
}

impl Viewport {
    pub fn zoom_pct(self) -> f64 {
        (self.zoom / BASE_PX_PER_M) * 100.0
    }

    pub fn set_zoom_clamped(&mut self, px_per_m: f64) {
        let min_z = BASE_PX_PER_M * (MIN_ZOOM_PCT / 100.0);
        let max_z = BASE_PX_PER_M * (MAX_ZOOM_PCT / 100.0);
        self.zoom = px_per_m.clamp(min_z, max_z);
    }

    pub fn w2s(self, world: Vec2) -> (f32, f32) {
        (
            (world.x * self.zoom + self.pan_x) as f32,
            (world.y * self.zoom + self.pan_y) as f32,
        )
    }

    pub fn s2w(self, screen_x: f64, screen_y: f64) -> Vec2 {
        Vec2::new((screen_x - self.pan_x) / self.zoom, (screen_y - self.pan_y) / self.zoom)
    }

    /// Zoom around a specific canvas-local pixel coordinate so the world point under cursor stays fixed.
    pub fn zoom_at(&mut self, screen_x: f64, screen_y: f64, factor: f64) {
        let anchor_world = self.s2w(screen_x, screen_y);
        self.set_zoom_clamped(self.zoom * factor);
        self.pan_x = screen_x - anchor_world.x * self.zoom;
        self.pan_y = screen_y - anchor_world.y * self.zoom;
    }

    /// Fit plan bounding box into the canvas, capped at 100% (empty floor snaps to 100% centered on origin).
    pub fn fit_bounds(&mut self, bounds: Option<BBox>, canvas_w: f64, canvas_h: f64) {
        let cw = canvas_w.max(200.0);
        let ch = canvas_h.max(200.0);
        let Some(bb) = bounds else {
            self.zoom = BASE_PX_PER_M;
            self.pan_x = cw * 0.5;
            self.pan_y = ch * 0.5;
            return;
        };

        let pad = 64.0;
        let avail_w = (cw - 2.0 * pad).max(80.0);
        let avail_h = (ch - 2.0 * pad).max(80.0);
        let raw_zoom = (avail_w / bb.w.max(1.0)).min(avail_h / bb.h.max(1.0));
        // Fit never zooms past 100% (tldraw / v11 rule).
        let capped = raw_zoom.min(BASE_PX_PER_M);
        self.set_zoom_clamped(capped);
        let center = bb.center();
        self.pan_x = cw * 0.5 - center.x * self.zoom;
        self.pan_y = ch * 0.5 - center.y * self.zoom;
    }
}

#[derive(Debug, Clone)]
pub enum DragGesture {
    Move {
        p0: Vec2,
        anchor_fp_id: String,
        orig_geoms: Vec<(String, ShapeGeometry)>,
        pre_snapshot: Project,
        moved: bool,
    },
    Resize {
        p0: Vec2,
        fp_id: String,
        handle: HandleId,
        g0: ShapeGeometry,
        pre_snapshot: Project,
        moved: bool,
    },
    Rotate {
        fp_id: String,
        pivot: Vec2,
        base_angle: f64,
        start_pointer_angle: f64,
        g0: ShapeGeometry,
        pre_snapshot: Project,
        moved: bool,
        live_angle_rad: f64,
        snapped_45: bool,
    },
    Draw {
        kind: ShapeKind,
        start: Vec2,
        current: ShapeGeometry,
    },
    Marquee {
        start: Vec2,
        current: Vec2,
        additive: bool,
        dragged: bool,
    },
    Pan {
        last_screen: Vec2,
    },
    AnnotDrawLine {
        start: Vec2,
        current: Vec2,
    },
    AnnotDrawScribble {
        pts: Vec<Vec2>,
        highlighter: bool,
    },
    AnnotDrawSymbol {
        start: Vec2,
        current: Vec2,
        dragged: bool,
    },
    AnnotMove {
        p0: Vec2,
        origs: Vec<(String, Annotation)>,
        pre_snapshot: Project,
        moved: bool,
    },
    AnnotHandleDrag {
        annot_id: String,
        handle: AnnotHandle,
        p0: Vec2,
        orig: Annotation,
        pre_snapshot: Project,
        moved: bool,
        snapped_45: bool,
    },
}

/// Numeric geometry edits emitted by the inspector's precise keyboard fields.
#[derive(Debug, Clone)]
pub enum GeometryNumericEdit {
    RectX(f64),
    RectY(f64),
    RectW(f64),
    RectH(f64),
    CircleCx(f64),
    CircleCy(f64),
    CircleR(f64),
    TriVertex { index: usize, x: Option<f64>, y: Option<f64> },
    LX(f64),
    LY(f64),
    LW(f64),
    LH(f64),
    LLegW(f64),
    LLegH(f64),
    RotationDeg(f64),
}

#[derive(Debug, Clone)]
pub struct EditorState {
    pub project: Project,
    pub active_floor_id: String,
    pub tool: Tool,
    /// Selected presence IDs on the current floor; first element is the anchor.
    pub selection: Vec<String>,
    pub hovered_presence_id: Option<String>,
    pub hovered_handle: Option<Handle>,
    /// Active Free-Draw boundary sketch (Revit-style polyline before auto-closing).
    pub free_draw_draft: Option<FreeDrawDraft>,
    /// Footprint ID currently in double-click polygon vertex-edit mode.
    pub editing_poly_fp_id: Option<String>,
    pub hovered_poly_edge: Option<usize>,
    pub poly_drag_rejected: bool,
    /// Selected / hovered per-floor annotation IDs (first element is anchor; mutually exclusive with room selection).
    pub selected_annotations: Vec<String>,
    pub hovered_annotation_id: Option<String>,
    pub hovered_annot_handle: Option<AnnotHandle>,
    pub annot_config: AnnotationToolConfig,
    /// Pending inline text placement world coordinate (set when user clicks with AnnotText tool).
    pub pending_text_placement: Option<Vec2>,
    pub viewports: HashMap<String, Viewport>,
    pub fitted_floors: HashSet<String>,
    pub trace_below: bool,
    pub gesture: Option<DragGesture>,
    pub active_snaps: Vec<SnapHit>,
    pub live_drift: Option<f64>,
    pub cursor_world: Option<Vec2>,
    pub cursor_screen: Option<(f32, f32)>,
    pub alt_held: bool,
    pub shift_held: bool,
    pub space_held: bool,
    pub history: HistoryStack,
    pub dirty: bool,
    pub revision: u64,
    pub lock_explained_once: bool,
    /// Live fill colour preview applied visually on selected rooms while custom picker is open.
    pub preview_fill_hex: Option<String>,
}

impl EditorState {
    pub fn open(project: Project) -> Self {
        let active_floor_id = project
            .floors
            .first()
            .map(|f| f.id.clone())
            .unwrap_or_default();
        Self {
            project,
            active_floor_id,
            tool: Tool::Select,
            selection: Vec::new(),
            hovered_presence_id: None,
            hovered_handle: None,
            free_draw_draft: None,
            editing_poly_fp_id: None,
            hovered_poly_edge: None,
            poly_drag_rejected: false,
            selected_annotations: Vec::new(),
            hovered_annotation_id: None,
            hovered_annot_handle: None,
            annot_config: AnnotationToolConfig::default(),
            pending_text_placement: None,
            viewports: HashMap::new(),
            fitted_floors: HashSet::new(),
            trace_below: false,
            gesture: None,
            active_snaps: Vec::new(),
            live_drift: None,
            cursor_world: None,
            cursor_screen: None,
            alt_held: false,
            shift_held: false,
            space_held: false,
            history: HistoryStack::default(),
            dirty: false,
            revision: 0,
            lock_explained_once: false,
            preview_fill_hex: None,
        }
    }

    pub fn active_floor(&self) -> Option<&Floor> {
        self.project.floor(&self.active_floor_id)
    }

    pub fn viewport(&self) -> Viewport {
        self.viewports
            .get(&self.active_floor_id)
            .copied()
            .unwrap_or_default()
    }

    pub fn viewport_mut(&mut self) -> &mut Viewport {
        self.viewports
            .entry(self.active_floor_id.clone())
            .or_default()
    }

    pub fn floor_bounds(&self, floor_id: &str) -> Option<BBox> {
        let floor = self.project.floor(floor_id)?;
        let mut acc: Option<BBox> = None;
        for pr in &floor.rooms {
            if let Some(fp) = self.project.footprint(&pr.fp_id) {
                let bb = fp.geometry.bbox();
                acc = Some(match acc {
                    None => bb,
                    Some(prev) => prev.union(bb),
                });
            }
        }
        for an in &floor.annotations {
            let bb = an.bbox_in_project(&self.project, floor_id);
            acc = Some(match acc {
                None => bb,
                Some(prev) => prev.union(bb),
            });
        }
        acc
    }

    pub fn ensure_floor_fitted(&mut self, canvas_w: f64, canvas_h: f64) {
        if !self.fitted_floors.contains(&self.active_floor_id) && canvas_w > 40.0 && canvas_h > 40.0 {
            self.fit_view(canvas_w, canvas_h);
        }
    }

    pub fn fit_view(&mut self, canvas_w: f64, canvas_h: f64) {
        let bounds = self.floor_bounds(&self.active_floor_id);
        self.viewport_mut().fit_bounds(bounds, canvas_w, canvas_h);
        self.fitted_floors.insert(self.active_floor_id.clone());
    }

    pub fn is_dragging(&self) -> bool {
        self.gesture.is_some()
    }

    /// True only when an active pointer drag is actively mutating geometry (not plain click/pan/marquee).
    pub fn is_mutating_drag(&self) -> bool {
        matches!(
            self.gesture,
            Some(DragGesture::Move { moved: true, .. })
                | Some(DragGesture::Resize { moved: true, .. })
                | Some(DragGesture::Rotate { moved: true, .. })
                | Some(DragGesture::Draw { .. })
                | Some(DragGesture::AnnotDrawLine { .. })
                | Some(DragGesture::AnnotDrawScribble { .. })
                | Some(DragGesture::AnnotDrawSymbol { .. })
                | Some(DragGesture::AnnotMove { moved: true, .. })
                | Some(DragGesture::AnnotHandleDrag { moved: true, .. })
        )
    }

    pub fn anchor_annotation_id(&self) -> Option<&str> {
        self.selected_annotations.first().map(String::as_str)
    }

    pub fn is_annotation_selected(&self, id: &str) -> bool {
        self.selected_annotations.iter().any(|x| x == id)
    }

    pub fn selected_annotation(&self) -> Option<&Annotation> {
        let id = self.anchor_annotation_id()?;
        self.active_floor()?
            .annotations
            .iter()
            .find(|a| a.id == id)
    }

    /// World-space interactive handles for a single selected annotation (using default 1.0 text scale).
    pub fn active_annot_handles(&self) -> Vec<(AnnotHandle, Vec2)> {
        self.active_annot_handles_scaled(1.0)
    }

    /// World-space interactive handles for a single selected annotation, accounting for annotative text scale.
    pub fn active_annot_handles_scaled(&self, text_scale: f64) -> Vec<(AnnotHandle, Vec2)> {
        if self.selected_annotations.len() != 1 {
            return Vec::new();
        }
        if self.tool != Tool::Select && self.tool != Tool::AnnotText {
            return Vec::new();
        }
        let Some(an) = self.selected_annotation() else {
            return Vec::new();
        };
        let z = self.viewport().zoom.max(1e-3);
        match &an.kind {
            AnnotationKind::Line { start, end, .. } if self.tool == Tool::Select => vec![
                (AnnotHandle::LineStart, *start),
                (AnnotHandle::LineEnd, *end),
            ],
            AnnotationKind::Symbol {
                cx,
                cy,
                w,
                h,
                rotation,
                ..
            } if self.tool == Tool::Select => {
                let pivot = Vec2::new(*cx, *cy);
                let corner = rotate_pt(Vec2::new(cx + w * 0.5, cy + h * 0.5), pivot, *rotation);
                let top = rotate_pt(Vec2::new(*cx, cy - h * 0.5), pivot, *rotation);
                let up = Vec2::new(rotation.sin(), -rotation.cos());
                let off = 22.0 / z;
                let rot_pos = Vec2::new(top.x + up.x * off, top.y + up.y * off);
                vec![
                    (AnnotHandle::SymbolCornerSE, corner),
                    (AnnotHandle::SymbolRotate, rot_pos),
                ]
            }
            AnnotationKind::Text {
                pos,
                content,
                font_size,
                has_leader: true,
                leader_attach,
                ..
            } => {
                let Some(tip) = an.resolved_leader_tip(&self.project, &self.active_floor_id) else {
                    return Vec::new();
                };
                let mut out = vec![(AnnotHandle::LeaderTip, tip)];
                // When the leader is NOT attached to geometry, show a dedicated move-text-only
                // handle right beside the text box (opposite the leader side) so the user can
                // reposition the text independently without moving the leader tip in space.
                if leader_attach.is_none() {
                    let eff_fs = (*font_size * text_scale).clamp(5.0, 144.0);
                    let text_hw =
                        ((content.chars().count().max(3) as f64 * eff_fs * 0.62) * 0.5 / z)
                            .max(0.25);
                    let side = if tip.x >= pos.x { -1.0 } else { 1.0 };
                    let drag_pos = Vec2::new(pos.x + side * (text_hw + 18.0 / z), pos.y);
                    out.push((AnnotHandle::TextMoveOnly, drag_pos));
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// Anchor presence on the current floor (first selected item).
    pub fn anchor_presence(&self) -> Option<&Presence> {
        let anchor_id = self.selection.first()?;
        let floor = self.active_floor()?;
        floor.rooms.iter().find(|p| &p.id == anchor_id)
    }

    pub fn anchor_footprint(&self) -> Option<&Footprint> {
        let pr = self.anchor_presence()?;
        self.project.footprint(&pr.fp_id)
    }

    /// Distinct footprint IDs currently selected on the active floor (preserving selection order).
    pub fn selected_footprint_ids(&self) -> Vec<String> {
        let Some(floor) = self.active_floor() else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for pr_id in &self.selection {
            if let Some(pr) = floor.rooms.iter().find(|p| &p.id == pr_id)
                && seen.insert(pr.fp_id.clone()) {
                    out.push(pr.fp_id.clone());
                }
        }
        out
    }

    pub fn is_presence_selected(&self, pr_id: &str) -> bool {
        self.selection.iter().any(|id| id == pr_id)
    }

    pub fn is_footprint_selected(&self, fp_id: &str) -> bool {
        let Some(floor) = self.active_floor() else {
            return false;
        };
        self.selection.iter().any(|pr_id| {
            floor
                .rooms
                .iter()
                .find(|p| &p.id == pr_id)
                .is_some_and(|p| p.fp_id == fp_id)
        })
    }

    /// Single-room resize & rotation handles (multi-resize is explicitly out of scope).
    pub fn active_handles(&self) -> Vec<Handle> {
        if self.selection.len() != 1 || self.tool != Tool::Select {
            return Vec::new();
        }
        let Some(fp) = self.anchor_footprint() else {
            return Vec::new();
        };
        let poly_edit = self.editing_poly_fp_id.as_deref() == Some(fp.id.as_str());
        fp.geometry
            .handles(fp.area_lock, self.viewport().zoom, poly_edit)
    }

    pub fn is_editing_poly(&self, fp_id: &str) -> bool {
        self.editing_poly_fp_id.as_deref() == Some(fp_id)
    }

    pub fn enter_poly_vertex_edit(&mut self, fp_id: &str) -> bool {
        let is_poly = self
            .project
            .footprint(fp_id)
            .is_some_and(|fp| matches!(fp.geometry, ShapeGeometry::Poly { .. }));
        if !is_poly {
            return false;
        }
        self.cancel_gesture();
        self.tool = Tool::Select;
        self.selected_annotations.clear();
        self.editing_poly_fp_id = Some(fp_id.to_string());
        self.poly_drag_rejected = false;
        if let Some(pr_id) = self
            .active_floor()
            .and_then(|f| f.rooms.iter().find(|r| r.fp_id == fp_id))
            .map(|r| r.id.clone())
        {
            self.selection = vec![pr_id];
        }
        true
    }

    pub fn exit_poly_vertex_edit(&mut self) {
        self.editing_poly_fp_id = None;
        self.hovered_poly_edge = None;
        self.poly_drag_rejected = false;
    }

    /// Hit-test vertices of the actively vertex-edited Free-Draw polygon.
    pub fn hit_test_poly_vertex(&self, screen_x: f64, screen_y: f64) -> Option<usize> {
        let fp_id = self.editing_poly_fp_id.as_deref()?;
        let ShapeGeometry::Poly { pts } = &self.project.footprint(fp_id)?.geometry else {
            return None;
        };
        let vp = self.viewport();
        let mut best: Option<(f64, usize)> = None;
        for (i, &pt) in pts.iter().enumerate() {
            let (sx, sy) = vp.w2s(pt);
            let d = (f64::from(sx) - screen_x).hypot(f64::from(sy) - screen_y);
            if d <= 10.5 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, i));
            }
        }
        best.map(|(_, i)| i)
    }

    /// Hit-test edges of the actively vertex-edited Free-Draw polygon.
    /// Returns `(edge_start_index, projected_world_point)`.
    pub fn hit_test_poly_edge(&self, screen_x: f64, screen_y: f64) -> Option<(usize, Vec2)> {
        let fp_id = self.editing_poly_fp_id.as_deref()?;
        let ShapeGeometry::Poly { pts } = &self.project.footprint(fp_id)?.geometry else {
            return None;
        };
        let n = pts.len();
        if n < 3 {
            return None;
        }
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        let tol_world = 9.0 / vp.zoom.max(1e-3);
        let mut best: Option<(f64, usize, Vec2)> = None;
        for i in 0..n {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            let (q, d) = closest_point_on_segment(world, a, b);
            if d <= tol_world && best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, i, q));
            }
        }
        best.map(|(_, i, q)| (i, q))
    }

    /// Insert a new vertex on edge `after_idx -> (after_idx+1)%n` of a Free-Draw polygon.
    pub fn insert_poly_vertex(
        &mut self,
        fp_id: &str,
        after_idx: usize,
        world_pt: Vec2,
    ) -> Result<Toast, String> {
        let Some(fp) = self.project.footprint(fp_id) else {
            return Err("Room not found".into());
        };
        let ShapeGeometry::Poly { pts } = &fp.geometry else {
            return Err("Only free-draw rooms support vertex editing".into());
        };
        let n = pts.len();
        if after_idx >= n {
            return Err("Invalid edge index".into());
        }
        let a = pts[after_idx];
        let b = pts[(after_idx + 1) % n];
        let (proj, _) = closest_point_on_segment(world_pt, a, b);
        if proj.dist(a) < 0.05 || proj.dist(b) < 0.05 {
            return Err("Point is too close to an existing vertex".into());
        }
        let mut next_pts = pts.clone();
        next_pts.insert(after_idx + 1, proj);
        if !polygon_is_simple(&next_pts) {
            return Err("Adding a vertex here would create overlapping lines".into());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.geometry = ShapeGeometry::Poly { pts: next_pts };
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::info("Vertex added (Ctrl+Z to undo)"))
    }

    /// Remove a vertex from a Free-Draw polygon (requires >= 4 vertices and non-self-intersecting result).
    pub fn remove_poly_vertex(&mut self, fp_id: &str, vertex_idx: usize) -> Result<Toast, String> {
        let Some(fp) = self.project.footprint(fp_id) else {
            return Err("Room not found".into());
        };
        let ShapeGeometry::Poly { pts } = &fp.geometry else {
            return Err("Only free-draw rooms support vertex editing".into());
        };
        if pts.len() <= 3 {
            return Err("A room must keep at least 3 vertices".into());
        }
        if vertex_idx >= pts.len() {
            return Err("Invalid vertex index".into());
        }
        let mut next_pts = pts.clone();
        next_pts.remove(vertex_idx);
        if !polygon_is_simple(&next_pts) || polygon_area(&next_pts) < MIN_POLY_AREA {
            return Err("Removing this vertex would cause lines to overlap".into());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.geometry = ShapeGeometry::Poly { pts: next_pts };
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::info("Vertex removed (Ctrl+Z to restore)"))
    }

    fn commit_snapshot(
        &mut self,
        before_project: Project,
        before_floor_id: String,
        after_floor_id: String,
    ) {
        self.sync_attached_leaders();
        self.project.updated_at_ms = now_ms();
        self.history
            .push(before_project, before_floor_id, after_floor_id);
        self.dirty = true;
        self.revision = self.revision.saturating_add(1);
    }

    /// Synchronize stored `leader_tip` coordinates for every attached text leader across all floors,
    /// cleanly detaching any leader whose referenced room was removed from that floor.
    pub fn sync_attached_leaders(&mut self) {
        let floor_ids: Vec<String> = self.project.floors.iter().map(|f| f.id.clone()).collect();
        for fl_id in floor_ids {
            let resolved: Vec<(usize, Option<Vec2>, bool)> = self
                .project
                .floor(&fl_id)
                .map(|fl| {
                    fl.annotations
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, an)| {
                            if let AnnotationKind::Text {
                                has_leader: true,
                                leader_attach: Some(att),
                                ..
                            } = &an.kind
                            {
                                let pt = att.resolve(&self.project, &fl_id);
                                Some((idx, pt, pt.is_none()))
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();

            if let Some(fl) = self.project.floor_mut(&fl_id) {
                for (idx, pt_opt, detach) in resolved {
                    if let Some(an) = fl.annotations.get_mut(idx)
                        && let AnnotationKind::Text {
                            leader_tip,
                            leader_attach,
                            ..
                        } = &mut an.kind
                    {
                        if detach {
                            *leader_attach = None;
                        } else if let Some(pt) = pt_opt {
                            *leader_tip = Some(pt);
                        }
                    }
                }
            }
        }
    }

    /// Snap a dragged text leader tip onto room geometry on the active floor
    /// (Vertex > Midpoint > Center > Edge / Circle Perimeter > Room Interior),
    /// returning `(world_point, attachment, snap_hits)`.
    pub fn snap_leader_to_geometry(
        &self,
        world: Vec2,
        allow_snap: bool,
    ) -> (Vec2, Option<LeaderAttachment>, Vec<SnapHit>) {
        if !allow_snap {
            return (world, None, Vec::new());
        }
        let Some(floor) = self.active_floor() else {
            return (world, None, Vec::new());
        };
        let zoom = self.viewport().zoom.max(1e-3);
        let pt_tol = 14.0 / zoom;
        let edge_tol = 12.0 / zoom;

        // 1. Vertices (highest priority)
        let mut best_v: Option<(f64, Vec2, String, usize)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            if let Some(poly) = fp.geometry.outline_polygon() {
                for (idx, &v) in poly.iter().enumerate() {
                    let d = world.dist(v);
                    if d <= pt_tol && best_v.as_ref().is_none_or(|b| d < b.0) {
                        best_v = Some((d, v, fp.id.clone(), idx));
                    }
                }
            }
        }
        if let Some((_, pt, fp_id, index)) = best_v {
            return (
                pt,
                Some(LeaderAttachment {
                    fp_id,
                    mode: LeaderAnchorMode::Vertex { index },
                }),
                vec![SnapHit {
                    point: pt,
                    kind: SnapKind::Vertex,
                    guides: Vec::new(),
                }],
            );
        }

        // 2. Edge midpoints
        let mut best_m: Option<(f64, Vec2, String, usize)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            if let Some(poly) = fp.geometry.outline_polygon() {
                let n = poly.len();
                for idx in 0..n {
                    let a = poly[idx];
                    let b = poly[(idx + 1) % n];
                    let mid = Vec2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
                    let d = world.dist(mid);
                    if d <= pt_tol && best_m.as_ref().is_none_or(|best| d < best.0) {
                        best_m = Some((d, mid, fp.id.clone(), idx));
                    }
                }
            }
        }
        if let Some((_, pt, fp_id, index)) = best_m {
            return (
                pt,
                Some(LeaderAttachment {
                    fp_id,
                    mode: LeaderAnchorMode::Edge { index, t: 0.5 },
                }),
                vec![SnapHit {
                    point: pt,
                    kind: SnapKind::Midpoint,
                    guides: Vec::new(),
                }],
            );
        }

        // 3. Room centers
        let mut best_c: Option<(f64, Vec2, String)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            let c = fp.geometry.center();
            let d = world.dist(c);
            if d <= pt_tol && best_c.as_ref().is_none_or(|best| d < best.0) {
                best_c = Some((d, c, fp.id.clone()));
            }
        }
        if let Some((_, pt, fp_id)) = best_c {
            return (
                pt,
                Some(LeaderAttachment {
                    fp_id,
                    mode: LeaderAnchorMode::Center,
                }),
                vec![SnapHit {
                    point: pt,
                    kind: SnapKind::Center,
                    guides: Vec::new(),
                }],
            );
        }

        // 4. Nearest point along any room edge or circle perimeter
        let mut best_e: Option<(f64, Vec2, LeaderAttachment)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            match &fp.geometry {
                ShapeGeometry::Circle { cx, cy, r } => {
                    let center = Vec2::new(*cx, *cy);
                    let dist_c = world.dist(center);
                    let d = (dist_c - *r).abs();
                    if d <= edge_tol && best_e.as_ref().is_none_or(|best| d < best.0) {
                        let ang = (world.y - cy).atan2(world.x - cx);
                        let pt = Vec2::new(cx + r * ang.cos(), cy + r * ang.sin());
                        best_e = Some((
                            d,
                            pt,
                            LeaderAttachment {
                                fp_id: fp.id.clone(),
                                mode: LeaderAnchorMode::CirclePerimeter { angle_rad: ang },
                            },
                        ));
                    }
                }
                _ => {
                    if let Some(poly) = fp.geometry.outline_polygon() {
                        let n = poly.len();
                        for idx in 0..n {
                            let (closest, t, d) =
                                project_point_to_segment(world, poly[idx], poly[(idx + 1) % n]);
                            if d <= edge_tol && best_e.as_ref().is_none_or(|best| d < best.0) {
                                best_e = Some((
                                    d,
                                    closest,
                                    LeaderAttachment {
                                        fp_id: fp.id.clone(),
                                        mode: LeaderAnchorMode::Edge { index: idx, t },
                                    },
                                ));
                            }
                        }
                    }
                }
            }
        }
        if let Some((_, pt, att)) = best_e {
            return (
                pt,
                Some(att),
                vec![SnapHit {
                    point: pt,
                    kind: SnapKind::Vertex,
                    guides: Vec::new(),
                }],
            );
        }

        // 5. Inside any room (front-to-back): attach via local offset so it moves & rotates with the room!
        for pr in floor.rooms.iter().rev() {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            if fp.geometry.hit_test(world, 0.0) {
                let c = fp.geometry.center();
                let local = rotate_pt(world, c, -fp.geometry.rotation());
                return (
                    world,
                    Some(LeaderAttachment {
                        fp_id: fp.id.clone(),
                        mode: LeaderAnchorMode::LocalOffset {
                            dx: local.x - c.x,
                            dy: local.y - c.y,
                        },
                    }),
                    Vec::new(),
                );
            }
        }

        (world, None, Vec::new())
    }

    fn compute_default_leader_tip(&self, text_pos: Vec2) -> (Vec2, Option<LeaderAttachment>) {
        if let Some(floor) = self.active_floor() {
            let mut best: Option<(f64, Vec2, LeaderAttachment)> = None;
            for pr in &floor.rooms {
                let Some(fp) = self.project.footprint(&pr.fp_id) else {
                    continue;
                };
                match &fp.geometry {
                    ShapeGeometry::Circle { cx, cy, r } => {
                        let ang = (text_pos.y - cy).atan2(text_pos.x - cx);
                        let pt = Vec2::new(cx + r * ang.cos(), cy + r * ang.sin());
                        let d = text_pos.dist(pt);
                        if (0.45..=6.0).contains(&d)
                            && best.as_ref().is_none_or(|b| d < b.0)
                        {
                            best = Some((
                                d,
                                pt,
                                LeaderAttachment {
                                    fp_id: fp.id.clone(),
                                    mode: LeaderAnchorMode::CirclePerimeter { angle_rad: ang },
                                },
                            ));
                        }
                    }
                    _ => {
                        if let Some(poly) = fp.geometry.outline_polygon() {
                            let n = poly.len();
                            for idx in 0..n {
                                let (closest, t, d) = project_point_to_segment(
                                    text_pos,
                                    poly[idx],
                                    poly[(idx + 1) % n],
                                );
                                if (0.45..=6.0).contains(&d)
                                    && best.as_ref().is_none_or(|b| d < b.0)
                                {
                                    best = Some((
                                        d,
                                        closest,
                                        LeaderAttachment {
                                            fp_id: fp.id.clone(),
                                            mode: LeaderAnchorMode::Edge { index: idx, t },
                                        },
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            if let Some((_, pt, att)) = best {
                return (pt, Some(att));
            }
        }
        (Vec2::new(text_pos.x - 1.8, text_pos.y + 1.0), None)
    }

    fn prune_stale_selection(&mut self) {
        let valid_ids: HashSet<String> = self
            .active_floor()
            .map(|f| f.rooms.iter().map(|r| r.id.clone()).collect())
            .unwrap_or_default();
        self.selection.retain(|id| valid_ids.contains(id));
        if self
            .hovered_presence_id
            .as_ref()
            .is_some_and(|id| !valid_ids.contains(id))
        {
            self.hovered_presence_id = None;
        }
        let valid_annots: HashSet<String> = self
            .active_floor()
            .map(|f| f.annotations.iter().map(|a| a.id.clone()).collect())
            .unwrap_or_default();
        self.selected_annotations
            .retain(|id| valid_annots.contains(id));
        if self
            .hovered_annotation_id
            .as_ref()
            .is_some_and(|id| !valid_annots.contains(id))
        {
            self.hovered_annotation_id = None;
        }
        if let Some(ref fp_id) = self.editing_poly_fp_id {
            let still_poly = self
                .project
                .footprint(fp_id)
                .is_some_and(|fp| matches!(fp.geometry, ShapeGeometry::Poly { .. }));
            let on_floor = self
                .active_floor()
                .is_some_and(|f| f.rooms.iter().any(|r| &r.fp_id == fp_id));
            if !still_poly || !on_floor {
                self.editing_poly_fp_id = None;
            }
        }
    }

    // -------------------------------------------------------------------------
    // Tool & Selection actions
    // -------------------------------------------------------------------------

    pub fn set_tool(&mut self, tool: Tool) {
        if self.tool != tool {
            self.cancel_gesture();
            self.free_draw_draft = None;
            self.exit_poly_vertex_edit();
            self.pending_text_placement = None;
            self.tool = tool;
            self.selection.clear();
            self.selected_annotations.clear();
            self.live_drift = None;
            self.preview_fill_hex = None;
        }
    }

    pub fn select_presence(&mut self, pr_id: &str, additive_toggle: bool) {
        self.live_drift = None;
        self.preview_fill_hex = None;
        self.selected_annotations.clear();
        if additive_toggle {
            self.exit_poly_vertex_edit();
            if let Some(pos) = self.selection.iter().position(|id| id == pr_id) {
                self.selection.remove(pos);
            } else {
                self.selection.push(pr_id.to_string());
            }
        } else {
            self.selection = vec![pr_id.to_string()];
            if let Some(ref edit_fp) = self.editing_poly_fp_id
                && self.anchor_footprint().is_none_or(|fp| &fp.id != edit_fp)
            {
                self.exit_poly_vertex_edit();
            }
        }
        self.prune_stale_selection();
    }

    pub fn select_annotation(&mut self, annot_id: &str) {
        self.toggle_select_annotation(annot_id, false);
    }

    pub fn toggle_select_annotation(&mut self, annot_id: &str, additive_toggle: bool) {
        self.selection.clear();
        self.exit_poly_vertex_edit();
        self.live_drift = None;
        self.preview_fill_hex = None;
        if additive_toggle {
            if let Some(pos) = self
                .selected_annotations
                .iter()
                .position(|id| id == annot_id)
            {
                self.selected_annotations.remove(pos);
            } else {
                self.selected_annotations.push(annot_id.to_string());
            }
        } else {
            self.selected_annotations = vec![annot_id.to_string()];
        }
        self.prune_stale_selection();
    }

    pub fn select_all(&mut self) {
        self.live_drift = None;
        self.preview_fill_hex = None;
        self.selected_annotations.clear();
        self.exit_poly_vertex_edit();
        if let Some(floor) = self.active_floor() {
            self.selection = floor.rooms.iter().map(|r| r.id.clone()).collect();
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
        self.selected_annotations.clear();
        self.exit_poly_vertex_edit();
        self.live_drift = None;
        self.preview_fill_hex = None;
    }

    // -------------------------------------------------------------------------
    // Hit testing (canvas-local logical pixels -> world meters)
    // -------------------------------------------------------------------------

    pub fn hit_test_annot_handle(&self, screen_x: f64, screen_y: f64) -> Option<AnnotHandle> {
        self.hit_test_annot_handle_scaled(screen_x, screen_y, 1.0)
    }

    pub fn hit_test_annot_handle_scaled(
        &self,
        screen_x: f64,
        screen_y: f64,
        text_scale: f64,
    ) -> Option<AnnotHandle> {
        let vp = self.viewport();
        for (h, pos) in self.active_annot_handles_scaled(text_scale) {
            let (hx, hy) = vp.w2s(pos);
            let d = (f64::from(hx) - screen_x).hypot(f64::from(hy) - screen_y);
            let hit_r = if h == AnnotHandle::TextMoveOnly {
                HANDLE_HIT_RADIUS_PX + 3.0
            } else {
                HANDLE_HIT_RADIUS_PX + 1.5
            };
            if d <= hit_r {
                return Some(h);
            }
        }
        None
    }

    pub fn hit_test_annotation(&self, world: Vec2, show_annotations: bool) -> Option<String> {
        self.hit_test_annotation_scaled(world, show_annotations, 1.0)
    }

    pub fn hit_test_annotation_scaled(
        &self,
        world: Vec2,
        show_annotations: bool,
        text_scale: f64,
    ) -> Option<String> {
        if !show_annotations {
            return None;
        }
        let floor = self.active_floor()?;
        let zoom = self.viewport().zoom.max(1e-6);
        let tol = (SHAPE_EDGE_HIT_PX + 2.0) / zoom;
        for an in floor.annotations.iter().rev() {
            if an.hit_test_in_project(
                &self.project,
                &self.active_floor_id,
                world,
                tol,
                zoom,
                text_scale,
            ) {
                return Some(an.id.clone());
            }
        }
        None
    }

    pub fn hit_test_handle(&self, screen_x: f64, screen_y: f64) -> Option<Handle> {
        let vp = self.viewport();
        let handles = self.active_handles();
        for h in handles {
            let (hx, hy) = vp.w2s(h.pos);
            let dx = f64::from(hx) - screen_x;
            let dy = f64::from(hy) - screen_y;
            let radius = if h.id == HandleId::Rotate {
                HANDLE_HIT_RADIUS_PX + 2.0
            } else {
                HANDLE_HIT_RADIUS_PX
            };
            if (dx * dx + dy * dy).sqrt() <= radius {
                return Some(h);
            }
        }
        None
    }

    /// Topmost room presence hit at world point (iterates `floor.rooms` in reverse front-to-back order).
    pub fn hit_test_presence(&self, world: Vec2) -> Option<String> {
        let floor = self.active_floor()?;
        let tol = SHAPE_EDGE_HIT_PX / self.viewport().zoom.max(1e-6);
        for pr in floor.rooms.iter().rev() {
            if let Some(fp) = self.project.footprint(&pr.fp_id)
                && fp.geometry.hit_test(world, tol) {
                    return Some(pr.id.clone());
                }
        }
        None
    }

    // -------------------------------------------------------------------------
    // Free-Draw boundary sketch helpers (Revit-style polyline -> auto-close)
    // -------------------------------------------------------------------------

    fn free_draw_snap_point(&mut self, world: Vec2, settings: &AppSettings) -> Vec2 {
        let vp = self.viewport();
        let snap_on = settings.snap && !self.alt_held;
        if !snap_on {
            self.active_snaps.clear();
            return world;
        }
        let mut snap_ctx = SnapContext::build(
            &self.project,
            &self.active_floor_id,
            &[],
            true,
            settings.grid,
            settings.grid_step_m,
            vp.zoom,
        );
        if let Some(draft) = &self.free_draw_draft {
            snap_ctx.add_extra_points(&draft.pts);
        }
        use crate::geometry::SnapProvider;
        let pt = snap_ctx.snap_point(world);
        self.active_snaps = snap_ctx.take_hits();
        pt
    }

    pub fn free_draw_undo_vertex(&mut self) -> Option<Toast> {
        let draft = self.free_draw_draft.as_mut()?;
        draft.pts.pop();
        if draft.pts.is_empty() {
            self.free_draw_draft = None;
            return Some(Toast::info("Sketch cleared"));
        }
        if let Some(prev) = draft.preview_pt {
            let close_ok = draft.pts.len() >= 3 && prev.dist(draft.pts[0]) < 1e-4;
            draft.closing_hover = close_ok;
            draft.invalid_segment =
                polyline_segment_intersects_existing(&draft.pts, prev, close_ok);
        }
        Some(Toast::info("Removed last sketch vertex"))
    }

    pub fn cancel_free_draw(&mut self) -> bool {
        if self.free_draw_draft.take().is_some() {
            self.active_snaps.clear();
            return true;
        }
        false
    }

    fn handle_free_draw_click(
        &mut self,
        screen_x: f64,
        screen_y: f64,
        settings: &AppSettings,
    ) -> Option<Toast> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        let snapped = self.free_draw_snap_point(world, settings);

        // Check if closing back onto the first vertex (auto-close when >= 3 vertices).
        if let Some(draft) = &self.free_draw_draft
            && draft.pts.len() >= 3
        {
            let first = draft.pts[0];
            let (fx, fy) = vp.w2s(first);
            let close_px = (f64::from(fx) - screen_x).hypot(f64::from(fy) - screen_y);
            let is_close = close_px <= 12.0 || snapped.dist(first) <= 1e-4;
            if is_close {
                if polyline_segment_intersects_existing(&draft.pts, first, true)
                    || !polygon_is_simple(&draft.pts)
                {
                    return Some(Toast::error("Lines cannot overlap or cross each other"));
                }
                if polygon_area(&draft.pts) < MIN_POLY_AREA {
                    return Some(Toast::error("Enclosed room area is too small"));
                }
                let pts = draft.pts.clone();
                self.free_draw_draft = None;
                self.active_snaps.clear();

                let before = self.project.clone();
                let fl_id = self.active_floor_id.clone();
                let next_num = self.project.footprints.len() + 1;
                let fp = Footprint::new(format!("Room {next_num}"), ShapeGeometry::Poly { pts });
                let fp_id = fp.id.clone();
                let pr = Presence::new(&fp_id, PresenceRole::Occupied);
                let pr_id = pr.id.clone();
                self.project.footprints.push(fp);
                if let Some(floor) = self.project.floor_mut(&fl_id) {
                    floor.rooms.push(pr);
                }
                self.tool = Tool::Select;
                self.selection = vec![pr_id];
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                return Some(Toast::success("Free-draw room created"));
            }
        }

        if let Some(draft) = &mut self.free_draw_draft {
            if let Some(&last) = draft.pts.last()
                && last.dist(snapped) < 0.05
            {
                return None;
            }
            if polyline_segment_intersects_existing(&draft.pts, snapped, false) {
                draft.invalid_segment = true;
                return Some(Toast::error("Lines cannot overlap or cross each other"));
            }
            draft.pts.push(snapped);
            draft.preview_pt = Some(snapped);
            draft.closing_hover = false;
            draft.invalid_segment = false;
        } else {
            self.free_draw_draft = Some(FreeDrawDraft {
                pts: vec![snapped],
                preview_pt: Some(snapped),
                closing_hover: false,
                invalid_segment: false,
            });
        }
        None
    }

    // -------------------------------------------------------------------------
    // Pointer gesture lifecycle (mouse down / move / up / Escape cancel)
    // -------------------------------------------------------------------------

    pub fn pointer_down(
        &mut self,
        screen_x: f64,
        screen_y: f64,
        ctrl_held: bool,
        middle_button: bool,
        settings: &AppSettings,
    ) -> Option<Toast> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        self.cursor_world = Some(world);
        self.cursor_screen = Some((screen_x as f32, screen_y as f32));
        self.active_snaps.clear();
        self.live_drift = None;
        self.poly_drag_rejected = false;

        // Middle-drag or Space-drag always pans the infinite canvas.
        if middle_button || self.space_held {
            self.gesture = Some(DragGesture::Pan {
                last_screen: Vec2::new(screen_x, screen_y),
            });
            return None;
        }

        // Free-Draw boundary sketch tool (click-by-click polyline with auto-close).
        if self.tool == Tool::FreeDraw {
            return self.handle_free_draw_click(screen_x, screen_y, settings);
        }

        // Annotation creation tools (NO snapping!).
        match self.tool {
            Tool::AnnotLine => {
                self.gesture = Some(DragGesture::AnnotDrawLine {
                    start: world,
                    current: world,
                });
                return None;
            }
            Tool::AnnotText => {
                // Allow dragging the selected text box's LeaderTip or TextMoveOnly handle immediately even while on AnnotText!
                if settings.show_annotations
                    && let Some(ah @ (AnnotHandle::LeaderTip | AnnotHandle::TextMoveOnly)) =
                        self.hit_test_annot_handle_scaled(
                            screen_x,
                            screen_y,
                            settings.text_size_scale(),
                        )
                    && let Some(an) = self.selected_annotation().cloned()
                {
                    self.gesture = Some(DragGesture::AnnotHandleDrag {
                        annot_id: an.id.clone(),
                        handle: ah,
                        p0: world,
                        orig: an,
                        pre_snapshot: self.project.clone(),
                        moved: false,
                        snapped_45: false,
                    });
                    return None;
                }
                self.pending_text_placement = Some(world);
                return None;
            }
            Tool::AnnotScribble => {
                self.gesture = Some(DragGesture::AnnotDrawScribble {
                    pts: vec![world],
                    highlighter: false,
                });
                return None;
            }
            Tool::AnnotHighlighter => {
                self.gesture = Some(DragGesture::AnnotDrawScribble {
                    pts: vec![world],
                    highlighter: true,
                });
                return None;
            }
            Tool::AnnotSymbol => {
                self.gesture = Some(DragGesture::AnnotDrawSymbol {
                    start: world,
                    current: world,
                    dragged: false,
                });
                return None;
            }
            _ => {}
        }

        // Standard shape draw tools: start shape draft (snapping start point unless Alt held).
        if let Some(kind) = self.tool.draw_kind() {
            let snap_on = settings.snap && !self.alt_held;
            let mut snap_ctx = SnapContext::build(
                &self.project,
                &self.active_floor_id,
                &[],
                snap_on,
                settings.grid,
                settings.grid_step_m,
                vp.zoom,
            );
            let start = if snap_on {
                use crate::geometry::SnapProvider;
                snap_ctx.snap_point(world)
            } else {
                world
            };
            self.active_snaps = snap_ctx.take_hits();
            let draft = ShapeGeometry::draft_from_drag(kind, start, start);
            self.gesture = Some(DragGesture::Draw {
                kind,
                start,
                current: draft,
            });
            return None;
        }

        // Select tool:
        // 1) Check selected annotation handles first (Line endpoints / Symbol corner & rotate / Text leader & move-only).
        if settings.show_annotations
            && let Some(ah) = self.hit_test_annot_handle_scaled(
                screen_x,
                screen_y,
                settings.text_size_scale(),
            )
            && let Some(an) = self.selected_annotation().cloned()
        {
            self.gesture = Some(DragGesture::AnnotHandleDrag {
                annot_id: an.id.clone(),
                handle: ah,
                p0: world,
                orig: an,
                pre_snapshot: self.project.clone(),
                moved: false,
                snapped_45: false,
            });
            return None;
        }

        // 2) Check single-room resize / rotation / polygon-vertex handle.
        if let Some(h) = self.hit_test_handle(screen_x, screen_y) {
            if h.rejected {
                return Some(Toast::warning(
                    "Circle radius cannot be dragged while area is locked (1 degree of freedom — unlock or edit area)",
                ));
            }
            if let Some(fp) = self.anchor_footprint().cloned() {
                if h.id == HandleId::Rotate {
                    let pivot = fp.geometry.rotation_pivot();
                    let start_pointer_angle = (world.y - pivot.y).atan2(world.x - pivot.x);
                    let base_angle = fp.geometry.rotation();
                    self.gesture = Some(DragGesture::Rotate {
                        fp_id: fp.id,
                        pivot,
                        base_angle,
                        start_pointer_angle,
                        g0: fp.geometry,
                        pre_snapshot: self.project.clone(),
                        moved: false,
                        live_angle_rad: base_angle,
                        snapped_45: false,
                    });
                    return None;
                }
                self.gesture = Some(DragGesture::Resize {
                    p0: world,
                    fp_id: fp.id,
                    handle: h.id,
                    g0: fp.geometry,
                    pre_snapshot: self.project.clone(),
                    moved: false,
                });
                return None;
            }
        }

        // 3) Hit test annotations (when visible & not currently editing polygon vertices).
        if self.editing_poly_fp_id.is_none()
            && let Some(annot_id) = self.hit_test_annotation_scaled(
                world,
                settings.show_annotations,
                settings.text_size_scale(),
            )
        {
            if ctrl_held {
                self.toggle_select_annotation(&annot_id, true);
                return None;
            }
            if !self.is_annotation_selected(&annot_id) {
                self.select_annotation(&annot_id);
            }
            let origs: Vec<(String, Annotation)> = self
                .active_floor()
                .map(|fl| {
                    self.selected_annotations
                        .iter()
                        .filter_map(|id| {
                            fl.annotations
                                .iter()
                                .find(|a| &a.id == id)
                                .map(|a| (a.id.clone(), a.clone()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !origs.is_empty() {
                self.gesture = Some(DragGesture::AnnotMove {
                    p0: world,
                    origs,
                    pre_snapshot: self.project.clone(),
                    moved: false,
                });
            }
            return None;
        }

        // 4) Hit test rooms front-to-back.
        if let Some(hit_pr_id) = self.hit_test_presence(world) {
            self.preview_fill_hex = None;
            self.selected_annotations.clear();
            // If clicking a different room while in polygon vertex-edit mode, exit vertex-edit mode.
            if let Some(ref edit_fp) = self.editing_poly_fp_id {
                let hit_fp = self
                    .active_floor()
                    .and_then(|f| f.rooms.iter().find(|r| r.id == hit_pr_id))
                    .map(|r| r.fp_id.as_str());
                if hit_fp != Some(edit_fp.as_str()) {
                    self.exit_poly_vertex_edit();
                } else {
                    // Clicking interior of the actively vertex-edited polygon does not drag the whole room,
                    // keeping vertex dragging clean and accidental-move-free.
                    return None;
                }
            }
            if ctrl_held {
                self.select_presence(&hit_pr_id, true);
                return None;
            }
            if !self.is_presence_selected(&hit_pr_id) {
                self.selection = vec![hit_pr_id.clone()];
            }
            let selected_fps = self.selected_footprint_ids();
            let anchor_fp_id = self
                .active_floor()
                .and_then(|f| f.rooms.iter().find(|r| r.id == hit_pr_id))
                .map(|r| r.fp_id.clone())
                .or_else(|| selected_fps.first().cloned());

            if let Some(anchor_fp_id) = anchor_fp_id {
                let orig_geoms: Vec<(String, ShapeGeometry)> = selected_fps
                    .iter()
                    .filter_map(|id| {
                        self.project
                            .footprint(id)
                            .map(|fp| (fp.id.clone(), fp.geometry.clone()))
                    })
                    .collect();
                self.gesture = Some(DragGesture::Move {
                    p0: world,
                    anchor_fp_id,
                    orig_geoms,
                    pre_snapshot: self.project.clone(),
                    moved: false,
                });
            }
            return None;
        }

        // 5) Empty canvas: exit polygon vertex edit if active; start marquee (clears selection unless Ctrl additive).
        if self.editing_poly_fp_id.is_some() {
            self.exit_poly_vertex_edit();
        }
        if !ctrl_held {
            self.clear_selection();
        }
        self.gesture = Some(DragGesture::Marquee {
            start: world,
            current: world,
            additive: ctrl_held,
            dragged: false,
        });
        None
    }

    pub fn pointer_move(&mut self, screen_x: f64, screen_y: f64, settings: &AppSettings) {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        self.cursor_world = Some(world);
        self.cursor_screen = Some((screen_x as f32, screen_y as f32));

        let Some(mut gesture) = self.gesture.take() else {
            // Free-draw live rubber-band & snapping preview
            if self.tool == Tool::FreeDraw {
                let snapped = self.free_draw_snap_point(world, settings);
                if let Some(draft) = &mut self.free_draw_draft {
                    let mut closing_hover = false;
                    let mut target = snapped;
                    if draft.pts.len() >= 3 {
                        let first = draft.pts[0];
                        let (fx, fy) = vp.w2s(first);
                        let close_px =
                            (f64::from(fx) - screen_x).hypot(f64::from(fy) - screen_y);
                        if close_px <= 12.0 || snapped.dist(first) <= 1e-4 {
                            closing_hover = true;
                            target = first;
                        }
                    }
                    draft.preview_pt = Some(target);
                    draft.closing_hover = closing_hover;
                    draft.invalid_segment =
                        polyline_segment_intersects_existing(&draft.pts, target, closing_hover);
                }
                self.hovered_handle = None;
                self.hovered_presence_id = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                return;
            }

            // Idle hover detection
            self.hovered_annot_handle = if settings.show_annotations {
                self.hit_test_annot_handle_scaled(screen_x, screen_y, settings.text_size_scale())
            } else {
                None
            };
            self.hovered_handle = if self.hovered_annot_handle.is_some() {
                None
            } else {
                self.hit_test_handle(screen_x, screen_y)
            };
            self.hovered_poly_edge =
                if self.editing_poly_fp_id.is_some() && self.hovered_handle.is_none() {
                    self.hit_test_poly_edge(screen_x, screen_y).map(|(i, _)| i)
                } else {
                    None
                };
            self.hovered_annotation_id =
                if self.hovered_annot_handle.is_none()
                    && self.hovered_handle.is_none()
                    && self.editing_poly_fp_id.is_none()
                    && self.tool == Tool::Select
                {
                    self.hit_test_annotation_scaled(
                        world,
                        settings.show_annotations,
                        settings.text_size_scale(),
                    )
                } else {
                    None
                };
            self.hovered_presence_id = if self.hovered_annot_handle.is_some()
                || self.hovered_handle.is_some()
                || self.hovered_annotation_id.is_some()
            {
                None
            } else {
                self.hit_test_presence(world)
            };
            return;
        };

        self.active_snaps.clear();
        let snap_on = settings.snap && !self.alt_held;

        match &mut gesture {
            DragGesture::Pan { last_screen } => {
                let dx = screen_x - last_screen.x;
                let dy = screen_y - last_screen.y;
                *last_screen = Vec2::new(screen_x, screen_y);
                let vpm = self.viewport_mut();
                vpm.pan_x += dx;
                vpm.pan_y += dy;
            }
            DragGesture::Move {
                p0,
                anchor_fp_id,
                orig_geoms,
                moved,
                ..
            } => {
                let raw_dx = world.x - p0.x;
                let raw_dy = world.y - p0.y;
                if (raw_dx.hypot(raw_dy)) * vp.zoom > 2.0 {
                    *moved = true;
                }
                if *moved {
                    let exclude: Vec<String> = orig_geoms.iter().map(|(id, _)| id.clone()).collect();
                    let anchor_geom = orig_geoms
                        .iter()
                        .find(|(id, _)| id == anchor_fp_id)
                        .map(|(_, g)| g);
                    let (dx, dy) = if let Some(g_anchor) = anchor_geom {
                        let mut snap_ctx = SnapContext::build(
                            &self.project,
                            &self.active_floor_id,
                            &exclude,
                            snap_on,
                            settings.grid,
                            settings.grid_step_m,
                            vp.zoom,
                        );
                        let res = snap_ctx.snap_geom_move(g_anchor, raw_dx, raw_dy);
                        self.active_snaps = snap_ctx.take_hits();
                        res
                    } else {
                        (raw_dx, raw_dy)
                    };

                    for (fp_id, g0) in orig_geoms.iter() {
                        if let Some(fp) = self.project.footprint_mut(fp_id) {
                            fp.geometry = g0.translate(dx, dy);
                        }
                    }
                }
            }
            DragGesture::Resize {
                p0,
                fp_id,
                handle,
                g0,
                moved,
                ..
            } => {
                if world.dist(*p0) * vp.zoom > 1.5 {
                    *moved = true;
                }
                if *moved {
                    let (locked, target_area) = self
                        .project
                        .footprint(fp_id)
                        .map(|fp| (fp.area_lock, fp.area_target.unwrap_or_else(|| g0.area())))
                        .unwrap_or((false, g0.area()));
                    let exclude = vec![fp_id.clone()];
                    let res = if snap_on {
                        let mut snap_ctx = SnapContext::build(
                            &self.project,
                            &self.active_floor_id,
                            &exclude,
                            true,
                            settings.grid,
                            settings.grid_step_m,
                            vp.zoom,
                        );
                        // When dragging a polygon vertex, also allow snapping to the polygon's OTHER vertices!
                        if let (ShapeGeometry::Poly { pts }, HandleId::Vertex(vi)) = (&*g0, *handle) {
                            let other_pts: Vec<Vec2> = pts
                                .iter()
                                .enumerate()
                                .filter_map(|(idx, &pt)| (idx != vi).then_some(pt))
                                .collect();
                            snap_ctx.add_extra_points(&other_pts);
                        }
                        let r = ShapeGeometry::drag_handle(
                            g0,
                            *handle,
                            world,
                            *p0,
                            locked,
                            target_area,
                            &mut snap_ctx,
                        );
                        self.active_snaps = snap_ctx.take_hits();
                        r
                    } else {
                        let mut no_snap = NoSnap;
                        ShapeGeometry::drag_handle(
                            g0,
                            *handle,
                            world,
                            *p0,
                            locked,
                            target_area,
                            &mut no_snap,
                        )
                    };
                    if !res.rejected {
                        self.poly_drag_rejected = false;
                        if let Some(fp) = self.project.footprint_mut(fp_id) {
                            fp.geometry = res.geometry;
                        }
                        self.live_drift = res.drift;
                    } else if matches!(g0, ShapeGeometry::Poly { .. }) {
                        self.poly_drag_rejected = true;
                    }
                }
            }
            DragGesture::Rotate {
                fp_id,
                pivot,
                base_angle,
                start_pointer_angle,
                g0,
                moved,
                live_angle_rad,
                snapped_45,
                ..
            } => {
                let cur_ptr_angle = (world.y - pivot.y).atan2(world.x - pivot.x);
                let raw_delta = cur_ptr_angle - *start_pointer_angle;
                if raw_delta.abs() > 0.004 {
                    *moved = true;
                }
                if *moved {
                    let raw_target = *base_angle + raw_delta;
                    let (target, did_snap) =
                        snap_angle_45(raw_target, snap_on, self.shift_held);
                    *live_angle_rad = target;
                    *snapped_45 = did_snap;
                    let applied_delta = target - *base_angle;
                    if let Some(fp) = self.project.footprint_mut(fp_id) {
                        fp.geometry = g0.rotate_around(*pivot, applied_delta);
                    }
                }
            }
            DragGesture::Draw {
                kind,
                start,
                current,
            } => {
                let end = if snap_on {
                    use crate::geometry::SnapProvider;
                    let mut snap_ctx = SnapContext::build(
                        &self.project,
                        &self.active_floor_id,
                        &[],
                        true,
                        settings.grid,
                        settings.grid_step_m,
                        vp.zoom,
                    );
                    let pt = snap_ctx.snap_point(world);
                    self.active_snaps = snap_ctx.take_hits();
                    pt
                } else {
                    world
                };
                *current = ShapeGeometry::draft_from_drag(*kind, *start, end);
            }
            DragGesture::Marquee {
                start,
                current,
                dragged,
                ..
            } => {
                if world.dist(*start) * vp.zoom > 3.0 {
                    *dragged = true;
                }
                *current = world;
            }
            // --- Annotation gestures (strictly NO snapping!) ---
            DragGesture::AnnotDrawLine { current, .. } => {
                *current = world;
            }
            DragGesture::AnnotDrawScribble { pts, .. } => {
                if let Some(&last) = pts.last()
                    && last.dist(world) * vp.zoom >= 2.5
                {
                    pts.push(world);
                }
            }
            DragGesture::AnnotDrawSymbol {
                start,
                current,
                dragged,
            } => {
                if world.dist(*start) * vp.zoom > 5.0 {
                    *dragged = true;
                }
                *current = world;
            }
            DragGesture::AnnotMove {
                p0,
                origs,
                moved,
                ..
            } => {
                let dx = world.x - p0.x;
                let dy = world.y - p0.y;
                if dx.hypot(dy) * vp.zoom > 2.0 {
                    *moved = true;
                }
                if *moved
                    && let Some(fl) = self.project.floor_mut(&self.active_floor_id)
                {
                    for (id, orig) in origs.iter() {
                        let mut updated = orig.clone();
                        updated.translate(dx, dy);
                        if let Some(slot) = fl.annotations.iter_mut().find(|a| &a.id == id) {
                            *slot = updated;
                        }
                    }
                }
            }
            DragGesture::AnnotHandleDrag {
                annot_id,
                handle,
                p0,
                orig,
                moved,
                snapped_45,
                ..
            } => {
                if world.dist(*p0) * vp.zoom > 1.5 {
                    *moved = true;
                }
                if *moved {
                    let mut updated = orig.clone();
                    match (&mut updated.kind, *handle) {
                        (AnnotationKind::Line { start, .. }, AnnotHandle::LineStart) => {
                            *start = world;
                        }
                        (AnnotationKind::Line { end, .. }, AnnotHandle::LineEnd) => {
                            *end = world;
                        }
                        (
                            AnnotationKind::Symbol {
                                cx,
                                cy,
                                w,
                                h,
                                rotation,
                                ..
                            },
                            AnnotHandle::SymbolCornerSE,
                        ) => {
                            let local = rotate_pt(world, Vec2::new(*cx, *cy), -*rotation);
                            *w = ((local.x - *cx).abs() * 2.0).max(0.25);
                            *h = ((local.y - *cy).abs() * 2.0).max(0.25);
                        }
                        (
                            AnnotationKind::Symbol {
                                cx,
                                cy,
                                rotation,
                                ..
                            },
                            AnnotHandle::SymbolRotate,
                        ) => {
                            let pivot = Vec2::new(*cx, *cy);
                            let a0 = (p0.y - pivot.y).atan2(p0.x - pivot.x);
                            let a1 = (world.y - pivot.y).atan2(world.x - pivot.x);
                            let base = if let AnnotationKind::Symbol { rotation: r0, .. } = orig.kind
                            {
                                r0
                            } else {
                                0.0
                            };
                            let (ang, did_snap) =
                                snap_angle_45(base + (a1 - a0), false, self.shift_held);
                            *rotation = ang;
                            *snapped_45 = did_snap;
                        }
                        (
                            AnnotationKind::Text {
                                has_leader: true,
                                leader_tip,
                                leader_attach,
                                ..
                            },
                            AnnotHandle::LeaderTip,
                        ) => {
                            let (snapped, attach, hits) =
                                self.snap_leader_to_geometry(world, !self.alt_held);
                            self.active_snaps = hits;
                            *leader_tip = Some(snapped);
                            *leader_attach = attach;
                        }
                        (
                            AnnotationKind::Text { pos, .. },
                            AnnotHandle::TextMoveOnly,
                        ) => {
                            if let AnnotationKind::Text { pos: orig_pos, .. } = orig.kind {
                                let dx = world.x - p0.x;
                                let dy = world.y - p0.y;
                                *pos = Vec2::new(orig_pos.x + dx, orig_pos.y + dy);
                            }
                        }
                        _ => {}
                    }
                    if let Some(fl) = self.project.floor_mut(&self.active_floor_id)
                        && let Some(slot) = fl.annotations.iter_mut().find(|a| &a.id == annot_id)
                    {
                        *slot = updated;
                    }
                }
            }
        }

        self.gesture = Some(gesture);
    }

    pub fn pointer_up(&mut self) -> Option<Toast> {
        let gesture = self.gesture.take()?;
        self.active_snaps.clear();
        self.poly_drag_rejected = false;

        match gesture {
            DragGesture::Pan { .. } => None,
            DragGesture::Move {
                pre_snapshot,
                moved,
                ..
            }
            | DragGesture::Resize {
                pre_snapshot,
                moved,
                ..
            }
            | DragGesture::Rotate {
                pre_snapshot,
                moved,
                ..
            }
            | DragGesture::AnnotMove {
                pre_snapshot,
                moved,
                ..
            }
            | DragGesture::AnnotHandleDrag {
                pre_snapshot,
                moved,
                ..
            } => {
                if moved && self.project != pre_snapshot {
                    let fl = self.active_floor_id.clone();
                    self.commit_snapshot(pre_snapshot, fl.clone(), fl);
                }
                None
            }
            DragGesture::Draw { kind, current, .. } => {
                if !current.is_valid_draft() {
                    let min_msg = match kind {
                        ShapeKind::L => "L-room must be at least 1.00 m × 1.00 m",
                        ShapeKind::Circle => "Circle radius must be at least 0.50 m",
                        _ => "Room must be at least 0.50 m on each side",
                    };
                    return Some(Toast::error(min_msg));
                }
                let before = self.project.clone();
                let fl_id = self.active_floor_id.clone();
                let next_num = self.project.footprints.len() + 1;
                let fp = Footprint::new(format!("Room {next_num}"), current);
                let fp_id = fp.id.clone();
                let pr = Presence::new(&fp_id, PresenceRole::Occupied);
                let pr_id = pr.id.clone();
                self.project.footprints.push(fp);
                if let Some(floor) = self.project.floor_mut(&fl_id) {
                    floor.rooms.push(pr);
                }
                self.tool = Tool::Select;
                self.selection = vec![pr_id];
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                Some(Toast::success(format!("{} created", kind.display_name())))
            }
            DragGesture::Marquee {
                start,
                current,
                additive,
                dragged,
            } => {
                if dragged {
                    let rect = BBox::from_points(start, current);
                    // AutoCAD directional selection:
                    // Left -> Right = Window (must be 100% contained inside the box)
                    // Right -> Left = Crossing (any overlapping / touching portion selects the room)
                    let left_to_right = current.x >= start.x;
                    let mut newly_selected = if additive {
                        self.selection.clone()
                    } else {
                        Vec::new()
                    };
                    if let Some(floor) = self.active_floor() {
                        for pr in &floor.rooms {
                            if let Some(fp) = self.project.footprint(&pr.fp_id) {
                                let matched = if left_to_right {
                                    fp.geometry.is_contained_in_rect(rect)
                                } else {
                                    fp.geometry.intersects_rect_exact(rect)
                                };
                                if matched && !newly_selected.iter().any(|id| id == &pr.id) {
                                    newly_selected.push(pr.id.clone());
                                }
                            }
                        }
                    }
                    if !newly_selected.is_empty() || !additive {
                        self.selected_annotations.clear();
                    }
                    self.selection = newly_selected;
                }
                None
            }
            DragGesture::AnnotDrawLine { start, current } => {
                if start.dist(current) * self.viewport().zoom < 5.0 {
                    return None;
                }
                let before = self.project.clone();
                let fl_id = self.active_floor_id.clone();
                let an = Annotation::new(
                    self.annot_config.color.clone(),
                    self.annot_config.stroke_width,
                    AnnotationKind::Line {
                        start,
                        end: current,
                        start_arrow: self.annot_config.start_arrow,
                        end_arrow: self.annot_config.end_arrow,
                        dashed: self.annot_config.line_dashed,
                    },
                );
                let id = an.id.clone();
                if let Some(floor) = self.project.floor_mut(&fl_id) {
                    floor.annotations.push(an);
                }
                self.select_annotation(&id);
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                None
            }
            DragGesture::AnnotDrawScribble { mut pts, highlighter } => {
                if pts.is_empty() {
                    return None;
                }
                if pts.len() == 1 {
                    let p = pts[0];
                    pts.push(Vec2::new(p.x + 0.02, p.y));
                }
                let before = self.project.clone();
                let fl_id = self.active_floor_id.clone();
                let (color, sw) = if highlighter {
                    (
                        self.annot_config.highlighter_color.clone(),
                        self.annot_config.highlighter_width,
                    )
                } else {
                    (
                        self.annot_config.color.clone(),
                        self.annot_config.stroke_width,
                    )
                };
                let an = Annotation::new(color, sw, AnnotationKind::Scribble { pts, highlighter });
                let id = an.id.clone();
                if let Some(floor) = self.project.floor_mut(&fl_id) {
                    floor.annotations.push(an);
                }
                self.select_annotation(&id);
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                None
            }
            DragGesture::AnnotDrawSymbol {
                start,
                current,
                dragged,
            } => {
                let sym = self.annot_config.symbol;
                let (cx, cy, w, h) = if dragged {
                    let bb = BBox::from_points(start, current);
                    (
                        bb.center().x,
                        bb.center().y,
                        bb.w.max(0.3),
                        bb.h.max(0.3),
                    )
                } else {
                    let (dw, dh) = match sym {
                        SymbolKind::BreakArrow => (2.0, 0.9),
                        SymbolKind::NorthArrow => (0.9, 1.5),
                        _ => (1.1, 1.1),
                    };
                    (start.x, start.y, dw, dh)
                };
                let before = self.project.clone();
                let fl_id = self.active_floor_id.clone();
                let an = Annotation::new(
                    self.annot_config.color.clone(),
                    self.annot_config.stroke_width,
                    AnnotationKind::Symbol {
                        symbol: sym,
                        cx,
                        cy,
                        w,
                        h,
                        rotation: 0.0,
                        filled: sym.is_enclosed() && self.annot_config.symbol_filled,
                    },
                );
                let id = an.id.clone();
                if let Some(floor) = self.project.floor_mut(&fl_id) {
                    floor.annotations.push(an);
                }
                self.select_annotation(&id);
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                None
            }
        }
    }

    /// Escape mid-gesture cancels cleanly and restores the pre-drag snapshot without polluting history.
    pub fn cancel_gesture(&mut self) -> bool {
        let Some(gesture) = self.gesture.take() else {
            return false;
        };
        self.active_snaps.clear();
        self.live_drift = None;
        self.poly_drag_rejected = false;
        match gesture {
            DragGesture::Move { pre_snapshot, .. }
            | DragGesture::Resize { pre_snapshot, .. }
            | DragGesture::Rotate { pre_snapshot, .. }
            | DragGesture::AnnotMove { pre_snapshot, .. }
            | DragGesture::AnnotHandleDrag { pre_snapshot, .. } => {
                self.project = pre_snapshot;
                self.prune_stale_selection();
            }
            DragGesture::Draw { .. }
            | DragGesture::Marquee { .. }
            | DragGesture::Pan { .. }
            | DragGesture::AnnotDrawLine { .. }
            | DragGesture::AnnotDrawScribble { .. }
            | DragGesture::AnnotDrawSymbol { .. } => {}
        }
        true
    }

    // -------------------------------------------------------------------------
    // Project & Floor commands
    // -------------------------------------------------------------------------

    pub fn rename_project(&mut self, new_name: &str) -> Result<(), String> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err("Project name cannot be empty".into());
        }
        if trimmed == self.project.name {
            return Ok(());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        self.project.name = trimmed.to_string();
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(())
    }

    pub fn switch_floor(&mut self, floor_id: &str) {
        if self.active_floor_id == floor_id || self.project.floor(floor_id).is_none() {
            return;
        }
        self.cancel_gesture();
        self.free_draw_draft = None;
        self.exit_poly_vertex_edit();
        self.pending_text_placement = None;
        self.active_floor_id = floor_id.to_string();
        self.selection.clear();
        self.selected_annotations.clear();
        self.hovered_presence_id = None;
        self.hovered_handle = None;
        self.hovered_annotation_id = None;
        self.hovered_annot_handle = None;
        self.live_drift = None;
        self.preview_fill_hex = None;
    }

    pub fn add_floor(&mut self) -> Toast {
        self.cancel_gesture();
        self.free_draw_draft = None;
        self.exit_poly_vertex_edit();
        self.pending_text_placement = None;
        let before = self.project.clone();
        let before_fl = self.active_floor_id.clone();
        let name = format!("Floor {}", self.project.floors.len() + 1);
        let floor = Floor::new(name.clone());
        let new_id = floor.id.clone();
        self.project.floors.push(floor);
        self.active_floor_id = new_id.clone();
        self.selection.clear();
        self.selected_annotations.clear();
        self.live_drift = None;
        self.commit_snapshot(before, before_fl, new_id);
        Toast::success(format!("{name} added — double-click its tab to rename"))
    }

    pub fn rename_floor(&mut self, floor_id: &str, new_name: &str) -> Result<(), String> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err("Floor name cannot be empty".into());
        }
        let current = self
            .project
            .floor(floor_id)
            .map(|f| f.name.as_str())
            .ok_or_else(|| "Floor not found".to_string())?;
        if current == trimmed {
            return Ok(());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(f) = self.project.floor_mut(floor_id) {
            f.name = trimmed.to_string();
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(())
    }

    pub fn delete_floor(&mut self, floor_id: &str) -> Result<Toast, String> {
        if self.project.floors.len() <= 1 {
            return Err("Cannot delete the only floor in a project".into());
        }
        let Some(idx) = self.project.floor_index(floor_id) else {
            return Err("Floor not found".into());
        };
        self.cancel_gesture();
        let before = self.project.clone();
        let before_fl = self.active_floor_id.clone();
        let removed_name = self.project.floors[idx].name.clone();
        self.project.floors.remove(idx);

        // Drop footprints that now have zero presences anywhere.
        let referenced: HashSet<String> = self
            .project
            .floors
            .iter()
            .flat_map(|f| f.rooms.iter().map(|r| r.fp_id.clone()))
            .collect();
        self.project.footprints.retain(|fp| referenced.contains(&fp.id));

        let next_idx = idx.saturating_sub(1).min(self.project.floors.len() - 1);
        let after_fl = self.project.floors[next_idx].id.clone();
        self.active_floor_id = after_fl.clone();
        self.selection.clear();
        self.live_drift = None;
        self.commit_snapshot(before, before_fl, after_fl);
        Ok(Toast::info(format!("Deleted {removed_name}")))
    }

    // -------------------------------------------------------------------------
    // Room editing, keyboard nudge, duplicate, annotations, area lock
    // -------------------------------------------------------------------------

    pub fn nudge_selection(&mut self, dx: f64, dy: f64) {
        if !self.selected_annotations.is_empty() {
            let before = self.project.clone();
            let fl = self.active_floor_id.clone();
            let ids = self.selected_annotations.clone();
            if let Some(floor) = self.project.floor_mut(&fl) {
                for an in &mut floor.annotations {
                    if ids.iter().any(|id| id == &an.id) {
                        an.translate(dx, dy);
                    }
                }
            }
            self.commit_snapshot(before, fl.clone(), fl);
            return;
        }
        let fp_ids = self.selected_footprint_ids();
        if fp_ids.is_empty() {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        for id in fp_ids {
            if let Some(fp) = self.project.footprint_mut(&id) {
                fp.geometry = fp.geometry.translate(dx, dy);
            }
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    pub fn duplicate_selection(&mut self) -> Option<Toast> {
        let anchor_pr = self.anchor_presence().cloned()?;
        let orig_fp = self.project.footprint(&anchor_pr.fp_id).cloned()?;
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();

        let mut copy_fp = orig_fp;
        copy_fp.id = crate::model::new_id("fp");
        copy_fp.label = format!("{} copy", copy_fp.label);
        copy_fp.geometry = copy_fp.geometry.translate(0.6, 0.6);
        let new_fp_id = copy_fp.id.clone();
        let new_pr = Presence::new(&new_fp_id, PresenceRole::Occupied);
        let new_pr_id = new_pr.id.clone();

        self.project.footprints.push(copy_fp);
        if let Some(floor) = self.project.floor_mut(&fl) {
            floor.rooms.push(new_pr);
        }
        self.selection = vec![new_pr_id];
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::success("Room duplicated"))
    }

    pub fn rename_footprint(&mut self, fp_id: &str, new_label: &str) {
        let trimmed = new_label.trim();
        let target = if trimmed.is_empty() { "Room" } else { trimmed };
        let current = match self.project.footprint(fp_id) {
            Some(fp) => fp.label.as_str(),
            None => return,
        };
        if current == target {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(fp) = self.project.footprint_mut(fp_id) {
            fp.label = target.to_string();
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    pub fn set_footprint_annotations(
        &mut self,
        fp_id: &str,
        show_label: Option<bool>,
        show_dims: Option<bool>,
        show_area: Option<bool>,
    ) {
        let Some(fp) = self.project.footprint(fp_id) else {
            return;
        };
        let nl = show_label.unwrap_or(fp.show_label);
        let nd = show_dims.unwrap_or(fp.show_dims);
        let na = show_area.unwrap_or(fp.show_area);
        if nl == fp.show_label && nd == fp.show_dims && na == fp.show_area {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(fp) = self.project.footprint_mut(fp_id) {
            fp.show_label = nl;
            fp.show_dims = nd;
            fp.show_area = na;
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    pub fn toggle_area_lock(&mut self, fp_id: &str, lock: bool) -> Option<Toast> {
        let fp = self.project.footprint(fp_id)?;
        if lock && !fp.geometry.supports_area_lock() {
            return Some(Toast::warning(
                "Footprint area lock is not available for free-draw rooms",
            ));
        }
        if fp.area_lock == lock {
            return None;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(fp) = self.project.footprint_mut(fp_id) {
            fp.area_lock = lock;
            if lock {
                fp.area_target = Some(fp.geometry.area());
            } else {
                fp.area_target = None;
            }
        }
        self.live_drift = None;
        self.commit_snapshot(before, fl.clone(), fl);
        if lock && !self.lock_explained_once {
            self.lock_explained_once = true;
            return Some(Toast::info(
                "Footprint locked: dragging one dimension automatically compensates the other to keep area exact",
            ));
        }
        None
    }

    pub fn set_area_target(&mut self, fp_id: &str, target_sqm: f64) -> Result<Option<Toast>, String> {
        if !target_sqm.is_finite() || target_sqm <= 0.0 {
            return Err("Area must be a positive number".into());
        }
        let Some(fp) = self.project.footprint(fp_id).cloned() else {
            return Err("Room not found".into());
        };
        if !fp.geometry.supports_area_lock() {
            return Err("Area lock is not available for free-draw rooms".into());
        }
        let (new_geom, exact) = fp.geometry.scale_to_area(target_sqm);
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.geometry = new_geom;
            m.area_lock = true;
            m.area_target = Some(target_sqm);
        }
        self.live_drift = if exact {
            None
        } else {
            self.project.footprint(fp_id).map(|f| f.geometry.area())
        };
        self.commit_snapshot(before, fl.clone(), fl);
        if !exact {
            Ok(Some(Toast::warning(
                "Minimum dimension limit reached — area cannot shrink further without unlocking",
            )))
        } else {
            Ok(None)
        }
    }

    /// Apply a precise numeric field edit from the inspector, respecting MIN_DIM & area lock.
    pub fn apply_geometry_numeric(
        &mut self,
        fp_id: &str,
        edit: GeometryNumericEdit,
    ) -> Result<Option<Toast>, String> {
        let Some(fp) = self.project.footprint(fp_id).cloned() else {
            return Err("Room not found".into());
        };
        let locked = fp.area_lock;
        let target_area = fp.area_target.unwrap_or_else(|| fp.geometry.area());
        let mut drift: Option<f64> = None;

        let new_geom = match (fp.geometry.clone(), edit) {
            (ShapeGeometry::Rect { y, w, h, rotation, .. }, GeometryNumericEdit::RectX(nx)) => {
                if !nx.is_finite() { return Err("Invalid X".into()); }
                ShapeGeometry::Rect { x: nx, y, w, h, rotation }
            }
            (ShapeGeometry::Rect { x, w, h, rotation, .. }, GeometryNumericEdit::RectY(ny)) => {
                if !ny.is_finite() { return Err("Invalid Y".into()); }
                ShapeGeometry::Rect { x, y: ny, w, h, rotation }
            }
            (ShapeGeometry::Rect { x, y, w: _, h, rotation }, GeometryNumericEdit::RectW(nw)) => {
                if !nw.is_finite() || nw < MIN_DIM {
                    return Err("Width must be at least 0.50 m".into());
                }
                let nh = if locked {
                    let c = target_area / nw;
                    if c < MIN_DIM {
                        drift = Some(nw * MIN_DIM);
                        MIN_DIM
                    } else {
                        c
                    }
                } else {
                    h
                };
                ShapeGeometry::Rect { x, y, w: nw, h: nh, rotation }
            }
            (ShapeGeometry::Rect { x, y, w, h: _, rotation }, GeometryNumericEdit::RectH(nh)) => {
                if !nh.is_finite() || nh < MIN_DIM {
                    return Err("Height must be at least 0.50 m".into());
                }
                let nw = if locked {
                    let c = target_area / nh;
                    if c < MIN_DIM {
                        drift = Some(nh * MIN_DIM);
                        MIN_DIM
                    } else {
                        c
                    }
                } else {
                    w
                };
                ShapeGeometry::Rect { x, y, w: nw, h: nh, rotation }
            }
            (ShapeGeometry::Rect { x, y, w, h, .. }, GeometryNumericEdit::RotationDeg(deg)) => {
                if !deg.is_finite() { return Err("Invalid rotation angle".into()); }
                ShapeGeometry::Rect { x, y, w, h, rotation: normalize_angle_rad(deg.to_radians()) }
            }
            (ShapeGeometry::Circle { cy, r, .. }, GeometryNumericEdit::CircleCx(cx)) => {
                if !cx.is_finite() { return Err("Invalid center X".into()); }
                ShapeGeometry::Circle { cx, cy, r }
            }
            (ShapeGeometry::Circle { cx, r, .. }, GeometryNumericEdit::CircleCy(cy)) => {
                if !cy.is_finite() { return Err("Invalid center Y".into()); }
                ShapeGeometry::Circle { cx, cy, r }
            }
            (ShapeGeometry::Circle { cx, cy, .. }, GeometryNumericEdit::CircleR(r)) => {
                if locked {
                    return Err("Unlock area before editing circle radius".into());
                }
                if !r.is_finite() || r < MIN_DIM {
                    return Err("Radius must be at least 0.50 m".into());
                }
                ShapeGeometry::Circle { cx, cy, r }
            }
            (ShapeGeometry::Tri { mut v }, GeometryNumericEdit::TriVertex { index, x, y }) => {
                if index >= 3 {
                    return Err("Invalid vertex index".into());
                }
                let mut target_pt = v[index];
                if let Some(nx) = x {
                    if !nx.is_finite() { return Err("Invalid X".into()); }
                    target_pt.x = nx;
                }
                if let Some(ny) = y {
                    if !ny.is_finite() { return Err("Invalid Y".into()); }
                    target_pt.y = ny;
                }
                if locked {
                    let j = (index + 1) % 3;
                    let k = (index + 2) % 3;
                    let ex = v[k].x - v[j].x;
                    let ey = v[k].y - v[j].y;
                    let len2 = ex * ex + ey * ey;
                    if len2 <= 1e-12 {
                        return Err("Degenerate triangle edge".into());
                    }
                    let vi = v[index];
                    let t = ((target_pt.x - vi.x) * ex + (target_pt.y - vi.y) * ey) / len2;
                    v[index] = Vec2::new(vi.x + t * ex, vi.y + t * ey);
                } else {
                    v[index] = target_pt;
                }
                let g = ShapeGeometry::Tri { v };
                if !g.is_valid() {
                    return Err("Triangle vertices cannot be collinear".into());
                }
                g
            }
            (ShapeGeometry::L { y, w, h, leg_w, leg_h, rotation, .. }, GeometryNumericEdit::LX(nx)) => {
                if !nx.is_finite() { return Err("Invalid X".into()); }
                ShapeGeometry::L { x: nx, y, w, h, leg_w, leg_h, rotation }
            }
            (ShapeGeometry::L { x, w, h, leg_w, leg_h, rotation, .. }, GeometryNumericEdit::LY(ny)) => {
                if !ny.is_finite() { return Err("Invalid Y".into()); }
                ShapeGeometry::L { x, y: ny, w, h, leg_w, leg_h, rotation }
            }
            (ShapeGeometry::L { x, y, w: _, h, leg_w, leg_h, rotation }, GeometryNumericEdit::LW(nw)) => {
                let min_w = leg_w + MIN_DIM;
                if !nw.is_finite() || nw < min_w {
                    return Err("Outer width must exceed left arm by at least 0.50 m".into());
                }
                let mut nh = h;
                if locked {
                    let min_h = leg_h + MIN_DIM;
                    let c = leg_h + (target_area - nw * leg_h) / leg_w;
                    if c < min_h {
                        nh = min_h;
                        drift = Some(crate::geometry::l_area(nw, nh, leg_w, leg_h));
                    } else {
                        nh = c;
                    }
                }
                ShapeGeometry::L { x, y, w: nw, h: nh, leg_w, leg_h, rotation }
            }
            (ShapeGeometry::L { x, y, w, h: _, leg_w, leg_h, rotation }, GeometryNumericEdit::LH(nh)) => {
                let min_h = leg_h + MIN_DIM;
                if !nh.is_finite() || nh < min_h {
                    return Err("Outer height must exceed bottom arm by at least 0.50 m".into());
                }
                let mut nw = w;
                if locked {
                    let min_w = leg_w + MIN_DIM;
                    let c = leg_w + (target_area - leg_w * nh) / leg_h;
                    if c < min_w {
                        nw = min_w;
                        drift = Some(crate::geometry::l_area(nw, nh, leg_w, leg_h));
                    } else {
                        nw = c;
                    }
                }
                ShapeGeometry::L { x, y, w: nw, h: nh, leg_w, leg_h, rotation }
            }
            (ShapeGeometry::L { x, y, w, h, leg_w: _, leg_h, rotation }, GeometryNumericEdit::LLegW(nlw)) => {
                if !nlw.is_finite() || nlw < MIN_DIM || nlw > w - MIN_DIM {
                    return Err("Left arm must stay between 0.50 m and (width − 0.50 m)".into());
                }
                let mut nlh = leg_h;
                if locked {
                    let c = (target_area - nlw * h) / (w - nlw);
                    if c < MIN_DIM {
                        nlh = MIN_DIM;
                        drift = Some(crate::geometry::l_area(w, h, nlw, nlh));
                    } else if c > h - MIN_DIM {
                        nlh = h - MIN_DIM;
                        drift = Some(crate::geometry::l_area(w, h, nlw, nlh));
                    } else {
                        nlh = c;
                    }
                }
                ShapeGeometry::L { x, y, w, h, leg_w: nlw, leg_h: nlh, rotation }
            }
            (ShapeGeometry::L { x, y, w, h, leg_w, leg_h: _, rotation }, GeometryNumericEdit::LLegH(nlh)) => {
                if !nlh.is_finite() || nlh < MIN_DIM || nlh > h - MIN_DIM {
                    return Err("Bottom arm must stay between 0.50 m and (height − 0.50 m)".into());
                }
                let mut nlw = leg_w;
                if locked {
                    let c = (target_area - nlh * w) / (h - nlh);
                    if c < MIN_DIM {
                        nlw = MIN_DIM;
                        drift = Some(crate::geometry::l_area(w, h, nlw, nlh));
                    } else if c > w - MIN_DIM {
                        nlw = w - MIN_DIM;
                        drift = Some(crate::geometry::l_area(w, h, nlw, nlh));
                    } else {
                        nlw = c;
                    }
                }
                ShapeGeometry::L { x, y, w, h, leg_w: nlw, leg_h: nlh, rotation }
            }
            (ShapeGeometry::L { x, y, w, h, leg_w, leg_h, .. }, GeometryNumericEdit::RotationDeg(deg)) => {
                if !deg.is_finite() { return Err("Invalid rotation angle".into()); }
                ShapeGeometry::L { x, y, w, h, leg_w, leg_h, rotation: normalize_angle_rad(deg.to_radians()) }
            }
            _ => return Err("Field does not match room shape".into()),
        };

        if new_geom == fp.geometry {
            return Ok(None);
        }

        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.geometry = new_geom;
        }
        self.live_drift = drift;
        self.commit_snapshot(before, fl.clone(), fl);

        if drift.is_some() {
            Ok(Some(Toast::warning(
                "Minimum dimension limit reached — area drifted from lock target",
            )))
        } else {
            Ok(None)
        }
    }

    pub fn is_footprint_drifted(&self, fp: &Footprint) -> bool {
        if !fp.area_lock {
            return false;
        }
        let Some(target) = fp.area_target else {
            return false;
        };
        (fp.geometry.area() - target).abs() > AREA_EPS
    }

    // -------------------------------------------------------------------------
    // Colour & Category commands
    // -------------------------------------------------------------------------

    /// Apply a custom fill (or `None` to inherit category/paper) to ALL selected rooms in 1 undo step.
    pub fn apply_fill_to_selection(&mut self, hex: Option<&str>) -> Option<Toast> {
        let normalized = match hex {
            Some(h) => match normalize_hex(h) {
                Some(n) => Some(n),
                None => return Some(Toast::error("Invalid hex colour")),
            },
            None => None,
        };
        let fp_ids = self.selected_footprint_ids();
        if fp_ids.is_empty() {
            return None;
        }
        let any_changed = fp_ids.iter().any(|id| {
            self.project
                .footprint(id)
                .is_some_and(|f| f.fill != normalized)
        });
        if !any_changed {
            self.preview_fill_hex = None;
            return None;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        for id in &fp_ids {
            if let Some(fp) = self.project.footprint_mut(id) {
                fp.fill = normalized.clone();
            }
        }
        if let Some(ref h) = normalized {
            push_recent(&mut self.project.recents, h);
        }
        self.preview_fill_hex = None;
        self.commit_snapshot(before, fl.clone(), fl);
        if fp_ids.len() > 1 {
            Some(Toast::info(format!("Updated fill on {} rooms", fp_ids.len())))
        } else {
            None
        }
    }

    pub fn save_palette_color(&mut self, hex: &str) -> Toast {
        let Some(norm) = normalize_hex(hex) else {
            return Toast::error("Invalid hex colour");
        };
        if self.project.palette.iter().any(|c| c == &norm) {
            return Toast::info("Colour is already saved in this project");
        }
        if self.project.palette.len() >= MAX_PALETTE {
            return Toast::warning(format!(
                "Project palette is full ({MAX_PALETTE} max) — remove a colour first"
            ));
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        self.project.palette.insert(0, norm.clone());
        self.commit_snapshot(before, fl.clone(), fl);
        Toast::success(format!("Saved {norm} to project palette"))
    }

    pub fn remove_palette_color(&mut self, hex: &str) -> Option<Toast> {
        let pos = self.project.palette.iter().position(|c| c == hex)?;
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        self.project.palette.remove(pos);
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info("Removed colour from palette"))
    }

    /// Assign a category (or None = uncategorized) to ALL selected rooms in one undo step.
    pub fn apply_category_to_selection(&mut self, category_id: Option<&str>) -> Option<Toast> {
        if let Some(cid) = category_id {
            self.project.category(cid)?;
        }
        let fp_ids = self.selected_footprint_ids();
        if fp_ids.is_empty() {
            return None;
        }
        let target = category_id.map(str::to_string);
        let any_changed = fp_ids.iter().any(|id| {
            self.project
                .footprint(id)
                .is_some_and(|f| f.category_id != target)
        });
        if !any_changed {
            return None;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        for id in &fp_ids {
            if let Some(fp) = self.project.footprint_mut(id) {
                fp.category_id = target.clone();
            }
        }
        self.commit_snapshot(before, fl.clone(), fl);
        let cat_name = category_id
            .and_then(|cid| self.project.category(cid))
            .map(|c| c.name.as_str())
            .unwrap_or("No category");
        if fp_ids.len() > 1 {
            Some(Toast::info(format!(
                "Assigned {} rooms to {cat_name}",
                fp_ids.len()
            )))
        } else {
            Some(Toast::info(format!("Category set to {cat_name}")))
        }
    }

    pub fn add_category(&mut self, name: &str) -> Result<Toast, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Category name cannot be empty".into());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        self.project.categories.push(Category::new(trimmed, None));
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::success(format!(
            "Added category '{trimmed}' — click its chip to assign a colour"
        )))
    }

    pub fn rename_category(&mut self, cat_id: &str, new_name: &str) -> Result<(), String> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err("Category name cannot be empty".into());
        }
        let Some(cat) = self.project.category(cat_id) else {
            return Err("Category not found".into());
        };
        if cat.name == trimmed {
            return Ok(());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(cat) = self.project.category_mut(cat_id) {
            cat.name = trimmed.to_string();
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(())
    }

    pub fn recolor_category(&mut self, cat_id: &str, hex: Option<&str>) -> Result<(), String> {
        let norm = match hex {
            Some(h) => Some(normalize_hex(h).ok_or_else(|| "Invalid hex colour".to_string())?),
            None => None,
        };
        let Some(cat) = self.project.category(cat_id) else {
            return Err("Category not found".into());
        };
        if cat.hex == norm {
            return Ok(());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(cat) = self.project.category_mut(cat_id) {
            cat.hex = norm;
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(())
    }

    pub fn delete_category(&mut self, cat_id: &str) -> Option<Toast> {
        let pos = self.project.categories.iter().position(|c| c.id == cat_id)?;
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let name = self.project.categories.remove(pos).name;
        let mut affected = 0usize;
        for fp in &mut self.project.footprints {
            if fp.category_id.as_deref() == Some(cat_id) {
                fp.category_id = None;
                affected += 1;
            }
        }
        self.commit_snapshot(before, fl.clone(), fl);
        if affected > 0 {
            Some(Toast::info(format!(
                "Deleted '{name}' — {affected} room(s) fell back to No category"
            )))
        } else {
            Some(Toast::info(format!("Deleted category '{name}'")))
        }
    }

    // -------------------------------------------------------------------------
    // Multi-floor Option B commands (strict add-only dedup + split delete + orphan guard)
    // -------------------------------------------------------------------------

    /// Floors that do NOT already host `fp_id` (used for the add-only floor picker).
    pub fn available_other_floors(&self, fp_id: &str) -> Vec<(String, String)> {
        self.project
            .floors
            .iter()
            .filter(|f| !f.rooms.iter().any(|r| r.fp_id == fp_id))
            .map(|f| (f.id.clone(), f.name.clone()))
            .collect()
    }

    /// Add-only Show on other floors (invariant from `desktop-presence-ordering.md`):
    /// filters unknown, current, already-present, and duplicate destination floor IDs.
    /// No-op produces zero history and zero dirty flag.
    pub fn show_on_other_floors(
        &mut self,
        fp_id: &str,
        additions: &[(String, PresenceRole)],
    ) -> Option<Toast> {
        self.project.footprint(fp_id)?;
        let mut seen_floors = HashSet::new();
        let mut valid_adds: Vec<(String, PresenceRole)> = Vec::new();
        for (fl_id, role) in additions {
            if fl_id == &self.active_floor_id || !seen_floors.insert(fl_id.clone()) {
                continue;
            }
            if let Some(floor) = self.project.floor(fl_id)
                && !floor.rooms.iter().any(|r| r.fp_id == fp_id) {
                    valid_adds.push((fl_id.clone(), *role));
                }
        }
        if valid_adds.is_empty() {
            return None;
        }

        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let count = valid_adds.len();
        for (dest_fl_id, role) in valid_adds {
            if let Some(floor) = self.project.floor_mut(&dest_fl_id) {
                floor.rooms.push(Presence::new(fp_id, role));
            }
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::success(format!(
            "Room added to {count} other floor(s)"
        )))
    }

    pub fn set_presence_role(
        &mut self,
        floor_id: &str,
        presence_id: &str,
        role: PresenceRole,
    ) -> Option<Toast> {
        let current = self
            .project
            .floor(floor_id)
            .and_then(|f| f.rooms.iter().find(|r| r.id == presence_id))
            .map(|r| r.role)?;
        if current == role {
            return None;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(pr) = self
            .project
            .floor_mut(floor_id)
            .and_then(|f| f.rooms.iter_mut().find(|r| r.id == presence_id))
        {
            pr.role = role;
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info(format!("Role changed to {}", role.label())))
    }

    pub fn presence_count_for_footprint(&self, fp_id: &str) -> usize {
        self.project
            .floors
            .iter()
            .filter(|f| f.rooms.iter().any(|r| r.fp_id == fp_id))
            .count()
    }

    /// True if removing `fp_id` from `self.active_floor_id` would remove the last occupied
    /// presence while one or more `OpenToBelow` openings still remain on other floors.
    pub fn removing_from_current_floor_orphans_openings(&self, fp_id: &str) -> bool {
        let mut remaining_occupied = 0usize;
        let mut remaining_openings = 0usize;
        for f in &self.project.floors {
            if f.id == self.active_floor_id {
                continue;
            }
            for r in &f.rooms {
                if r.fp_id == fp_id {
                    match r.role {
                        PresenceRole::Occupied => remaining_occupied += 1,
                        PresenceRole::OpenToBelow => remaining_openings += 1,
                    }
                }
            }
        }
        remaining_occupied == 0 && remaining_openings > 0
    }

    pub fn remove_from_current_floor(&mut self, fp_id: &str) -> Option<Toast> {
        if self.presence_count_for_footprint(fp_id) <= 1 {
            return Some(Toast::warning(
                "Room only appears on this floor — use Delete room everywhere",
            ));
        }
        let orphans = self.removing_from_current_floor_orphans_openings(fp_id);
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(floor) = self.project.floor_mut(&fl) {
            floor.rooms.retain(|r| r.fp_id != fp_id);
        }
        self.prune_stale_selection();
        self.commit_snapshot(before, fl.clone(), fl);
        if orphans {
            Some(Toast::warning(
                "Removed from this floor — openings on other floors no longer have an occupied room below",
            ))
        } else {
            Some(Toast::info("Removed room from this floor"))
        }
    }

    pub fn delete_room_everywhere(&mut self, fp_id: &str) -> Option<Toast> {
        let pos = self.project.footprints.iter().position(|f| f.id == fp_id)?;
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let label = self.project.footprints.remove(pos).label;
        for floor in &mut self.project.floors {
            floor.rooms.retain(|r| r.fp_id != fp_id);
        }
        self.prune_stale_selection();
        self.live_drift = None;
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info(format!("Deleted '{label}' everywhere")))
    }

    /// Bulk delete (Delete/Backspace key): deletes selected annotation if one is selected,
    /// or removes selected room presences from the current floor.
    pub fn delete_selected(&mut self) -> Option<Toast> {
        if !self.selected_annotations.is_empty() {
            return self.delete_selected_annotation();
        }
        if self.selection.is_empty() {
            return None;
        }
        let sel_set: HashSet<String> = self.selection.iter().cloned().collect();
        let affected_fps: Vec<String> = self.selected_footprint_ids();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();

        let removed_count = if let Some(floor) = self.project.floor_mut(&fl) {
            let before_len = floor.rooms.len();
            floor.rooms.retain(|r| !sel_set.contains(&r.id));
            before_len - floor.rooms.len()
        } else {
            0
        };
        if removed_count == 0 {
            return None;
        }

        // Check orphaned openings and drop unreferenced footprints.
        let mut orphaned_any = false;
        for fp_id in &affected_fps {
            let mut occ = 0usize;
            let mut open = 0usize;
            for floor in &self.project.floors {
                for r in &floor.rooms {
                    if &r.fp_id == fp_id {
                        match r.role {
                            PresenceRole::Occupied => occ += 1,
                            PresenceRole::OpenToBelow => open += 1,
                        }
                    }
                }
            }
            if occ == 0 && open == 0 {
                self.project.footprints.retain(|f| &f.id != fp_id);
            } else if occ == 0 && open > 0 {
                orphaned_any = true;
            }
        }

        self.selection.clear();
        self.live_drift = None;
        self.commit_snapshot(before, fl.clone(), fl);

        if orphaned_any {
            Some(Toast::warning(format!(
                "Removed {removed_count} room(s) — some openings on other floors now lack an occupied room below"
            )))
        } else if removed_count == 1 {
            Some(Toast::info("Room removed"))
        } else {
            Some(Toast::info(format!("Removed {removed_count} rooms")))
        }
    }

    // -------------------------------------------------------------------------
    // Floor-local layer ordering (`desktop-presence-ordering.md`)
    // -------------------------------------------------------------------------

    pub fn reorder_selection(&mut self, action: LayerAction) -> bool {
        if self.selection.is_empty() {
            return false;
        }
        let sel_set: HashSet<String> = self.selection.iter().cloned().collect();
        let Some(floor) = self.active_floor() else {
            return false;
        };
        let orig = floor.rooms.clone();
        let mut reordered = orig.clone();

        match action {
            LayerAction::BringToFront => {
                let mut unselected = Vec::new();
                let mut selected = Vec::new();
                for r in reordered {
                    if sel_set.contains(&r.id) {
                        selected.push(r);
                    } else {
                        unselected.push(r);
                    }
                }
                unselected.extend(selected);
                reordered = unselected;
            }
            LayerAction::SendToBack => {
                let mut selected = Vec::new();
                let mut unselected = Vec::new();
                for r in reordered {
                    if sel_set.contains(&r.id) {
                        selected.push(r);
                    } else {
                        unselected.push(r);
                    }
                }
                selected.extend(unselected);
                reordered = selected;
            }
            LayerAction::BringForward => {
                // Move each selected item forward one slot from front-to-back without jumping over another selected item.
                if reordered.len() >= 2 {
                    for i in (0..reordered.len() - 1).rev() {
                        if sel_set.contains(&reordered[i].id) && !sel_set.contains(&reordered[i + 1].id) {
                            reordered.swap(i, i + 1);
                        }
                    }
                }
            }
            LayerAction::SendBackward => {
                if reordered.len() >= 2 {
                    for i in 1..reordered.len() {
                        if sel_set.contains(&reordered[i].id) && !sel_set.contains(&reordered[i - 1].id) {
                            reordered.swap(i - 1, i);
                        }
                    }
                }
            }
        }

        if reordered == orig {
            return false;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(floor) = self.project.floor_mut(&fl) {
            floor.rooms = reordered;
        }
        self.commit_snapshot(before, fl.clone(), fl);
        true
    }

    // -------------------------------------------------------------------------
    // Per-Floor Annotation Commands (undoable, zero snapping)
    // -------------------------------------------------------------------------

    pub fn add_text_annotation(&mut self, world: Vec2, content: &str) -> Option<String> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return None;
        }
        let before = self.project.clone();
        let fl_id = self.active_floor_id.clone();
        let (leader_tip, leader_attach) = if self.annot_config.text_has_leader {
            let (tip, att) = self.compute_default_leader_tip(world);
            (Some(tip), att)
        } else {
            (None, None)
        };
        let an = Annotation::new(
            self.annot_config.color.clone(),
            self.annot_config.stroke_width,
            AnnotationKind::Text {
                pos: world,
                content: trimmed.to_string(),
                font_size: self.annot_config.text_size,
                bold: self.annot_config.text_bold,
                has_leader: self.annot_config.text_has_leader,
                leader_tip,
                leader_arrow: self.annot_config.text_leader_arrow,
                leader_attach,
            },
        );
        let id = an.id.clone();
        if let Some(floor) = self.project.floor_mut(&fl_id) {
            floor.annotations.push(an);
        }
        self.select_annotation(&id);
        self.commit_snapshot(before, fl_id.clone(), fl_id);
        Some(id)
    }

    pub fn update_annotation_text(&mut self, annot_id: &str, content: &str) {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return;
        }
        let unchanged = self
            .active_floor()
            .and_then(|f| f.annotations.iter().find(|a| a.id == annot_id))
            .is_some_and(|a| matches!(&a.kind, AnnotationKind::Text { content: c, .. } if c == trimmed));
        if unchanged {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Text { content: c, .. } = &mut an.kind
        {
            *c = trimmed.to_string();
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    pub fn set_annotation_color(&mut self, annot_id: &str, hex: &str) -> Result<(), String> {
        let norm = normalize_hex(hex).ok_or_else(|| "Invalid hex colour".to_string())?;
        let unchanged = self
            .active_floor()
            .and_then(|f| f.annotations.iter().find(|a| a.id == annot_id))
            .is_some_and(|a| a.color == norm);
        if unchanged {
            return Ok(());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
        {
            an.color = norm;
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(())
    }

    pub fn set_annotation_stroke_width(&mut self, annot_id: &str, width: f64) {
        let clamped = width.clamp(1.0, 40.0);
        let unchanged = self
            .active_floor()
            .and_then(|f| f.annotations.iter().find(|a| a.id == annot_id))
            .is_some_and(|a| (a.stroke_width - clamped).abs() < 1e-4);
        if unchanged {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
        {
            an.stroke_width = clamped;
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    pub fn set_line_style(
        &mut self,
        annot_id: &str,
        start_arrow: Option<ArrowEnd>,
        end_arrow: Option<ArrowEnd>,
        dashed: Option<bool>,
    ) {
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Line {
                start_arrow: sa,
                end_arrow: ea,
                dashed: d,
                ..
            } = &mut an.kind
        {
            if let Some(v) = start_arrow
                && *sa != v
            {
                *sa = v;
                changed = true;
            }
            if let Some(v) = end_arrow
                && *ea != v
            {
                *ea = v;
                changed = true;
            }
            if let Some(v) = dashed
                && *d != v
            {
                *d = v;
                changed = true;
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_text_style(&mut self, annot_id: &str, font_size: Option<f64>, bold: Option<bool>) {
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Text {
                font_size: fs,
                bold: b,
                ..
            } = &mut an.kind
        {
            if let Some(v) = font_size {
                let c = v.clamp(8.0, 64.0);
                if (*fs - c).abs() > 1e-4 {
                    *fs = c;
                    changed = true;
                }
            }
            if let Some(v) = bold
                && *b != v
            {
                *b = v;
                changed = true;
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_text_leader(&mut self, annot_id: &str, enable: bool) {
        let cur = self
            .active_floor()
            .and_then(|f| f.annotations.iter().find(|a| a.id == annot_id))
            .and_then(|a| {
                if let AnnotationKind::Text {
                    pos,
                    has_leader,
                    leader_tip,
                    ..
                } = &a.kind
                {
                    Some((*pos, *has_leader, *leader_tip))
                } else {
                    None
                }
            });
        let Some((pos, cur_has, cur_tip)) = cur else {
            return;
        };
        if cur_has == enable {
            return;
        }
        let default_init = if enable && cur_tip.is_none() {
            Some(self.compute_default_leader_tip(pos))
        } else {
            None
        };
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Text {
                has_leader,
                leader_tip,
                leader_attach,
                ..
            } = &mut an.kind
        {
            *has_leader = enable;
            if let Some((tip, att)) = default_init {
                *leader_tip = Some(tip);
                *leader_attach = att;
            }
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    pub fn set_text_leader_arrow(&mut self, annot_id: &str, arrow: ArrowEnd) {
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Text { leader_arrow, .. } = &mut an.kind
            && *leader_arrow != arrow
        {
            *leader_arrow = arrow;
            changed = true;
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn detach_text_leader(&mut self, annot_id: &str) {
        let fl = self.active_floor_id.clone();
        let resolved = self
            .active_floor()
            .and_then(|f| f.annotations.iter().find(|a| a.id == annot_id))
            .and_then(|a| a.resolved_leader_tip(&self.project, &fl));
        let before = self.project.clone();
        let mut changed = false;
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Text {
                leader_tip,
                leader_attach,
                ..
            } = &mut an.kind
            && leader_attach.is_some()
        {
            if let Some(pt) = resolved {
                *leader_tip = Some(pt);
            }
            *leader_attach = None;
            changed = true;
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_symbol_style(
        &mut self,
        annot_id: &str,
        symbol: Option<SymbolKind>,
        filled: Option<bool>,
        rotation_deg: Option<f64>,
    ) {
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Symbol {
                symbol: sym,
                filled: f,
                rotation: r,
                ..
            } = &mut an.kind
        {
            if let Some(v) = symbol
                && *sym != v
            {
                *sym = v;
                if !v.is_enclosed() {
                    *f = false;
                }
                changed = true;
            }
            if let Some(v) = filled
                && sym.is_enclosed()
                && *f != v
            {
                *f = v;
                changed = true;
            }
            if let Some(deg) = rotation_deg
                && deg.is_finite()
            {
                let rad = normalize_angle_rad(deg.to_radians());
                if (*r - rad).abs() > 1e-6 {
                    *r = rad;
                    changed = true;
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_selected_annotations_color(&mut self, hex: &str) -> Result<(), String> {
        let norm = normalize_hex(hex).ok_or_else(|| "Invalid hex colour".to_string())?;
        if self.selected_annotations.is_empty() {
            return Ok(());
        }
        let ids: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            for an in &mut floor.annotations {
                if ids.contains(&an.id) && an.color != norm {
                    an.color = norm.clone();
                    changed = true;
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
        Ok(())
    }

    pub fn set_selected_annotations_stroke_width(&mut self, width: f64) {
        let clamped = width.clamp(1.0, 40.0);
        if self.selected_annotations.is_empty() {
            return;
        }
        let ids: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            for an in &mut floor.annotations {
                if ids.contains(&an.id) && (an.stroke_width - clamped).abs() > 1e-4 {
                    an.stroke_width = clamped;
                    changed = true;
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_selected_annotations_line_style(
        &mut self,
        start_arrow: Option<ArrowEnd>,
        end_arrow: Option<ArrowEnd>,
        dashed: Option<bool>,
    ) {
        if self.selected_annotations.is_empty() {
            return;
        }
        let ids: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            for an in &mut floor.annotations {
                if ids.contains(&an.id)
                    && let AnnotationKind::Line {
                        start_arrow: sa,
                        end_arrow: ea,
                        dashed: d,
                        ..
                    } = &mut an.kind
                {
                    if let Some(v) = start_arrow
                        && *sa != v
                    {
                        *sa = v;
                        changed = true;
                    }
                    if let Some(v) = end_arrow
                        && *ea != v
                    {
                        *ea = v;
                        changed = true;
                    }
                    if let Some(v) = dashed
                        && *d != v
                    {
                        *d = v;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_selected_annotations_text_style(
        &mut self,
        font_size: Option<f64>,
        bold: Option<bool>,
    ) {
        if self.selected_annotations.is_empty() {
            return;
        }
        let ids: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            for an in &mut floor.annotations {
                if ids.contains(&an.id)
                    && let AnnotationKind::Text {
                        font_size: fs,
                        bold: b,
                        ..
                    } = &mut an.kind
                {
                    if let Some(v) = font_size {
                        let c = v.clamp(8.0, 64.0);
                        if (*fs - c).abs() > 1e-4 {
                            *fs = c;
                            changed = true;
                        }
                    }
                    if let Some(v) = bold
                        && *b != v
                    {
                        *b = v;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_selected_annotations_text_leader(&mut self, enable: bool) {
        if self.selected_annotations.is_empty() {
            return;
        }
        let ids = self.selected_annotations.clone();
        let defaults: Vec<_> = ids
            .iter()
            .filter_map(|id| {
                self.active_floor()
                    .and_then(|f| f.annotations.iter().find(|a| &a.id == id))
                    .and_then(|an| match &an.kind {
                        AnnotationKind::Text {
                            pos,
                            has_leader,
                            leader_tip,
                            ..
                        } if *has_leader != enable => {
                            let def = if enable && leader_tip.is_none() {
                                Some(self.compute_default_leader_tip(*pos))
                            } else {
                                None
                            };
                            Some((id.clone(), def))
                        }
                        _ => None,
                    })
            })
            .collect();
        if defaults.is_empty() {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(floor) = self.project.floor_mut(&fl) {
            for (id, def) in defaults {
                if let Some(an) = floor.annotations.iter_mut().find(|a| a.id == id)
                    && let AnnotationKind::Text {
                        has_leader,
                        leader_tip,
                        leader_attach,
                        ..
                    } = &mut an.kind
                {
                    *has_leader = enable;
                    if let Some((tip, att)) = def {
                        *leader_tip = Some(tip);
                        *leader_attach = att;
                    }
                }
            }
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    pub fn set_selected_annotations_text_leader_arrow(&mut self, arrow: ArrowEnd) {
        if self.selected_annotations.is_empty() {
            return;
        }
        let ids: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            for an in &mut floor.annotations {
                if ids.contains(&an.id)
                    && let AnnotationKind::Text { leader_arrow, .. } = &mut an.kind
                    && *leader_arrow != arrow
                {
                    *leader_arrow = arrow;
                    changed = true;
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_selected_annotations_symbol_style(
        &mut self,
        symbol: Option<SymbolKind>,
        filled: Option<bool>,
        rotation_deg: Option<f64>,
    ) {
        if self.selected_annotations.is_empty() {
            return;
        }
        let ids: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            for an in &mut floor.annotations {
                if ids.contains(&an.id)
                    && let AnnotationKind::Symbol {
                        symbol: sym,
                        filled: f,
                        rotation: r,
                        ..
                    } = &mut an.kind
                {
                    if let Some(v) = symbol
                        && *sym != v
                    {
                        *sym = v;
                        if !v.is_enclosed() {
                            *f = false;
                        }
                        changed = true;
                    }
                    if let Some(v) = filled
                        && sym.is_enclosed()
                        && *f != v
                    {
                        *f = v;
                        changed = true;
                    }
                    if let Some(deg) = rotation_deg
                        && deg.is_finite()
                    {
                        let rad = normalize_angle_rad(deg.to_radians());
                        if (*r - rad).abs() > 1e-6 {
                            *r = rad;
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn delete_selected_annotation(&mut self) -> Option<Toast> {
        if self.selected_annotations.is_empty() {
            return None;
        }
        let ids: HashSet<String> = self.selected_annotations.drain(..).collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let removed_count = if let Some(floor) = self.project.floor_mut(&fl) {
            let n = floor.annotations.len();
            floor.annotations.retain(|a| !ids.contains(&a.id));
            n.saturating_sub(floor.annotations.len())
        } else {
            0
        };
        if removed_count == 0 {
            return None;
        }
        self.commit_snapshot(before, fl.clone(), fl);
        if removed_count == 1 {
            Some(Toast::info("Annotation removed"))
        } else {
            Some(Toast::info(format!("Removed {removed_count} annotations")))
        }
    }

    // -------------------------------------------------------------------------
    // Floor-aware Undo & Redo
    // -------------------------------------------------------------------------

    pub fn undo(&mut self) -> Option<Toast> {
        // While sketching a Free-Draw room, Ctrl+Z deletes the last placed vertex!
        if self.free_draw_draft.is_some() {
            return self.free_draw_undo_vertex();
        }
        self.cancel_gesture();
        let current = self.project.clone();
        let cur_fl = self.active_floor_id.clone();
        let (restored, target_floor) = self.history.undo(current, &cur_fl)?;
        self.project = restored;
        self.active_floor_id = target_floor;
        self.sync_attached_leaders();
        self.prune_stale_selection();
        self.live_drift = None;
        self.preview_fill_hex = None;
        self.dirty = true;
        self.revision = self.revision.saturating_add(1);
        Some(Toast::info("Undone"))
    }

    pub fn redo(&mut self) -> Option<Toast> {
        self.cancel_gesture();
        let current = self.project.clone();
        let cur_fl = self.active_floor_id.clone();
        let (restored, target_floor) = self.history.redo(current, &cur_fl)?;
        self.project = restored;
        self.active_floor_id = target_floor;
        self.sync_attached_leaders();
        self.prune_stale_selection();
        self.live_drift = None;
        self.preview_fill_hex = None;
        self.dirty = true;
        self.revision = self.revision.saturating_add(1);
        Some(Toast::info("Redone"))
    }
}

fn push_recent(recents: &mut Vec<String>, hex: &str) {
    recents.retain(|c| c != hex);
    recents.insert(0, hex.to_string());
    recents.truncate(MAX_RECENTS);
}
