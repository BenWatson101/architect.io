//! Pure renderer-agnostic Editor state machine.
//!
//! Owns active project, floor navigation, per-floor viewports, multi-selection,
//! tool & drag state, shape-generic resize/draw/move pipeline, multi-floor Option B
//! presence actions, floor-local layer ordering, colour/category edits, and history.

use crate::color::{normalize_hex, MAX_PALETTE, MAX_RECENTS};
use crate::geometry::{
    closest_point_on_segment, move_poly_walls_to_planes, move_wall_to_plane,
    multiline_text_metrics, normalize_angle_rad,
    point_in_rect, polygon_area, polygon_is_simple, polyline_segment_intersects_existing,
    project_point_to_segment, rotate_pt, segment_intersects_rect, shared_collinear_overlap,
    signed_polygon_area, snap_angle_45, solve_poly_or_tri_single_wall_to_area,
    solve_polygon_area_lock, solve_polygon_area_lock_with_prev, solve_single_wall_to_area,
    walls_collinearity_error, Handle,
    HandleDir, HandleId, NoSnap, ALLOW_GLUED_WALL_ORTHO_FALLBACK_ON_AREA_TARGET, AREA_EPS,
    MIN_DIM, MIN_POLY_AREA,
};
use crate::history::HistoryStack;
use crate::model::{
    new_id, now_ms, Annotation, AnnotationKind, AppSettings, ArrowEnd, BBox, Category, Floor,
    Footprint, LeaderAnchorMode, LeaderAttachment, LeaderTextAttachment, Presence, PresenceRole,
    Project, ShapeGeometry, ShapeKind, SharedStr, SnapOptionKind, SnapOptions, SymbolKind, Vec2,
    VertexLock, WallGlue, WallRef, DEFAULT_LEADER_GAP_PX,
};
use crate::snap::{SnapContext, SnapGuide, SnapHit, SnapKind};
use crate::units::format_area_compact;
use std::collections::{HashMap, HashSet, VecDeque};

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
    Glue,
    Rotate,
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
            Tool::Glue => "Glue",
            Tool::Rotate => "Rotate",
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
    pub text_leader_gap: f64,
    pub text_leader_text_attach: LeaderTextAttachment,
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
            text_leader_gap: DEFAULT_LEADER_GAP_PX,
            text_leader_text_attach: LeaderTextAttachment::Middle,
            symbol: SymbolKind::BreakArrow,
            symbol_filled: false,
        }
    }
}

/// Snapshot stored on the in-app clipboard for Ctrl+C / Ctrl+V ghost placement.
#[derive(Debug, Clone)]
pub enum ClipboardContent {
    Rooms {
        items: Vec<(Footprint, PresenceRole)>,
        /// Internal wall glues connecting two copied rooms: `(idx_a, edge_a, idx_b, edge_b)`.
        internal_glues: Vec<(usize, usize, usize, usize)>,
        /// Combined world bounding box of all copied rooms at copy time.
        bbox: BBox,
    },
    Annotations {
        items: Vec<Annotation>,
        /// Combined world bounding box of all copied annotations at copy time.
        bbox: BBox,
    },
    Mixed {
        rooms: Vec<(Footprint, PresenceRole)>,
        internal_glues: Vec<(usize, usize, usize, usize)>,
        annotations: Vec<Annotation>,
        bbox: BBox,
    },
}

impl ClipboardContent {
    pub fn bbox(&self) -> BBox {
        match self {
            ClipboardContent::Rooms { bbox, .. }
            | ClipboardContent::Annotations { bbox, .. }
            | ClipboardContent::Mixed { bbox, .. } => *bbox,
        }
    }

    pub fn is_rooms(&self) -> bool {
        matches!(
            self,
            ClipboardContent::Rooms { .. } | ClipboardContent::Mixed { .. }
        )
    }

    pub fn count(&self) -> usize {
        match self {
            ClipboardContent::Rooms { items, .. } => items.len(),
            ClipboardContent::Annotations { items, .. } => items.len(),
            ClipboardContent::Mixed {
                rooms, annotations, ..
            } => rooms.len() + annotations.len(),
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        match self {
            ClipboardContent::Rooms { items, .. } => (items.len(), 0),
            ClipboardContent::Annotations { items, .. } => (0, items.len()),
            ClipboardContent::Mixed {
                rooms, annotations, ..
            } => (rooms.len(), annotations.len()),
        }
    }
}

/// Active ghost-outline placement state after Ctrl+V, following cursor until left-click or Esc.
/// The bottom-left corner of the clipboard bounding box `(bbox.x, bbox.max_y())` tracks `anchor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PastePreview {
    pub anchor: Vec2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnnotHandle {
    LineVertex(usize),
    SymbolCornerSE,
    SymbolRotate,
    LeaderTip,
    /// Dedicated move handle beside an unattached-leader text box: drags ONLY the text position
    /// while leaving the leader tip fixed in world space.
    TextMoveOnly,
    /// Aspect-ratio-locked corner resize handles on imported Media (`0=TL, 1=TR, 2=BR, 3=BL`).
    MediaCorner(usize),
}

/// One-shot single-vertex snap override opened via `Shift + Right-Click` while sketching a Free-Draw room.
#[derive(Debug, Clone, PartialEq)]
pub enum FreeDrawSnapOverride {
    /// Force ONLY this specific OSNAP kind for the next vertex placement.
    Only(SnapOptionKind),
    /// Disable all snapping for the next vertex placement.
    None,
    /// Two-click midpoint override: pick P1 -> pick P2 -> immediately place vertex at `(P1 + P2) / 2`.
    MidBetweenTwoPoints {
        first_pt: Option<Vec2>,
        preview_pt: Vec2,
    },
}

/// Render-order actions for imported Media annotations (stepping cleanly across the room layer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaOrderAction {
    Bottom,
    MoveBack,
    MoveFront,
    Top,
}

/// Interactive ghost outline following the cursor after choosing a PDF/PNG/JPG file to import.
#[derive(Debug, Clone)]
pub struct MediaPlacePreview {
    pub name: String,
    pub png_base64: SharedStr,
    pub px_w: u32,
    pub px_h: u32,
    pub center_world: Vec2,
    pub w_m: f64,
    pub h_m: f64,
}

/// Interactive two-point calibration tool for scaling an imported Media annotation to real dimensions.
#[derive(Debug, Clone)]
pub struct MediaScaleDraft {
    pub annot_id: String,
    pub p1: Option<Vec2>,
    pub p2: Option<Vec2>,
    pub preview_pt: Vec2,
}

#[derive(Debug, Clone)]
pub struct AnnotLineDraft {
    pub pts: Vec<Vec2>,
    pub preview_pt: Option<Vec2>,
}

#[derive(Debug, Clone)]
pub struct FreeDrawDraft {
    pub pts: Vec<Vec2>,
    pub preview_pt: Option<Vec2>,
    pub closing_hover: bool,
    pub invalid_segment: bool,
}

/// Interactive vertex lock badge rendered next to each editable vertex of a
/// Free-Draw (`Poly`, in vertex-edit mode) or Triangle (`Tri`, when selected) room.
#[derive(Debug, Clone)]
pub struct VertexLockBadge {
    pub fp_id: String,
    pub vertex_idx: usize,
    pub vertex_pos: Vec2,
    pub badge_pos: Vec2,
    pub lock: VertexLock,
    pub is_manual: bool,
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

/// Hover / hit-test result for a glued wall seam or candidate wall pair in Glue / Select tools.
#[derive(Debug, Clone, PartialEq)]
pub struct GlueSeamHit {
    pub glue_id: Option<String>,
    pub wall_a: WallRef,
    pub wall_b: Option<WallRef>,
    pub seg_a: Vec2,
    pub seg_b: Vec2,
}

/// Active wall glue visualization segment on the current floor:
/// - `separated == false`: two glued walls overlap/touch -> solid purple seam along `[seg_a, seg_b]`
/// - `separated == true`: two glued walls were resized apart along their shared plane -> dashed
///   purple connector from the closest vertex on room A (`seg_a`) to the closest vertex on room B
///   (`seg_b`) with the padlock badge at its midpoint!
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveGlueSeam {
    pub glue_id: String,
    pub wall_a: WallRef,
    pub wall_b: WallRef,
    pub seg_a: Vec2,
    pub seg_b: Vec2,
    pub separated: bool,
}

/// Target clicked while holding `Ctrl` during a Move gesture: releasing without dragging
/// toggles this item in multi-selection (preserving rooms + annotations together), whereas
/// dragging >2.5 px clones the selected item(s) in place!
#[derive(Debug, Clone)]
pub enum CtrlDupTarget {
    Room(String),
    Annot(String),
}

#[derive(Debug, Clone)]
pub enum DragGesture {
    Move {
        p0: Vec2,
        anchor_fp_id: String,
        orig_geoms: Vec<(String, ShapeGeometry)>,
        /// Co-selected per-floor annotations moving (or Ctrl+Drag duplicating) alongside rooms!
        orig_annots: Vec<(String, Annotation)>,
        pre_snapshot: Project,
        moved: bool,
        ctrl_duplicate_from: Option<CtrlDupTarget>,
        duplicated_yet: bool,
    },
    Resize {
        p0: Vec2,
        fp_id: String,
        handle: HandleId,
        g0: ShapeGeometry,
        pre_snapshot: Project,
        moved: bool,
        /// `true` once the user clicked & released a room side/corner/radius/vertex handle without
        /// dragging (or invoked Shift+Right-Click snap override mid-drag) so it tracks the cursor
        /// freely until the next left-click (or Esc cancel)!
        click_move: bool,
    },
    GlueWallDrag {
        p0: Vec2,
        primary_wall: WallRef,
        plane_normal: Vec2,
        seam_origin: Vec2,
        seam_half_span: f64,
        pre_snapshot: Project,
        moved: bool,
        /// `true` when clicking & releasing a glued wall seam without dragging so the glued wall
        /// follows the cursor until the next left-click (or Esc cancel).
        click_move: bool,
    },
    Rotate {
        fp_id: String,
        pivot: Vec2,
        base_angle: f64,
        start_pointer_angle: f64,
        g0: ShapeGeometry,
        orig_geoms: Vec<(String, ShapeGeometry)>,
        pre_snapshot: Project,
        moved: bool,
        live_angle_rad: f64,
        snapped_45: bool,
    },
    MoveRoomLabel {
        fp_id: String,
        start_anchor: Vec2,
        p0: Vec2,
        pre_snapshot: Project,
        moved: bool,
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
        ctrl_duplicate_from: Option<String>,
        duplicated_yet: bool,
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

struct ResizeEvalResult {
    solved: HashMap<String, ShapeGeometry>,
    snaps: Vec<SnapHit>,
    drift: Option<f64>,
}

/// Active 3-click Rotate tool state:
/// 1) Click pivot point/vertex -> `PickingRefRay`
/// 2) Click second point/vertex to establish reference ray -> `Rotating`
/// 3) Move mouse (with live angle arc + 45° snap) and click to commit rotation!
#[derive(Debug, Clone)]
pub enum RotateToolStage {
    PickingRefRay {
        pivot: Vec2,
        preview_pt: Vec2,
    },
    Rotating {
        pivot: Vec2,
        ref_pt: Vec2,
        ref_angle: f64,
        current_pt: Vec2,
        delta_angle_rad: f64,
        snapped_45: bool,
        orig_geoms: Vec<(String, ShapeGeometry)>,
        pre_snapshot: Box<Project>,
    },
}

#[derive(Debug, Clone)]
pub struct RotateToolDraft {
    pub stage: RotateToolStage,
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
    /// Active Free-Draw boundary sketch (polyline before auto-closing).
    pub free_draw_draft: Option<FreeDrawDraft>,
    /// Single-vertex snap override opened via `Shift + Right-Click` during Free-Draw.
    pub free_draw_snap_override: Option<FreeDrawSnapOverride>,
    /// Active N-click detail line annotation draft (Esc finishes at last click).
    pub annot_line_draft: Option<AnnotLineDraft>,
    /// Interactive ghost outline when placing an imported PDF/PNG/JPG annotation.
    pub media_place_preview: Option<MediaPlacePreview>,
    /// Interactive 2-point scale calibration tool on a selected Media annotation.
    pub media_scale_draft: Option<MediaScaleDraft>,
    /// Footprint ID currently in double-click polygon vertex-edit mode.
    pub editing_poly_fp_id: Option<String>,
    pub hovered_poly_edge: Option<usize>,
    pub poly_drag_rejected: bool,
    /// Hovered vertex lock badge index (on active Poly vertex-edit or selected Tri).
    pub hovered_vertex_lock_idx: Option<usize>,
    /// Active custom-axis reference wall picker: `(fp_id, vertex_idx)` awaiting click on any room wall.
    pub pending_custom_axis_lock: Option<(String, usize)>,
    /// Live hovered wall segment `(a, b)` during custom-axis reference picking.
    pub hovered_custom_axis_edge: Option<(Vec2, Vec2)>,
    /// Pending first wall selected during two-click Glue tool interaction.
    pub pending_glue_wall: Option<WallRef>,
    /// Active 3-click Rotate tool draft (`Tool::Rotate`).
    pub rotate_draft: Option<RotateToolDraft>,
    /// Currently hovered glued seam (in Select tool) or glueable wall/seam (in Glue tool).
    pub hovered_glue_seam: Option<GlueSeamHit>,
    /// Live mouse-following warning shown when an area lock or minimum bound blocks a glued wall drag.
    pub glue_drag_warning: Option<String>,
    /// Selected / hovered per-floor annotation IDs (first element is anchor; mutually exclusive with room selection).
    pub selected_annotations: Vec<String>,
    pub hovered_annotation_id: Option<String>,
    pub hovered_annot_handle: Option<AnnotHandle>,
    pub annot_config: AnnotationToolConfig,
    /// Pending inline text placement world coordinate (set when user clicks with AnnotText tool).
    pub pending_text_placement: Option<Vec2>,
    /// In-app clipboard populated by Ctrl+C (rooms or annotations, preserving multi-select layouts).
    pub clipboard: Option<ClipboardContent>,
    /// Live ghost outline following cursor after Ctrl+V until left-click or Esc.
    pub paste_preview: Option<PastePreview>,
    pub viewports: HashMap<String, Viewport>,
    pub fitted_floors: HashSet<String>,
    /// Last observed logical pixel size of the canvas viewport, used to clip snapping strictly
    /// to features currently visible on screen.
    pub canvas_size: Option<(f64, f64)>,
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
            free_draw_snap_override: None,
            annot_line_draft: None,
            media_place_preview: None,
            media_scale_draft: None,
            editing_poly_fp_id: None,
            hovered_poly_edge: None,
            poly_drag_rejected: false,
            hovered_vertex_lock_idx: None,
            pending_custom_axis_lock: None,
            hovered_custom_axis_edge: None,
            pending_glue_wall: None,
            rotate_draft: None,
            hovered_glue_seam: None,
            glue_drag_warning: None,
            selected_annotations: Vec::new(),
            hovered_annotation_id: None,
            hovered_annot_handle: None,
            annot_config: AnnotationToolConfig::default(),
            pending_text_placement: None,
            clipboard: None,
            paste_preview: None,
            viewports: HashMap::new(),
            fitted_floors: HashSet::new(),
            canvas_size: None,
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

    pub fn set_canvas_size(&mut self, w: f64, h: f64) {
        if w.is_finite() && h.is_finite() && w > 1.0 && h > 1.0 {
            self.canvas_size = Some((w, h));
        }
    }

    /// World-space bounding box currently visible on screen, when the canvas pixel size is known.
    pub fn visible_world_rect(&self) -> Option<BBox> {
        let (cw, ch) = self.canvas_size?;
        if cw <= 1.0 || ch <= 1.0 {
            return None;
        }
        let vp = self.viewport();
        let tl = vp.s2w(0.0, 0.0);
        let br = vp.s2w(cw, ch);
        Some(BBox::from_points(tl, br))
    }

    fn build_snap_ctx(
        &self,
        exclude: &[String],
        snap_on: bool,
        settings: &AppSettings,
    ) -> SnapContext {
        SnapContext::build_full(
            &self.project,
            &self.active_floor_id,
            exclude,
            snap_on,
            settings.grid,
            settings.grid_step_m,
            self.viewport().zoom,
            crate::snap::FREE_DRAW_SHOOT_SNAP_LINES,
            self.visible_world_rect(),
            settings.snap_options,
        )
    }

    pub fn ensure_floor_fitted(&mut self, canvas_w: f64, canvas_h: f64) {
        self.set_canvas_size(canvas_w, canvas_h);
        if !self.fitted_floors.contains(&self.active_floor_id) && canvas_w > 40.0 && canvas_h > 40.0 {
            self.fit_view(canvas_w, canvas_h);
        }
    }

    pub fn fit_view(&mut self, canvas_w: f64, canvas_h: f64) {
        self.set_canvas_size(canvas_w, canvas_h);
        let bounds = self.floor_bounds(&self.active_floor_id);
        self.viewport_mut().fit_bounds(bounds, canvas_w, canvas_h);
        self.fitted_floors.insert(self.active_floor_id.clone());
    }

    pub fn is_dragging(&self) -> bool {
        self.gesture.is_some()
    }

    /// True only when an active drag or interactive rotation is mutating uncommitted preview geometry.
    pub fn is_mutating_drag(&self) -> bool {
        matches!(
            self.gesture,
            Some(DragGesture::Move { moved: true, .. })
                | Some(DragGesture::Resize { moved: true, .. })
                | Some(DragGesture::GlueWallDrag { moved: true, .. })
                | Some(DragGesture::Rotate { moved: true, .. })
                | Some(DragGesture::MoveRoomLabel { moved: true, .. })
                | Some(DragGesture::Draw { .. })
                | Some(DragGesture::AnnotDrawScribble { .. })
                | Some(DragGesture::AnnotDrawSymbol { .. })
                | Some(DragGesture::AnnotMove { moved: true, .. })
                | Some(DragGesture::AnnotHandleDrag { moved: true, .. })
        ) || matches!(
            self.rotate_draft,
            Some(RotateToolDraft {
                stage: RotateToolStage::Rotating { .. }
            })
        )
    }

    /// Last committed `Project` snapshot (Edge Case 3): during any uncommitted live drag or
    /// 3-click rotation preview, returns the pre-gesture snapshot so autosave never persists
    /// cancelled preview geometry to disk!
    pub fn committed_project(&self) -> &Project {
        match &self.gesture {
            Some(DragGesture::Move { pre_snapshot, .. })
            | Some(DragGesture::Resize { pre_snapshot, .. })
            | Some(DragGesture::GlueWallDrag { pre_snapshot, .. })
            | Some(DragGesture::Rotate { pre_snapshot, .. })
            | Some(DragGesture::MoveRoomLabel { pre_snapshot, .. })
            | Some(DragGesture::AnnotMove { pre_snapshot, .. })
            | Some(DragGesture::AnnotHandleDrag { pre_snapshot, .. }) => pre_snapshot,
            _ => match &self.rotate_draft {
                Some(RotateToolDraft {
                    stage: RotateToolStage::Rotating { pre_snapshot, .. },
                }) => pre_snapshot.as_ref(),
                _ => &self.project,
            },
        }
    }

    pub fn is_mixed_selection(&self) -> bool {
        !self.selection.is_empty() && !self.selected_annotations.is_empty()
    }

    pub fn is_click_moving_vertex(&self) -> bool {
        matches!(
            self.gesture,
            Some(
                DragGesture::Resize {
                    click_move: true,
                    ..
                } | DragGesture::GlueWallDrag {
                    click_move: true,
                    ..
                }
            )
        )
    }

    /// Returns `true` whenever `Shift + Right-Click` can open the one-shot Snap Override menu:
    /// Free-Draw sketching, 2-click room placement, or dragging/click-moving ANY room side/vertex!
    pub fn supports_snap_override(&self) -> bool {
        self.tool == Tool::FreeDraw
            || self.tool.draw_kind().is_some()
            || matches!(
                self.gesture,
                Some(
                    DragGesture::Resize { .. }
                        | DragGesture::GlueWallDrag { .. }
                        | DragGesture::Draw { .. }
                )
            )
    }

    /// Promotes an active hold-drag (`Resize` or `GlueWallDrag`) to click-move mode when the user
    /// triggers `Shift + Right-Click` mid-drag, so releasing LMB to pick a snap override option
    /// keeps the side or vertex smoothly attached to the cursor!
    pub fn promote_active_drag_to_click_move(&mut self) {
        match &mut self.gesture {
            Some(DragGesture::Resize { click_move, .. })
            | Some(DragGesture::GlueWallDrag { click_move, .. }) => {
                *click_move = true;
            }
            _ => {}
        }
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
        if self.selected_annotations.len() != 1 || !self.selection.is_empty() {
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
            AnnotationKind::Line { pts, .. } if self.tool == Tool::Select => pts
                .iter()
                .enumerate()
                .map(|(i, &p)| (AnnotHandle::LineVertex(i), p))
                .collect(),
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
                bold,
                has_leader: true,
                leader_attach,
                leader_text_attach,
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
                    let m = multiline_text_metrics(content, eff_fs, *bold, *leader_text_attach);
                    let text_hw = (m.block_half_w / z).max(0.25);
                    let side = if tip.x >= pos.x { -1.0 } else { 1.0 };
                    let drag_pos = Vec2::new(pos.x + side * (text_hw + 18.0 / z), pos.y);
                    out.push((AnnotHandle::TextMoveOnly, drag_pos));
                }
                out
            }
            AnnotationKind::Media { x, y, w, h, .. } if self.tool == Tool::Select => vec![
                (AnnotHandle::MediaCorner(0), Vec2::new(*x, *y)),
                (AnnotHandle::MediaCorner(1), Vec2::new(*x + *w, *y)),
                (AnnotHandle::MediaCorner(2), Vec2::new(*x + *w, *y + *h)),
                (AnnotHandle::MediaCorner(3), Vec2::new(*x, *y + *h)),
            ],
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

    /// Single-room resize, rotation, and label-drag handles (default settings scale).
    pub fn active_handles(&self) -> Vec<Handle> {
        self.active_handles_scaled(&AppSettings::default())
    }

    /// Single-room resize, rotation, and label-drag handles respecting current text scale & visibility.
    pub fn active_handles_scaled(&self, settings: &AppSettings) -> Vec<Handle> {
        if self.selection.len() != 1 || !self.selected_annotations.is_empty() || self.tool != Tool::Select {
            return Vec::new();
        }
        let Some(pr) = self.anchor_presence() else {
            return Vec::new();
        };
        let Some(fp) = self.project.footprint(&pr.fp_id) else {
            return Vec::new();
        };
        let poly_edit = self.editing_poly_fp_id.as_deref() == Some(fp.id.as_str());
        let zoom = self.viewport().zoom.max(1e-3);
        let mut out = fp.geometry.handles(fp.area_lock, zoom, poly_edit);

        // Append the draggable room-label handle beside the room's label/dims/area block
        // whenever any room text is visible and we're not editing polygon vertices.
        if !poly_edit {
            let show_label = settings.show_labels && fp.show_label;
            let show_dims = settings.show_dims
                && fp.show_dims
                && pr.role == PresenceRole::Occupied
                && !matches!(fp.geometry, ShapeGeometry::Poly { .. });
            let show_area =
                settings.show_area && fp.show_area && pr.role == PresenceRole::Occupied;
            if show_label || show_dims || show_area {
                let ts = settings.text_size_scale();
                let mut max_w_px = 28.0_f64;
                if show_label {
                    let lbl_txt = if pr.role == PresenceRole::OpenToBelow {
                        format!("{} (opening)", fp.label)
                    } else {
                        fp.label.clone()
                    };
                    let fs = (12.5 * ts).clamp(5.0, 64.0);
                    max_w_px = max_w_px.max(lbl_txt.chars().count() as f64 * fs * 0.56);
                }
                if show_dims {
                    let dims = fp.geometry.dims_readout_compact(settings.unit);
                    let fs = (10.5 * ts).clamp(4.5, 56.0);
                    max_w_px = max_w_px.max(dims.chars().count() as f64 * fs * 0.62);
                }
                if show_area {
                    let area = format_area_compact(fp.geometry.area(), settings.unit);
                    let fs = (10.8 * ts).clamp(4.5, 56.0);
                    max_w_px = max_w_px.max(area.chars().count() as f64 * fs * 0.62);
                }
                let anchor = fp.label_anchor();
                let handle_pos = Vec2::new(anchor.x + (max_w_px * 0.5 + 16.0) / zoom, anchor.y);
                out.push(Handle {
                    id: HandleId::RoomLabel,
                    pos: handle_pos,
                    dir: HandleDir::Move,
                    rejected: false,
                });
            }
        }
        out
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
        self.hovered_vertex_lock_idx = None;
        self.pending_custom_axis_lock = None;
        self.hovered_custom_axis_edge = None;
    }

    // -------------------------------------------------------------------------
    // Per-Vertex Area Lock Badges, Smart Auto-Lock Inference & Custom Axis Picker
    // -------------------------------------------------------------------------

    /// Vertex lock badges currently visible on canvas:
    /// - For Free-Draw (`Poly`) rooms: shown in Vertex & Lock Edit Mode (`editing_poly_fp_id`).
    /// - For Triangle (`Tri`) rooms: shown whenever a single Triangle is selected in Select mode.
    pub fn active_vertex_lock_badges(&self) -> Vec<VertexLockBadge> {
        if self.tool != Tool::Select || self.selection.len() != 1 || !self.selected_annotations.is_empty() {
            return Vec::new();
        }
        let Some(fp) = self.anchor_footprint() else {
            return Vec::new();
        };
        let pts: Vec<Vec2> = match &fp.geometry {
            ShapeGeometry::Poly { pts }
                if self.editing_poly_fp_id.as_deref() == Some(fp.id.as_str()) =>
            {
                pts.clone()
            }
            ShapeGeometry::Tri { v } => v.to_vec(),
            _ => return Vec::new(),
        };
        let n = pts.len();
        if n < 3 {
            return Vec::new();
        }
        let winding = if signed_polygon_area(&pts) >= 0.0 {
            1.0
        } else {
            -1.0
        };
        let off = 21.0 / self.viewport().zoom.max(1e-3);
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let prev = pts[(i + n - 1) % n];
            let curr = pts[i];
            let next = pts[(i + 1) % n];
            let edge_out_normal = |a: Vec2, b: Vec2| -> Vec2 {
                let dx = b.x - a.x;
                let dy = b.y - a.y;
                let len = dx.hypot(dy);
                if len <= 1e-9 {
                    return Vec2::ZERO;
                }
                // In screen Y-down coords, CW (`signed_area > 0`) has outward normal `(dy, -dx)`.
                Vec2::new(winding * dy / len, -winding * dx / len)
            };
            let n1 = edge_out_normal(prev, curr);
            let n2 = edge_out_normal(curr, next);
            let mut bx = n1.x + n2.x;
            let mut by = n1.y + n2.y;
            let blen = bx.hypot(by);
            if blen > 1e-4 {
                bx /= blen;
                by /= blen;
            } else if n1.x.hypot(n1.y) > 1e-4 {
                bx = n1.x;
                by = n1.y;
            } else {
                bx = 0.0;
                by = -1.0;
            }
            out.push(VertexLockBadge {
                fp_id: fp.id.clone(),
                vertex_idx: i,
                vertex_pos: curr,
                badge_pos: Vec2::new(curr.x + bx * off, curr.y + by * off),
                lock: fp.vertex_lock(i),
                is_manual: fp.is_vertex_lock_manual(i),
            });
        }
        out
    }

    pub fn hit_test_vertex_lock_badge(
        &self,
        screen_x: f64,
        screen_y: f64,
    ) -> Option<VertexLockBadge> {
        let vp = self.viewport();
        let mut best: Option<(f64, VertexLockBadge)> = None;
        for b in self.active_vertex_lock_badges() {
            let (bx, by) = vp.w2s(b.badge_pos);
            let d = (f64::from(bx) - screen_x).hypot(f64::from(by) - screen_y);
            if d <= 12.0 && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                best = Some((d, b));
            }
        }
        best.map(|(_, b)| b)
    }

    /// Hit-test a vertex of a single selected Triangle room (for right-click lock menu).
    pub fn hit_test_tri_vertex(&self, screen_x: f64, screen_y: f64) -> Option<(String, usize)> {
        if self.tool != Tool::Select || self.selection.len() != 1 {
            return None;
        }
        let fp = self.anchor_footprint()?;
        let ShapeGeometry::Tri { v } = &fp.geometry else {
            return None;
        };
        let vp = self.viewport();
        let mut best: Option<(f64, usize)> = None;
        for (i, &pt) in v.iter().enumerate() {
            let (sx, sy) = vp.w2s(pt);
            let d = (f64::from(sx) - screen_x).hypot(f64::from(sy) - screen_y);
            if d <= 11.0 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, i));
            }
        }
        best.map(|(_, i)| (fp.id.clone(), i))
    }

    pub fn set_vertex_lock(
        &mut self,
        fp_id: &str,
        vertex_idx: usize,
        lock: VertexLock,
    ) -> Option<Toast> {
        if !lock.is_valid() {
            return None;
        }
        let fp = self.project.footprint(fp_id)?;
        let n = fp.vertex_count();
        if vertex_idx >= n {
            return None;
        }
        self.pending_custom_axis_lock = None;
        self.hovered_custom_axis_edge = None;
        if fp.vertex_lock(vertex_idx) == lock && fp.is_vertex_lock_manual(vertex_idx) {
            return None;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.set_vertex_lock(vertex_idx, lock);
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info(format!(
            "Vertex {} set to {}",
            vertex_idx + 1,
            lock.label()
        )))
    }

    /// Preview what `Automatic` mode would infer right now for vertex `vertex_idx` on `fp_id`.
    pub fn preview_auto_vertex_lock(&self, fp_id: &str, vertex_idx: usize) -> VertexLock {
        let Some(fp) = self.project.footprint(fp_id) else {
            return VertexLock::Unlocked;
        };
        let pt = match &fp.geometry {
            ShapeGeometry::Poly { pts } => pts.get(vertex_idx).copied(),
            ShapeGeometry::Tri { v } => v.get(vertex_idx).copied(),
            _ => None,
        };
        let Some(pt) = pt else {
            return VertexLock::Unlocked;
        };
        self.infer_single_vertex_lock(fp_id, pt)
    }

    /// Switch a vertex back to Automatic lock inference (`vertex_locks_manual[idx] = false`)
    /// and immediately re-detect its constraint from touching neighbor geometry across all floors.
    pub fn set_vertex_lock_automatic(&mut self, fp_id: &str, vertex_idx: usize) -> Option<Toast> {
        let fp = self.project.footprint(fp_id)?;
        if vertex_idx >= fp.vertex_count() {
            return None;
        }
        self.pending_custom_axis_lock = None;
        self.hovered_custom_axis_edge = None;
        let detected = self.preview_auto_vertex_lock(fp_id, vertex_idx);
        if !fp.is_vertex_lock_manual(vertex_idx) && fp.vertex_lock(vertex_idx) == detected {
            return None;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.reset_vertex_lock_to_auto(vertex_idx, detected);
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info(format!(
            "Vertex {} set to Automatic ({})",
            vertex_idx + 1,
            detected.label()
        )))
    }

    pub fn start_custom_axis_pick(&mut self, fp_id: &str, vertex_idx: usize) -> Toast {
        self.pending_custom_axis_lock = Some((fp_id.to_string(), vertex_idx));
        self.hovered_custom_axis_edge = None;
        Toast::info(format!(
            "Click any room wall to set custom axis for Vertex {} (Esc to cancel)",
            vertex_idx + 1
        ))
    }

    pub fn cancel_custom_axis_pick(&mut self) -> bool {
        if self.pending_custom_axis_lock.take().is_some() {
            self.hovered_custom_axis_edge = None;
            return true;
        }
        false
    }

    /// Hit-test the nearest straight wall edge of ANY room on the active floor (for custom axis lock picking).
    pub fn hit_test_any_room_wall_edge(
        &self,
        screen_x: f64,
        screen_y: f64,
    ) -> Option<(Vec2, Vec2)> {
        let floor = self.active_floor()?;
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        let tol = 14.0 / vp.zoom.max(1e-3);
        let mut best: Option<(f64, Vec2, Vec2)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            let Some(poly) = fp.geometry.outline_polygon() else {
                continue;
            };
            let n = poly.len();
            for i in 0..n {
                let a = poly[i];
                let b = poly[(i + 1) % n];
                if a.dist(b) <= 1e-6 {
                    continue;
                }
                let (_, _, d) = project_point_to_segment(world, a, b);
                if d <= tol && best.as_ref().is_none_or(|(bd, _, _)| d < *bd) {
                    best = Some((d, a, b));
                }
            }
        }
        best.map(|(_, a, b)| (a, b))
    }

    /// Complete an active custom-axis pick by snapshotting the angle of the clicked room wall.
    pub fn handle_custom_axis_pick_click(
        &mut self,
        screen_x: f64,
        screen_y: f64,
    ) -> Option<Toast> {
        let (fp_id, vertex_idx) = self.pending_custom_axis_lock.clone()?;
        let Some((a, b)) = self.hit_test_any_room_wall_edge(screen_x, screen_y) else {
            return Some(Toast::info(
                "Click a wall edge on any room to align the axis (or press Esc)",
            ));
        };
        let lock = VertexLock::custom_from_edge(a, b)?;
        self.pending_custom_axis_lock = None;
        self.hovered_custom_axis_edge = None;
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(&fp_id) {
            m.set_vertex_lock(vertex_idx, lock);
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::success(format!(
            "Vertex {} locked to {}",
            vertex_idx + 1,
            lock.label()
        )))
    }

    /// Infer smart per-vertex lock for a single world point `pt` against all OTHER rooms on the active floor
    /// (Edge Case 13: 100% deterministic and independent of layer/room ordering!):
    /// - Lies on another room's vertex -> `VertexLock::Fixed` ("Free lock").
    /// - Lies on any pair of non-parallel edges (`|u_a × u_b| > 0.02`) -> `VertexLock::Fixed`.
    /// - Lies on one or more mutually-parallel edges -> deterministic mean axis direction (X / Y / Custom).
    /// - Otherwise -> `VertexLock::Unlocked`.
    ///
    /// Intersects touching neighbor contacts across EVERY floor where `fp_id` appears
    /// (Edge Case 18 — Option B: Cross-Floor Intersection!). Order-independent & deterministic.
    fn infer_single_vertex_lock(&self, fp_id: &str, pt: Vec2) -> VertexLock {
        const TOL: f64 = 1e-3;
        let mut edge_dirs: Vec<Vec2> = Vec::new();
        let mut seen_other_fps: HashSet<String> = HashSet::new();

        for floor in &self.project.floors {
            if !floor.rooms.iter().any(|r| r.fp_id == fp_id) {
                continue;
            }
            for pr in &floor.rooms {
                if pr.fp_id == fp_id || !seen_other_fps.insert(pr.fp_id.clone()) {
                    continue;
                }
                let Some(other) = self.project.footprint(&pr.fp_id) else {
                    continue;
                };
                let Some(poly) = other.geometry.outline_polygon() else {
                    continue;
                };
                // Priority 1: vertex-on-vertex on ANY shared floor -> Free lock (`Fixed`)
                for &v in &poly {
                    if pt.dist(v) <= TOL {
                        return VertexLock::Fixed;
                    }
                }
                // Priority 2: collect ALL touching interior edge directions across ALL floors
                let n = poly.len();
                for i in 0..n {
                    let a = poly[i];
                    let b = poly[(i + 1) % n];
                    let elen = a.dist(b);
                    if elen <= 1e-6 {
                        continue;
                    }
                    let (proj, _t, d) = project_point_to_segment(pt, a, b);
                    if d <= TOL && proj.dist(a) > 1e-6 && proj.dist(b) > 1e-6 {
                        let mut ux = (b.x - a.x) / elen;
                        let mut uy = (b.y - a.y) / elen;
                        if uy < -1e-9 || (uy.abs() <= 1e-9 && ux < 0.0) {
                            ux = -ux;
                            uy = -uy;
                        }
                        edge_dirs.push(Vec2::new(ux, uy));
                    }
                }
            }
        }
        if edge_dirs.is_empty() {
            return VertexLock::Unlocked;
        }
        // Check EVERY pair of touching edges across ALL floors so drawing/floor order NEVER affects Fixed vs Axis!
        for i in 0..edge_dirs.len() {
            for j in (i + 1)..edge_dirs.len() {
                let u = edge_dirs[i];
                let v = edge_dirs[j];
                if (u.x * v.y - u.y * v.x).abs() > 0.02 {
                    return VertexLock::Fixed;
                }
            }
        }
        // All touching edges across all floors are mutually parallel: deterministic 2θ circular mean
        let mut c2 = 0.0;
        let mut s2 = 0.0;
        for u in &edge_dirs {
            c2 += u.x * u.x - u.y * u.y;
            s2 += 2.0 * u.x * u.y;
        }
        let theta = 0.5 * s2.atan2(c2);
        let rep = Vec2::new(theta.cos(), theta.sin());
        VertexLock::from_edge_auto(Vec2::ZERO, rep).unwrap_or(VertexLock::Unlocked)
    }

    /// Auto-generate smart per-vertex locks for a Free-Draw (`Poly`) or Triangle (`Tri`) room
    /// by intersecting neighbor contacts across all floors where it appears (Option B).
    /// Manually set vertex locks (`vertex_locks_manual[i] == true`) are NEVER overwritten.
    pub fn auto_infer_vertex_locks(&mut self, fp_id: &str) {
        let pts: Vec<Vec2> = match self.project.footprint(fp_id).map(|f| &f.geometry) {
            Some(ShapeGeometry::Poly { pts }) => pts.clone(),
            Some(ShapeGeometry::Tri { v }) => v.to_vec(),
            _ => return,
        };
        let inferred: Vec<VertexLock> = pts
            .iter()
            .map(|&pt| self.infer_single_vertex_lock(fp_id, pt))
            .collect();
        if let Some(fp) = self.project.footprint_mut(fp_id) {
            fp.ensure_vertex_locks_len();
            for (i, lock) in inferred.into_iter().enumerate() {
                fp.set_vertex_lock_auto(i, lock);
            }
        }
    }

    /// Refresh automatically inferred vertex locks for EVERY Free-Draw (`Poly`) and Triangle (`Tri`)
    /// room on the active floor (and via cross-floor Option B inference for shared footprints).
    /// Manual vertex locks (`vertex_locks_manual[i] == true`) are 100% preserved.
    pub fn refresh_active_floor_auto_vertex_locks(&mut self) {
        let Some(floor) = self.active_floor() else {
            return;
        };
        let mut seen = HashSet::new();
        let fp_ids: Vec<String> = floor
            .rooms
            .iter()
            .filter_map(|pr| {
                if !seen.insert(pr.fp_id.clone()) {
                    return None;
                }
                let is_vert_shape = self.project.footprint(&pr.fp_id).is_some_and(|fp| {
                    matches!(fp.geometry, ShapeGeometry::Poly { .. } | ShapeGeometry::Tri { .. })
                });
                is_vert_shape.then(|| pr.fp_id.clone())
            })
            .collect();
        for fp_id in fp_ids {
            self.auto_infer_vertex_locks(&fp_id);
        }
    }

    /// Refresh automatically inferred vertex locks across ALL floors (used after multi-floor
    /// mutations such as deleting a floor, deleting a room everywhere, or adding/removing a presence).
    pub fn refresh_all_floors_auto_vertex_locks(&mut self) {
        let fp_ids: Vec<String> = self
            .project
            .footprints
            .iter()
            .filter(|fp| matches!(fp.geometry, ShapeGeometry::Poly { .. } | ShapeGeometry::Tri { .. }))
            .map(|fp| fp.id.clone())
            .collect();
        for fp_id in fp_ids {
            self.auto_infer_vertex_locks(&fp_id);
        }
    }

    /// Intersect per-vertex locks with every stationary glued edge on `fp_id` (excluding edges in
    /// `exclude_edges`) so area-locked vertex drags and numeric solves keep even short glued seams
    /// strictly collinear without moving their endpoints off the glued wall line (Edge Case 7)!
    fn effective_vertex_locks_with_stationary_glues(
        &self,
        fp_id: &str,
        geom: &ShapeGeometry,
        base_locks: &[VertexLock],
        exclude_edges: &[usize],
    ) -> Vec<VertexLock> {
        let mut effective = base_locks.to_vec();
        let Some(poly) = geom.outline_polygon() else {
            return effective;
        };
        let n = poly.len();
        if effective.len() < n {
            effective.resize(n, VertexLock::Unlocked);
        }
        for e_idx in 0..n {
            if exclude_edges.contains(&e_idx) {
                continue;
            }
            let is_glued = self.project.glues.iter().any(|g| {
                (g.a.fp_id == fp_id && g.a.edge_index == e_idx)
                    || (g.b.fp_id == fp_id && g.b.edge_index == e_idx)
            });
            if !is_glued {
                continue;
            }
            let a = poly[e_idx];
            let b = poly[(e_idx + 1) % n];
            let Some(edge_lock) = VertexLock::from_edge_auto(a, b) else {
                continue;
            };
            let Some(eu) = edge_lock.axis_unit() else {
                continue;
            };
            for vi in [e_idx, (e_idx + 1) % n] {
                effective[vi] = match effective[vi] {
                    VertexLock::Unlocked => edge_lock,
                    VertexLock::Fixed => VertexLock::Fixed,
                    other => {
                        if other
                            .axis_unit()
                            .is_some_and(|ou| (ou.x * eu.y - ou.y * eu.x).abs() <= 1e-3)
                        {
                            other
                        } else {
                            VertexLock::Fixed
                        }
                    }
                };
            }
        }
        effective
    }

    /// Remap all text leader attachments referencing `fp_id` across ALL floors when a vertex is
    /// inserted at `after_idx + 1` along edge `seg_a -> seg_b` (Edge Case 4).
    fn remap_leaders_on_poly_insert(
        &mut self,
        fp_id: &str,
        after_idx: usize,
        seg_a: Vec2,
        seg_b: Vec2,
        inserted_pt: Vec2,
    ) {
        let total = seg_a.dist(seg_b).max(1e-9);
        let split_s = (seg_a.dist(inserted_pt) / total).clamp(1e-6, 1.0 - 1e-6);
        for floor in &mut self.project.floors {
            for an in &mut floor.annotations {
                if let AnnotationKind::Text {
                    leader_attach: Some(att),
                    ..
                } = &mut an.kind
                    && att.fp_id == fp_id
                {
                    match att.mode {
                        LeaderAnchorMode::Vertex { index } if index > after_idx => {
                            att.mode = LeaderAnchorMode::Vertex { index: index + 1 };
                        }
                        LeaderAnchorMode::Edge { index, t } => {
                            if index > after_idx {
                                att.mode = LeaderAnchorMode::Edge {
                                    index: index + 1,
                                    t,
                                };
                            } else if index == after_idx {
                                if (t - split_s).abs() <= 1e-4 {
                                    att.mode = LeaderAnchorMode::Vertex {
                                        index: after_idx + 1,
                                    };
                                } else if t < split_s {
                                    att.mode = LeaderAnchorMode::Edge {
                                        index: after_idx,
                                        t: (t / split_s).clamp(0.0, 1.0),
                                    };
                                } else {
                                    att.mode = LeaderAnchorMode::Edge {
                                        index: after_idx + 1,
                                        t: ((t - split_s) / (1.0 - split_s)).clamp(0.0, 1.0),
                                    };
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Remap all text leader attachments referencing `fp_id` across ALL floors when vertex
    /// `vertex_idx` is removed from `orig_pts` (Edge Case 4): surviving corners/edges keep their
    /// exact identity; targets that disappear detach cleanly at their last visible world position.
    fn remap_leaders_on_poly_remove(
        &mut self,
        fp_id: &str,
        vertex_idx: usize,
        orig_pts: &[Vec2],
    ) {
        let orig_n = orig_pts.len();
        if orig_n < 3 || vertex_idx >= orig_n {
            return;
        }
        let prev_edge = (vertex_idx + orig_n - 1) % orig_n;
        for floor in &mut self.project.floors {
            for an in &mut floor.annotations {
                if let AnnotationKind::Text {
                    leader_tip,
                    leader_attach,
                    ..
                } = &mut an.kind
                {
                    let Some(att) = leader_attach.as_mut() else {
                        continue;
                    };
                    if att.fp_id != fp_id {
                        continue;
                    }
                    match att.mode {
                        LeaderAnchorMode::Vertex { index } => {
                            if index == vertex_idx {
                                *leader_tip = Some(orig_pts[vertex_idx]);
                                *leader_attach = None;
                            } else if index > vertex_idx {
                                att.mode = LeaderAnchorMode::Vertex { index: index - 1 };
                            }
                        }
                        LeaderAnchorMode::Edge { index, t } => {
                            if index == vertex_idx || index == prev_edge {
                                if index < orig_n {
                                    let a = orig_pts[index];
                                    let b = orig_pts[(index + 1) % orig_n];
                                    let tt = t.clamp(0.0, 1.0);
                                    *leader_tip = Some(Vec2::new(
                                        a.x + (b.x - a.x) * tt,
                                        a.y + (b.y - a.y) * tt,
                                    ));
                                }
                                *leader_attach = None;
                            } else if index > vertex_idx {
                                att.mode = LeaderAnchorMode::Edge {
                                    index: index - 1,
                                    t,
                                };
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Bitmask of glued straight walls on `fp_id` (excluding any wall indices in `exclude_edges`),
    /// used by locked `Rect` and `L` compensators so multi-glued rooms compensate along free walls!
    fn frozen_edges_mask(&self, fp_id: &str, exclude_edges: &[usize]) -> u8 {
        let mut mask = 0u8;
        for g in &self.project.glues {
            for wref in [&g.a, &g.b] {
                if wref.fp_id == fp_id
                    && wref.edge_index < 8
                    && !exclude_edges.contains(&wref.edge_index)
                {
                    mask |= 1u8 << wref.edge_index;
                }
            }
        }
        mask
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
        let inferred_lock = self.infer_single_vertex_lock(fp_id, proj);
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.ensure_vertex_locks_len();
            m.geometry = ShapeGeometry::Poly { pts: next_pts };
            m.vertex_locks.insert(after_idx + 1, inferred_lock);
            m.vertex_locks_manual.insert(after_idx + 1, false);
        }
        // Keep wall glues consistent with the newly split polygon edge indices.
        self.project.glues.retain_mut(|g| {
            for wref in [&mut g.a, &mut g.b] {
                if wref.fp_id == fp_id {
                    if wref.edge_index == after_idx {
                        return false;
                    }
                    if wref.edge_index > after_idx {
                        wref.edge_index += 1;
                    }
                }
            }
            true
        });
        self.project.prune_invalid_glues();
        self.remap_leaders_on_poly_insert(fp_id, after_idx, a, b, proj);
        self.refresh_all_floors_auto_vertex_locks();
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::info("Vertex added (Ctrl+Z to undo)"))
    }

    /// Remove a vertex from a Free-Draw polygon (requires >= 4 vertices and non-self-intersecting result).
    /// When the room has an active Area Lock (Edge Case 1, Option A), automatically solves the
    /// remaining vertices via `solve_polygon_area_lock` to preserve the exact locked area while
    /// honoring per-vertex locks and keeping all remaining glued walls intact (rejecting removal
    /// if the remaining locks/geometry cannot maintain the exact locked area).
    pub fn remove_poly_vertex(&mut self, fp_id: &str, vertex_idx: usize) -> Result<Toast, String> {
        let Some(fp) = self.project.footprint(fp_id).cloned() else {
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
        let orig_n = pts.len();
        let prev_edge = (vertex_idx + orig_n - 1) % orig_n;
        let mut next_pts = pts.clone();
        next_pts.remove(vertex_idx);
        let orig_signed = signed_polygon_area(pts);
        let next_signed = signed_polygon_area(&next_pts);
        if !polygon_is_simple(&next_pts)
            || polygon_area(&next_pts) < MIN_POLY_AREA
            || orig_signed * next_signed <= 0.0
        {
            return Err("Removing this vertex would cause lines to overlap".into());
        }

        let mut next_locks = fp.vertex_locks.clone();
        next_locks.resize(orig_n, VertexLock::Unlocked);
        next_locks.remove(vertex_idx);
        let mut next_manual = fp.vertex_locks_manual.clone();
        next_manual.resize(orig_n, false);
        next_manual.remove(vertex_idx);

        // Compute surviving glues (dropping the two incident edges of the removed vertex and shifting higher indices).
        let mut surviving_fp_glues: Vec<(usize, WallRef)> = Vec::new();
        for g in &self.project.glues {
            let (my_e, partner) = if g.a.fp_id == fp_id {
                (g.a.edge_index, &g.b)
            } else if g.b.fp_id == fp_id {
                (g.b.edge_index, &g.a)
            } else {
                continue;
            };
            if my_e == vertex_idx || my_e == prev_edge {
                continue;
            }
            let shifted_e = if my_e > vertex_idx { my_e - 1 } else { my_e };
            surviving_fp_glues.push((shifted_e, partner.clone()));
        }

        let mut adjusted_for_lock = false;
        let final_pts = if fp.area_lock {
            let target_area = fp.area_target.unwrap_or_else(|| polygon_area(pts));
            let new_n = next_pts.len();
            // Intersect surviving vertex locks with any surviving glued edges so solving never detaches remaining glues.
            let mut effective_locks = next_locks.clone();
            for &(shifted_e, _) in &surviving_fp_glues {
                if shifted_e >= new_n {
                    continue;
                }
                let a = next_pts[shifted_e];
                let b = next_pts[(shifted_e + 1) % new_n];
                let Some(edge_lock) = VertexLock::from_edge_auto(a, b) else {
                    continue;
                };
                let Some(eu) = edge_lock.axis_unit() else {
                    continue;
                };
                for vi in [shifted_e, (shifted_e + 1) % new_n] {
                    effective_locks[vi] = match effective_locks[vi] {
                        VertexLock::Unlocked => edge_lock,
                        VertexLock::Fixed => VertexLock::Fixed,
                        other => {
                            if other
                                .axis_unit()
                                .is_some_and(|ou| (ou.x * eu.y - ou.y * eu.x).abs() <= 1e-3)
                            {
                                other
                            } else {
                                VertexLock::Fixed
                            }
                        }
                    };
                }
            }
            let fixed_mask = vec![false; new_n];
            let sol = solve_polygon_area_lock(
                &next_pts,
                &next_pts,
                &fixed_mask,
                &effective_locks,
                target_area,
                MIN_POLY_AREA,
            );
            if !sol.exact || sol.pts.len() != new_n {
                return Err(sol.failure_reason.unwrap_or_else(|| {
                    "Cannot remove vertex while preserving locked area with current vertex locks"
                        .into()
                }));
            }
            // Verify every surviving glued wall remains strictly collinear after auto-solve.
            for &(shifted_e, ref partner) in &surviving_fp_glues {
                if let Some(p_fp) = self.project.footprint(&partner.fp_id)
                    && let Some((b1, b2)) = p_fp.geometry.wall_edge(partner.edge_index)
                {
                    let a1 = sol.pts[shifted_e];
                    let a2 = sol.pts[(shifted_e + 1) % new_n];
                    let broken = walls_collinearity_error(a1, a2, b1, b2)
                        .is_none_or(|(cross, dist)| cross > 0.02 || dist > 0.015);
                    if broken {
                        return Err(format!(
                            "Cannot remove vertex while preserving locked area and glued wall on '{}'",
                            fp.label
                        ));
                    }
                }
            }
            adjusted_for_lock = sol
                .pts
                .iter()
                .zip(next_pts.iter())
                .any(|(a, b)| a.dist(*b) > 1e-5);
            sol.pts
        } else {
            next_pts
        };

        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.geometry = ShapeGeometry::Poly { pts: final_pts };
            m.vertex_locks = next_locks;
            m.vertex_locks_manual = next_manual;
        }
        // Drop any glues attached to the two removed incident edges and shift higher indices down.
        self.project.glues.retain_mut(|g| {
            for wref in [&mut g.a, &mut g.b] {
                if wref.fp_id == fp_id {
                    if wref.edge_index == vertex_idx || wref.edge_index == prev_edge {
                        return false;
                    }
                    if wref.edge_index > vertex_idx {
                        wref.edge_index -= 1;
                    }
                }
            }
            true
        });
        let orig_pts_for_remap = pts.clone();
        self.project.prune_invalid_glues();
        self.remap_leaders_on_poly_remove(fp_id, vertex_idx, &orig_pts_for_remap);
        self.refresh_all_floors_auto_vertex_locks();
        self.live_drift = None;
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::info(if adjusted_for_lock {
            "Vertex removed — adjusted remaining vertices to preserve locked area (Ctrl+Z to restore)"
        } else {
            "Vertex removed (Ctrl+Z to restore)"
        }))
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
        let vis = self.visible_world_rect();

        // 1. Vertices (highest priority, visible on screen only)
        let mut best_v: Option<(f64, Vec2, String, usize)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            if let Some(r) = vis
                && !fp.geometry.bbox().intersects(r)
            {
                continue;
            }
            if let Some(poly) = fp.geometry.outline_polygon() {
                for (idx, &v) in poly.iter().enumerate() {
                    if vis.is_some_and(|r| !point_in_rect(v, r)) {
                        continue;
                    }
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
                    highlight_edge: None,
                }],
            );
        }

        // 2. Edge midpoints (visible on screen only)
        let mut best_m: Option<(f64, Vec2, String, usize)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            if let Some(r) = vis
                && !fp.geometry.bbox().intersects(r)
            {
                continue;
            }
            if let Some(poly) = fp.geometry.outline_polygon() {
                let n = poly.len();
                for idx in 0..n {
                    let a = poly[idx];
                    let b = poly[(idx + 1) % n];
                    let mid = Vec2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
                    if vis.is_some_and(|r| !point_in_rect(mid, r)) {
                        continue;
                    }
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
                    highlight_edge: None,
                }],
            );
        }

        // 3. Room centers (visible on screen only)
        let mut best_c: Option<(f64, Vec2, String)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            let c = fp.geometry.center();
            if vis.is_some_and(|r| !point_in_rect(c, r)) {
                continue;
            }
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
                    highlight_edge: None,
                }],
            );
        }

        // 4. Nearest point along any visible room edge or circle perimeter
        let mut best_e: Option<(f64, Vec2, LeaderAttachment)> = None;
        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            if let Some(r) = vis
                && !fp.geometry.bbox().intersects(r)
            {
                continue;
            }
            match &fp.geometry {
                ShapeGeometry::Circle { cx, cy, r } => {
                    let center = Vec2::new(*cx, *cy);
                    let dist_c = world.dist(center);
                    let d = (dist_c - *r).abs();
                    if d <= edge_tol && best_e.as_ref().is_none_or(|best| d < best.0) {
                        let ang = (world.y - cy).atan2(world.x - cx);
                        let pt = Vec2::new(cx + r * ang.cos(), cy + r * ang.sin());
                        if vis.is_some_and(|vr| !point_in_rect(pt, vr)) {
                            continue;
                        }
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
                            let a = poly[idx];
                            let b = poly[(idx + 1) % n];
                            if vis.is_some_and(|vr| !segment_intersects_rect(a, b, vr)) {
                                continue;
                            }
                            let (closest, t, d) = project_point_to_segment(world, a, b);
                            if d <= edge_tol
                                && vis.is_none_or(|vr| point_in_rect(closest, vr))
                                && best_e.as_ref().is_none_or(|best| d < best.0)
                            {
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
                    highlight_edge: None,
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
            let _ = self.finish_annot_line();
            self.cancel_gesture();
            self.cancel_paste();
            self.cancel_media_placement();
            self.cancel_media_scale();
            self.cancel_rotate_tool();
            self.free_draw_draft = None;
            self.free_draw_snap_override = None;
            self.exit_poly_vertex_edit();
            self.pending_text_placement = None;
            self.pending_glue_wall = None;
            self.hovered_glue_seam = None;
            self.glue_drag_warning = None;
            self.tool = tool;
            // Entering Rotate keeps any currently selected room(s) ready to rotate!
            if tool != Tool::Rotate {
                self.selection.clear();
            }
            self.selected_annotations.clear();
            self.live_drift = None;
            self.preview_fill_hex = None;
        }
    }

    pub fn select_presence(&mut self, pr_id: &str, additive_toggle: bool) {
        self.live_drift = None;
        self.preview_fill_hex = None;
        if additive_toggle {
            // Ctrl+Click supports mixed room + annotation multi-select (do NOT clear selected_annotations!).
            self.exit_poly_vertex_edit();
            if let Some(pos) = self.selection.iter().position(|id| id == pr_id) {
                self.selection.remove(pos);
            } else {
                self.selection.push(pr_id.to_string());
            }
        } else {
            self.selected_annotations.clear();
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
        self.exit_poly_vertex_edit();
        self.live_drift = None;
        self.preview_fill_hex = None;
        if additive_toggle {
            // Ctrl+Click supports mixed room + annotation multi-select (do NOT clear room selection!).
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
            self.selection.clear();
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
        self.hit_test_annotation_band(world, show_annotations, text_scale, false)
            .or_else(|| self.hit_test_annotation_band(world, show_annotations, text_scale, true))
    }

    /// Hit-test annotations in either the foreground band (`background_media = false`, drawn above rooms)
    /// or the background media band (`background_media = true`, drawn behind rooms).
    fn hit_test_annotation_band(
        &self,
        world: Vec2,
        show_annotations: bool,
        text_scale: f64,
        background_media: bool,
    ) -> Option<String> {
        if !show_annotations {
            return None;
        }
        let floor = self.active_floor()?;
        let zoom = self.viewport().zoom.max(1e-6);
        let tol = (SHAPE_EDGE_HIT_PX + 2.0) / zoom;
        for an in floor.annotations.iter().rev() {
            if an.is_background_media() != background_media {
                continue;
            }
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
        self.hit_test_handle_scaled(screen_x, screen_y, &AppSettings::default())
    }

    pub fn hit_test_handle_scaled(
        &self,
        screen_x: f64,
        screen_y: f64,
        settings: &AppSettings,
    ) -> Option<Handle> {
        let vp = self.viewport();
        let handles = self.active_handles_scaled(settings);
        let mut best: Option<(f64, Handle)> = None;
        for h in handles {
            let (hx, hy) = vp.w2s(h.pos);
            let dx = f64::from(hx) - screen_x;
            let dy = f64::from(hy) - screen_y;
            let dist = (dx * dx + dy * dy).sqrt();
            let radius = match h.id {
                HandleId::Rotate => HANDLE_HIT_RADIUS_PX + 2.0,
                HandleId::RoomLabel => HANDLE_HIT_RADIUS_PX + 2.5,
                _ => HANDLE_HIT_RADIUS_PX,
            };
            if dist <= radius {
                // On very short edges where a vertex handle and midpoint handle overlap,
                // keep vertices cleanly selectable over midpoints unless the midpoint is far closer.
                let eff_dist = if matches!(h.id, HandleId::PolyMid(_)) {
                    dist + 3.0
                } else {
                    dist
                };
                if best.is_none_or(|(bd, _)| eff_dist < bd) {
                    best = Some((eff_dist, h));
                }
            }
        }
        best.map(|(_, h)| h)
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
    // Wall Glue Tool & Coupled Reference-Plane Solver (locked shared walls)
    // -------------------------------------------------------------------------

    /// BFS component of all `WallRef`s bound to `start` on the same shared wall plane.
    pub fn glued_wall_plane_component(&self, start: &WallRef) -> Vec<WallRef> {
        let mut visited: HashSet<WallRef> = HashSet::new();
        let mut order: Vec<WallRef> = Vec::new();
        let mut queue: VecDeque<WallRef> = VecDeque::new();
        visited.insert(start.clone());
        queue.push_back(start.clone());
        while let Some(cur) = queue.pop_front() {
            order.push(cur.clone());
            for g in &self.project.glues {
                if let Some(other) = g.other(&cur)
                    && visited.insert(other.clone())
                {
                    queue.push_back(other.clone());
                }
            }
        }
        order
    }

    /// BFS connected cluster of all footprint IDs transitively glued to any room in `seed_fps`.
    pub fn glued_room_cluster(&self, seed_fps: &[String]) -> Vec<String> {
        let mut visited: HashSet<String> = HashSet::new();
        let mut out: Vec<String> = Vec::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        for id in seed_fps {
            if visited.insert(id.clone()) {
                queue.push_back(id.clone());
            }
        }
        while let Some(cur) = queue.pop_front() {
            out.push(cur.clone());
            for g in &self.project.glues {
                if g.a.fp_id == cur && visited.insert(g.b.fp_id.clone()) {
                    queue.push_back(g.b.fp_id.clone());
                } else if g.b.fp_id == cur && visited.insert(g.a.fp_id.clone()) {
                    queue.push_back(g.a.fp_id.clone());
                }
            }
        }
        out
    }

    /// True if `fp_id` has ANY OTHER glued wall not parallel to `moved_edge` (meaning an area-locked
    /// room cannot freely compensate along its orthogonal axis without breaking another glue).
    pub fn room_has_ortho_glued_wall(
        &self,
        fp_id: &str,
        moved_edge: usize,
        geom: &ShapeGeometry,
    ) -> bool {
        self.project.glues.iter().any(|g| {
            let check = |w: &WallRef| {
                w.fp_id == fp_id
                    && w.edge_index != moved_edge
                    && !geom.edges_are_parallel(moved_edge, w.edge_index)
            };
            check(&g.a) || check(&g.b)
        })
    }

    /// All active wall-glue seams whose rooms both appear on the active floor:
    /// - Touching / overlapping walls -> `separated: false` (solid purple seam along overlap)
    /// - Separated / corner-touching collinear walls -> `separated: true` (dashed purple connector
    ///   between the two closest wall vertices + padlock badge so the active glue is never invisible!)
    pub fn active_floor_glue_seams(&self) -> Vec<ActiveGlueSeam> {
        let Some(floor) = self.active_floor() else {
            return Vec::new();
        };
        let on_floor: HashSet<&str> = floor.rooms.iter().map(|r| r.fp_id.as_str()).collect();
        let mut out = Vec::new();
        for g in &self.project.glues {
            if !on_floor.contains(g.a.fp_id.as_str()) || !on_floor.contains(g.b.fp_id.as_str()) {
                continue;
            }
            let (Some(fpa), Some(fpb)) = (
                self.project.footprint(&g.a.fp_id),
                self.project.footprint(&g.b.fp_id),
            ) else {
                continue;
            };
            let (Some((a1, a2)), Some((b1, b2))) = (
                fpa.geometry.wall_edge(g.a.edge_index),
                fpb.geometry.wall_edge(g.b.edge_index),
            ) else {
                continue;
            };
            if let Some((seg_a, seg_b)) = shared_collinear_overlap(a1, a2, b1, b2, 0.02)
                && seg_a.dist(seg_b) >= 1e-4
            {
                out.push(ActiveGlueSeam {
                    glue_id: g.id.clone(),
                    wall_a: g.a.clone(),
                    wall_b: g.b.clone(),
                    seg_a,
                    seg_b,
                    separated: false,
                });
            } else {
                // Walls no longer overlap physically (e.g. resized apart along their glued plane):
                // connect the closest vertex on wall A to the closest vertex on wall B!
                let pairs = [(a1, b1), (a1, b2), (a2, b1), (a2, b2)];
                let (va, vb) = pairs
                    .into_iter()
                    .min_by(|(p1, q1), (p2, q2)| {
                        p1.dist(*q1)
                            .partial_cmp(&p2.dist(*q2))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or((a1, b1));
                out.push(ActiveGlueSeam {
                    glue_id: g.id.clone(),
                    wall_a: g.a.clone(),
                    wall_b: g.b.clone(),
                    seg_a: va,
                    seg_b: vb,
                    separated: true,
                });
            }
        }
        out
    }

    /// List of active wall glues attached to `fp_id` for the Inspector panel:
    /// `(glue_id, my_edge_index, partner_fp_id, partner_label)`.
    pub fn glues_for_footprint(&self, fp_id: &str) -> Vec<(String, usize, String, String)> {
        self.project
            .glues
            .iter()
            .filter_map(|g| {
                let (my_e, partner_id) = if g.a.fp_id == fp_id {
                    (g.a.edge_index, &g.b.fp_id)
                } else if g.b.fp_id == fp_id {
                    (g.b.edge_index, &g.a.fp_id)
                } else {
                    return None;
                };
                let label = self
                    .project
                    .footprint(partner_id)
                    .map(|f| f.label.clone())
                    .unwrap_or_else(|| "Room".into());
                Some((g.id.clone(), my_e, partner_id.clone(), label))
            })
            .collect()
    }

    /// Glue two straight walls `a` and `b` together. Both rooms must be present on the active floor
    /// (Edge Case 5), and after allowed translation their endpoints must align within tight model
    /// collinearity tolerance (Edge Case 17 — never silently rotating clusters!).
    pub fn glue_walls(&mut self, a: WallRef, b: WallRef) -> Result<Toast, String> {
        if a.fp_id == b.fp_id {
            return Err("Pick walls on two different rooms to glue".into());
        }
        // Edge Case 5: require both selected walls to be present on the active floor.
        let both_on_active = self.active_floor().is_some_and(|fl| {
            fl.rooms.iter().any(|r| r.fp_id == a.fp_id)
                && fl.rooms.iter().any(|r| r.fp_id == b.fp_id)
        });
        if !both_on_active {
            return Err("Both rooms must appear on the current floor to glue walls".into());
        }
        if self.project.glues.iter().any(|g| g.connects(&a, &b)) {
            return Err("These two walls are already glued".into());
        }
        let (Some(fpa), Some(fpb)) = (
            self.project.footprint(&a.fp_id).cloned(),
            self.project.footprint(&b.fp_id).cloned(),
        ) else {
            return Err("Room not found".into());
        };
        if matches!(fpa.geometry, ShapeGeometry::Circle { .. })
            || matches!(fpb.geometry, ShapeGeometry::Circle { .. })
        {
            return Err("Circles cannot be glued (straight walls only)".into());
        }
        let (Some((a1, a2)), Some((b1, b2))) = (
            fpa.geometry.wall_edge(a.edge_index),
            fpb.geometry.wall_edge(b.edge_index),
        ) else {
            return Err("Invalid wall selection".into());
        };
        let alen = a1.dist(a2);
        let blen = b1.dist(b2);
        if alen <= 1e-6 || blen <= 1e-6 {
            return Err("Wall is too short to glue".into());
        }
        let ux = (a2.x - a1.x) / alen;
        let uy = (a2.y - a1.y) / alen;
        let vx = (b2.x - b1.x) / blen;
        let vy = (b2.y - b1.y) / blen;
        let cross = (ux * vy - uy * vx).abs();
        if cross > 0.015 {
            return Err("Walls must be parallel to glue together".into());
        }

        // Perpendicular gap from wall B's midpoint onto wall A's supporting line
        let nx = -uy;
        let ny = ux;
        let b_mid = Vec2::new((b1.x + b2.x) * 0.5, (b1.y + b2.y) * 0.5);
        let signed_gap = (a1.x - b_mid.x) * nx + (a1.y - b_mid.y) * ny;
        let shift_dx = nx * signed_gap;
        let shift_dy = ny * signed_gap;

        // Edge Case 17: Verify that after translating B onto A's line, BOTH endpoints of BOTH walls
        // lie within 1.5 cm of each other's supporting line (rejecting e.g. 20m walls differing by 1°
        // whose ends diverge by 17.45 cm!).
        let b1_s = Vec2::new(b1.x + shift_dx, b1.y + shift_dy);
        let b2_s = Vec2::new(b2.x + shift_dx, b2.y + shift_dy);
        let end_err_ok = walls_collinearity_error(a1, a2, b1_s, b2_s)
            .is_some_and(|(c, dist)| c <= 0.015 && dist <= 0.015);
        if !end_err_ok {
            return Err("Walls must be parallel to glue together (ends diverge too far)".into());
        }

        let before = self.project.clone();
        let fl = self.active_floor_id.clone();

        // If separated by a perpendicular gap, shift B's glued cluster flush onto A's plane
        // (unless A and B are already in the same glued cluster, in which case they must already be collinear!).
        if signed_gap.abs() > 1e-4 {
            let b_cluster = self.glued_room_cluster(std::slice::from_ref(&b.fp_id));
            if b_cluster.iter().any(|id| id == &a.fp_id) {
                if signed_gap.abs() > 0.015 {
                    return Err("Rooms are already linked elsewhere and not aligned".into());
                }
            } else {
                for cid in &b_cluster {
                    if let Some(fp) = self.project.footprint_mut(cid) {
                        fp.geometry = fp.geometry.translate(shift_dx, shift_dy);
                    }
                }
            }
        }

        self.project.glues.push(WallGlue::new(a, b));
        self.refresh_all_floors_auto_vertex_locks();
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::success(format!(
            "Glued {} ↔ {}",
            fpa.label, fpb.label
        )))
    }

    /// Remove a specific wall glue constraint by ID.
    pub fn unglue(&mut self, glue_id: &str) -> Option<Toast> {
        let idx = self.project.glues.iter().position(|g| g.id == glue_id)?;
        let g = self.project.glues[idx].clone();
        let la = self
            .project
            .footprint(&g.a.fp_id)
            .map(|f| f.label.clone())
            .unwrap_or_else(|| "Room".into());
        let lb = self
            .project
            .footprint(&g.b.fp_id)
            .map(|f| f.label.clone())
            .unwrap_or_else(|| "Room".into());
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        self.project.glues.remove(idx);
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info(format!("Unglued {la} ↔ {lb}")))
    }

    /// Remove all wall glues attached to `fp_id`.
    pub fn unglue_all_for_footprint(&mut self, fp_id: &str) -> Option<Toast> {
        let count = self
            .project
            .glues
            .iter()
            .filter(|g| g.a.fp_id == fp_id || g.b.fp_id == fp_id)
            .count();
        if count == 0 {
            return None;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        self.project
            .glues
            .retain(|g| g.a.fp_id != fp_id && g.b.fp_id != fp_id);
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info(format!(
            "Unglued {count} {}",
            if count == 1 { "wall" } else { "walls" }
        )))
    }

    /// Hit-test an existing glued wall seam on the active floor (used by both Select & Glue tools).
    pub fn hit_test_existing_glue_seam(&self, screen_x: f64, screen_y: f64) -> Option<GlueSeamHit> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        let tol = 11.0 / vp.zoom.max(1e-3);
        let mut best: Option<(f64, GlueSeamHit)> = None;
        for seam in self.active_floor_glue_seams() {
            let (_, d) = closest_point_on_segment(world, seam.seg_a, seam.seg_b);
            let mid = Vec2::new(
                (seam.seg_a.x + seam.seg_b.x) * 0.5,
                (seam.seg_a.y + seam.seg_b.y) * 0.5,
            );
            let d_badge = world.dist(mid);
            let eff = d.min(d_badge);
            if eff <= tol && best.as_ref().is_none_or(|(bd, _)| eff < *bd) {
                best = Some((
                    eff,
                    GlueSeamHit {
                        glue_id: Some(seam.glue_id),
                        wall_a: seam.wall_a,
                        wall_b: Some(seam.wall_b),
                        seg_a: seam.seg_a,
                        seg_b: seam.seg_b,
                    },
                ));
            }
        }
        best.map(|(_, h)| h)
    }

    /// Hit-test a glueable target when `Tool::Glue` is active:
    /// 1) Existing glued seam (one-click unglue), unless completing a `pending_glue_wall`
    /// 2) Touching shared collinear wall pair (one-click glue!)
    /// 3) Single straight room wall (two-click glue!)
    pub fn hit_test_glue_target(&self, screen_x: f64, screen_y: f64) -> Option<GlueSeamHit> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        let tol = 11.0 / vp.zoom.max(1e-3);
        let floor = self.active_floor()?;

        // When picking the SECOND wall in a two-click glue, look specifically for a parallel wall on another room.
        if let Some(ref pending) = self.pending_glue_wall {
            let mut best: Option<(f64, GlueSeamHit)> = None;
            for pr in &floor.rooms {
                if pr.fp_id == pending.fp_id {
                    continue;
                }
                let Some(fp) = self.project.footprint(&pr.fp_id) else {
                    continue;
                };
                let Some(poly) = fp.geometry.outline_polygon() else {
                    continue;
                };
                let n = poly.len();
                for ei in 0..n {
                    let a = poly[ei];
                    let b = poly[(ei + 1) % n];
                    let (_, d) = closest_point_on_segment(world, a, b);
                    if d <= tol && best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                        best = Some((
                            d,
                            GlueSeamHit {
                                glue_id: None,
                                wall_a: WallRef {
                                    fp_id: fp.id.clone(),
                                    edge_index: ei,
                                },
                                wall_b: None,
                                seg_a: a,
                                seg_b: b,
                            },
                        ));
                    }
                }
            }
            return best.map(|(_, h)| h);
        }

        // 1. Existing glued seam -> one-click unglue
        if let Some(hit) = self.hit_test_existing_glue_seam(screen_x, screen_y) {
            return Some(hit);
        }

        // 2. Touching collinear shared wall pair between two distinct non-circle rooms -> one-click glue!
        let non_circle_fps: Vec<&Footprint> = floor
            .rooms
            .iter()
            .filter_map(|r| self.project.footprint(&r.fp_id))
            .filter(|fp| !matches!(fp.geometry, ShapeGeometry::Circle { .. }))
            .collect();

        let mut best_pair: Option<(f64, GlueSeamHit)> = None;
        for i in 0..non_circle_fps.len() {
            let Some(poly_a) = non_circle_fps[i].geometry.outline_polygon() else {
                continue;
            };
            for j in (i + 1)..non_circle_fps.len() {
                let Some(poly_b) = non_circle_fps[j].geometry.outline_polygon() else {
                    continue;
                };
                for ea in 0..poly_a.len() {
                    let a1 = poly_a[ea];
                    let a2 = poly_a[(ea + 1) % poly_a.len()];
                    for eb in 0..poly_b.len() {
                        let b1 = poly_b[eb];
                        let b2 = poly_b[(eb + 1) % poly_b.len()];
                        if let Some((sa, sb)) = shared_collinear_overlap(a1, a2, b1, b2, 0.08) {
                            let (_, d) = closest_point_on_segment(world, sa, sb);
                            if d <= tol && best_pair.as_ref().is_none_or(|(bd, _)| d < *bd) {
                                best_pair = Some((
                                    d,
                                    GlueSeamHit {
                                        glue_id: None,
                                        wall_a: WallRef {
                                            fp_id: non_circle_fps[i].id.clone(),
                                            edge_index: ea,
                                        },
                                        wall_b: Some(WallRef {
                                            fp_id: non_circle_fps[j].id.clone(),
                                            edge_index: eb,
                                        }),
                                        seg_a: sa,
                                        seg_b: sb,
                                    },
                                ));
                            }
                        }
                    }
                }
            }
        }
        if let Some((_, hit)) = best_pair {
            return Some(hit);
        }

        // 3. Single straight wall -> starts two-click glue
        let mut best_single: Option<(f64, GlueSeamHit)> = None;
        for fp in &non_circle_fps {
            let Some(poly) = fp.geometry.outline_polygon() else {
                continue;
            };
            for ei in 0..poly.len() {
                let a = poly[ei];
                let b = poly[(ei + 1) % poly.len()];
                let (_, d) = closest_point_on_segment(world, a, b);
                if d <= tol && best_single.as_ref().is_none_or(|(bd, _)| d < *bd) {
                    best_single = Some((
                        d,
                        GlueSeamHit {
                            glue_id: None,
                            wall_a: WallRef {
                                fp_id: fp.id.clone(),
                                edge_index: ei,
                            },
                            wall_b: None,
                            seg_a: a,
                            seg_b: b,
                        },
                    ));
                }
            }
        }
        best_single.map(|(_, h)| h)
    }

    fn handle_glue_click(&mut self, screen_x: f64, screen_y: f64) -> Option<Toast> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);

        if let Some(hit) = self.hit_test_glue_target(screen_x, screen_y) {
            if let Some(first) = self.pending_glue_wall.take() {
                return match self.glue_walls(first, hit.wall_a) {
                    Ok(t) => Some(t),
                    Err(e) => Some(Toast::warning(e)),
                };
            }
            if let Some(gid) = hit.glue_id {
                return self.unglue(&gid);
            }
            if let Some(wb) = hit.wall_b {
                return match self.glue_walls(hit.wall_a, wb) {
                    Ok(t) => Some(t),
                    Err(e) => Some(Toast::warning(e)),
                };
            }
            // Start two-click glue on single wall
            let lbl = self
                .project
                .footprint(&hit.wall_a.fp_id)
                .map(|f| f.label.clone())
                .unwrap_or_else(|| "Room".into());
            self.pending_glue_wall = Some(hit.wall_a);
            return Some(Toast::info(format!(
                "Selected wall on {lbl} — click a parallel wall on another room to glue"
            )));
        }

        // Check if user clicked on a circle to give clear feedback
        if let Some(pr_id) = self.hit_test_presence(world)
            && let Some(floor) = self.active_floor()
            && let Some(pr) = floor.rooms.iter().find(|r| r.id == pr_id)
            && let Some(fp) = self.project.footprint(&pr.fp_id)
            && matches!(fp.geometry, ShapeGeometry::Circle { .. })
        {
            return Some(Toast::warning(
                "Circles cannot be glued (straight walls only)",
            ));
        }

        if self.pending_glue_wall.take().is_some() {
            return Some(Toast::info("Glue selection cancelled"));
        }
        None
    }

    /// Solve a coupled wall-plane move for every room in `component`, starting from `pre_snapshot`.
    /// Mutates `overrides` in place; returns `Err(warning_msg)` if any room's area lock or minimum
    /// bound blocks the move.
    fn solve_coupled_wall_plane(
        &self,
        pre_snapshot: &Project,
        component: &[WallRef],
        target_plane_pt: Vec2,
        skip_fp_id: Option<&str>,
        overrides: &mut HashMap<String, ShapeGeometry>,
    ) -> Result<(), String> {
        self.solve_coupled_wall_planes(
            pre_snapshot,
            &[(component, target_plane_pt)],
            skip_fp_id,
            overrides,
        )
    }

    /// Solve one or more simultaneous coupled wall-plane moves across all affected rooms starting
    /// from `pre_snapshot`, grouping all moved edges per footprint so multi-wall corner drags
    /// (e.g., `G4`/`G5`) and collinear multi-seam planes (`G1`/`G2`/`G3`) solve atomically in one
    /// area-lock pass rather than failing on an intermediate single-wall step.
    fn solve_coupled_wall_planes(
        &self,
        pre_snapshot: &Project,
        planes: &[(&[WallRef], Vec2)],
        skip_fp_id: Option<&str>,
        overrides: &mut HashMap<String, ShapeGeometry>,
    ) -> Result<(), String> {
        let mut grouped: Vec<(String, Vec<(usize, Vec2)>)> = Vec::new();
        for &(component, target_plane_pt) in planes {
            for wref in component {
                if skip_fp_id == Some(wref.fp_id.as_str()) {
                    continue;
                }
                if let Some((_, edges)) = grouped.iter_mut().find(|(id, _)| id == &wref.fp_id) {
                    if !edges.iter().any(|(e, _)| *e == wref.edge_index) {
                        edges.push((wref.edge_index, target_plane_pt));
                    }
                } else {
                    grouped.push((wref.fp_id.clone(), vec![(wref.edge_index, target_plane_pt)]));
                }
            }
        }

        for (fp_id, edge_targets) in grouped {
            let Some(fp_orig) = pre_snapshot.footprint(&fp_id) else {
                continue;
            };
            let mut base_geom = overrides
                .get(&fp_id)
                .cloned()
                .unwrap_or_else(|| fp_orig.geometry.clone());
            let target_area = fp_orig
                .area_target
                .unwrap_or_else(|| fp_orig.geometry.area());
            let moved_edges: Vec<usize> = edge_targets.iter().map(|&(e, _)| e).collect();

            if let ShapeGeometry::Poly { ref pts } = base_geom {
                let effective_locks = self.effective_vertex_locks_with_stationary_glues(
                    &fp_id,
                    &base_geom,
                    &fp_orig.vertex_locks,
                    &moved_edges,
                );
                let next_geom = move_poly_walls_to_planes(
                    pts,
                    &edge_targets,
                    fp_orig.area_lock,
                    target_area,
                    &effective_locks,
                    &fp_orig.label,
                )?;
                overrides.insert(fp_id, next_geom);
            } else {
                let frozen_edges = self.frozen_edges_mask(&fp_id, &moved_edges);
                let effective_locks = if matches!(base_geom, ShapeGeometry::Tri { .. }) {
                    self.effective_vertex_locks_with_stationary_glues(
                        &fp_id,
                        &base_geom,
                        &fp_orig.vertex_locks,
                        &moved_edges,
                    )
                } else {
                    fp_orig.vertex_locks.clone()
                };
                // When 2+ edges of a locked Rect/L/Tri move simultaneously, check if applying all
                // wall moves together already satisfies `target_area` before rejecting sequentially.
                if fp_orig.area_lock && edge_targets.len() >= 2 {
                    let mut unlocked_geom = base_geom.clone();
                    let mut all_ok = true;
                    for &(edge_index, target_plane_pt) in &edge_targets {
                        let frozen_ortho =
                            self.room_has_ortho_glued_wall(&fp_id, edge_index, &unlocked_geom);
                        match move_wall_to_plane(
                            &unlocked_geom,
                            edge_index,
                            target_plane_pt,
                            false,
                            target_area,
                            frozen_ortho,
                            frozen_edges,
                            &effective_locks,
                            &fp_orig.label,
                        ) {
                            Ok(g) => unlocked_geom = g,
                            Err(_) => {
                                all_ok = false;
                                break;
                            }
                        }
                    }
                    if all_ok
                        && (unlocked_geom.area() - target_area).abs() <= AREA_EPS * 5.0
                    {
                        overrides.insert(fp_id, unlocked_geom);
                        continue;
                    }
                }
                for (edge_index, target_plane_pt) in edge_targets {
                    let frozen_ortho =
                        self.room_has_ortho_glued_wall(&fp_id, edge_index, &base_geom);
                    base_geom = move_wall_to_plane(
                        &base_geom,
                        edge_index,
                        target_plane_pt,
                        fp_orig.area_lock,
                        target_area,
                        frozen_ortho,
                        frozen_edges,
                        &effective_locks,
                        &fp_orig.label,
                    )?;
                }
                overrides.insert(fp_id, base_geom);
            }
        }
        Ok(())
    }

    /// Hard integrity invariant: verify that every `WallGlue` touching any room in `proposed`
    /// remains parallel and collinear relative to `base_project` so no resize, locked-area
    /// compensation, or numeric edit can ever tear a glued wall apart while keeping the glue!
    fn verify_glues_intact(
        &self,
        base_project: &Project,
        proposed: &HashMap<String, ShapeGeometry>,
        primary_fp_id: &str,
        primary_locked: bool,
        primary_label: &str,
    ) -> Result<(), String> {
        for g in &self.project.glues {
            if !proposed.contains_key(&g.a.fp_id) && !proposed.contains_key(&g.b.fp_id) {
                continue;
            }
            let (Some(base_a), Some(base_b)) = (
                base_project.footprint(&g.a.fp_id),
                base_project.footprint(&g.b.fp_id),
            ) else {
                continue;
            };
            let (Some((a0_1, a0_2)), Some((b0_1, b0_2))) = (
                base_a.geometry.wall_edge(g.a.edge_index),
                base_b.geometry.wall_edge(g.b.edge_index),
            ) else {
                continue;
            };
            let geom_a = proposed.get(&g.a.fp_id).unwrap_or(&base_a.geometry);
            let geom_b = proposed.get(&g.b.fp_id).unwrap_or(&base_b.geometry);
            let (Some((a1_1, a1_2)), Some((b1_1, b1_2))) = (
                geom_a.wall_edge(g.a.edge_index),
                geom_b.wall_edge(g.b.edge_index),
            ) else {
                return Err(format!("Cannot break glued wall on '{primary_label}'"));
            };
            let Some((cross0, dist0)) = walls_collinearity_error(a0_1, a0_2, b0_1, b0_2) else {
                continue;
            };
            let Some((cross1, dist1)) = walls_collinearity_error(a1_1, a1_2, b1_1, b1_2) else {
                return Err(format!("Cannot break glued wall on '{primary_label}'"));
            };

            let max_cross = cross0.max(0.02) + 1e-4;
            let max_dist = dist0.max(1e-4) + 1e-4;
            if cross1 > max_cross || dist1 > max_dist {
                if primary_locked && (g.a.fp_id == primary_fp_id || g.b.fp_id == primary_fp_id) {
                    return Err(format!(
                        "Locked area on '{primary_label}' conflicts with glued wall"
                    ));
                }
                if proposed.contains_key(&g.a.fp_id) && base_a.area_lock {
                    return Err(format!(
                        "Locked area on '{}' conflicts with glued wall",
                        base_a.label
                    ));
                }
                if proposed.contains_key(&g.b.fp_id) && base_b.area_lock {
                    return Err(format!(
                        "Locked area on '{}' conflicts with glued wall",
                        base_b.label
                    ));
                }
                return Err(format!("Cannot break glued wall on '{primary_label}'"));
            }
        }
        Ok(())
    }

    /// Evaluate a single handle resize step on `base_snapshot` (including snapping, coupled glued
    /// wall propagation, and glue-integrity verification) without mutating `self.project`.
    #[allow(clippy::too_many_arguments)]
    fn evaluate_handle_resize_step(
        &self,
        base_snapshot: &Project,
        fp_id: &str,
        handle: HandleId,
        g_base: &ShapeGeometry,
        world: Vec2,
        p0: Vec2,
        locked: bool,
        target_area: f64,
        primary_label: &str,
        snap_on: bool,
        settings: &AppSettings,
    ) -> Result<ResizeEvalResult, String> {
        let moved_edges = g_base.handle_edges(handle);
        let mut coupled_components: Vec<(usize, Vec<WallRef>)> = Vec::new();
        let mut exclude: Vec<String> = vec![fp_id.to_string()];
        for &e_idx in &moved_edges {
            let start_w = WallRef {
                fp_id: fp_id.to_string(),
                edge_index: e_idx,
            };
            let comp = self.glued_wall_plane_component(&start_w);
            if comp.len() > 1 {
                for w in &comp {
                    if !exclude.iter().any(|id| id == &w.fp_id) {
                        exclude.push(w.fp_id.clone());
                    }
                }
                coupled_components.push((e_idx, comp));
            }
        }

        let vertex_locks = base_snapshot
            .footprint(fp_id)
            .map(|fp| fp.vertex_locks.clone())
            .unwrap_or_default();
        let frozen_edges = self.frozen_edges_mask(fp_id, &moved_edges);

        let mut snaps = Vec::new();
        let res = if snap_on {
            let mut snap_ctx = self.build_snap_ctx(&exclude, true, settings);
            let r = ShapeGeometry::drag_handle_with_constraints(
                g_base,
                handle,
                world,
                p0,
                locked,
                target_area,
                &mut snap_ctx,
                &vertex_locks,
                frozen_edges,
                self.shift_held,
            );
            snaps = snap_ctx.take_hits();
            r
        } else {
            let mut no_snap = NoSnap;
            ShapeGeometry::drag_handle_with_constraints(
                g_base,
                handle,
                world,
                p0,
                locked,
                target_area,
                &mut no_snap,
                &vertex_locks,
                frozen_edges,
                self.shift_held,
            )
        };

        if res.rejected {
            return Err(res
                .reject_reason
                .unwrap_or_else(|| "Handle move rejected".into()));
        }
        if !coupled_components.is_empty() && locked && res.drift.is_some() {
            return Err(format!(
                "Locked area on '{primary_label}' prevents moving glued wall"
            ));
        }

        let mut solved: HashMap<String, ShapeGeometry> = HashMap::new();
        solved.insert(fp_id.to_string(), res.geometry.clone());
        for (e_idx, comp) in &coupled_components {
            let Some((a1, b1)) = res.geometry.wall_edge(*e_idx) else {
                continue;
            };
            let plane_pt = Vec2::new((a1.x + b1.x) * 0.5, (a1.y + b1.y) * 0.5);
            self.solve_coupled_wall_plane(
                base_snapshot,
                comp,
                plane_pt,
                Some(fp_id),
                &mut solved,
            )?;
        }
        self.verify_glues_intact(base_snapshot, &solved, fp_id, locked, primary_label)?;
        let drift = if coupled_components.is_empty() {
            res.drift
        } else {
            None
        };
        Ok(ResizeEvalResult {
            solved,
            snaps,
            drift,
        })
    }

    // -------------------------------------------------------------------------
    // Free-Draw boundary sketch helpers (polyline -> auto-close + single-vertex overrides)
    // -------------------------------------------------------------------------

    /// Activate or clear a one-shot snap override (`Shift + Right-Click`) during Free-Draw,
    /// 2-click room creation, or dragging/click-moving ANY shape's side or vertex!
    pub fn set_free_draw_snap_override(
        &mut self,
        override_mode: Option<FreeDrawSnapOverride>,
    ) -> Option<Toast> {
        let label = match &override_mode {
            None => {
                self.free_draw_snap_override = None;
                return None;
            }
            Some(FreeDrawSnapOverride::None) => "Snap override: Off (this step)".to_string(),
            Some(FreeDrawSnapOverride::Only(kind)) => {
                format!("Snap override: {} (this step)", kind.label())
            }
            Some(FreeDrawSnapOverride::MidBetweenTwoPoints { .. }) => {
                "Mid Between 2 Points: click 1st point".to_string()
            }
        };
        self.free_draw_snap_override = override_mode;
        Some(Toast::info(label))
    }

    fn snap_m2p_pick_point(&mut self, world: Vec2, settings: &AppSettings) -> Vec2 {
        let snap_on = settings.snap && !self.alt_held;
        if !snap_on {
            self.active_snaps.clear();
            return world;
        }
        use crate::geometry::SnapProvider;
        let mut snap_ctx = self.build_snap_ctx(&[], true, settings);
        let pt = snap_ctx.snap_point(world);
        self.active_snaps = snap_ctx.take_hits();
        pt
    }

    /// Resolve effective `(snap_enabled, settings, forced_single_kind)` for any active one-shot
    /// snap override during Resize, GlueWallDrag, or 2-click room Draw.
    fn effective_snap_for_override(
        &self,
        settings: &AppSettings,
    ) -> (bool, AppSettings, Option<SnapOptionKind>) {
        match self.free_draw_snap_override {
            Some(FreeDrawSnapOverride::None) => (false, settings.clone(), None),
            Some(FreeDrawSnapOverride::Only(kind)) => {
                let mut opts = SnapOptions::none();
                opts.toggle(kind);
                if kind == SnapOptionKind::Intersection && settings.snap_options.extension {
                    opts.extension = true;
                }
                let eff = AppSettings {
                    snap: true,
                    grid: kind == SnapOptionKind::Grid,
                    snap_options: opts,
                    ..settings.clone()
                };
                (true, eff, Some(kind))
            }
            Some(FreeDrawSnapOverride::MidBetweenTwoPoints { .. }) | None => {
                (settings.snap && !self.alt_held, settings.clone(), None)
            }
        }
    }

    fn free_draw_snap_point_with_opts(
        &mut self,
        world: Vec2,
        snap_on: bool,
        grid_on: bool,
        snap_options: SnapOptions,
        settings: &AppSettings,
    ) -> Vec2 {
        if !snap_on {
            self.active_snaps.clear();
            return world;
        }
        let eff_settings = AppSettings {
            snap: true,
            grid: grid_on,
            snap_options,
            ..settings.clone()
        };
        let mut snap_ctx = self.build_snap_ctx(&[], true, &eff_settings);
        if let Some(draft) = &self.free_draw_draft {
            snap_ctx.add_extra_points(&draft.pts);
            if let Some(&last) = draft.pts.last() {
                snap_ctx.set_ref_anchors(&[last]);
            }
            let n_segs = draft.pts.len().saturating_sub(1);
            if n_segs >= 1 {
                let adj = (draft.pts[n_segs - 1], draft.pts[n_segs]);
                snap_ctx.add_adjacent_ref_edges(&[adj]);
                if n_segs >= 2 {
                    let earlier_edges: Vec<(Vec2, Vec2)> = draft.pts[..n_segs]
                        .windows(2)
                        .map(|w| (w[0], w[1]))
                        .collect();
                    snap_ctx.add_extra_edges(&earlier_edges);
                }
            }
        }
        use crate::geometry::SnapProvider;
        let pt = snap_ctx.snap_point(world);
        self.active_snaps = snap_ctx.take_hits();
        pt
    }

    fn free_draw_snap_point(&mut self, world: Vec2, settings: &AppSettings) -> Vec2 {
        match self.free_draw_snap_override.clone() {
            Some(FreeDrawSnapOverride::None) => {
                self.active_snaps.clear();
                world
            }
            Some(FreeDrawSnapOverride::Only(kind)) => {
                let mut opts = SnapOptions::none();
                opts.toggle(kind);
                // When Intersection override is chosen, also enable Extension if global Extension is on
                // so two-extension-line intersections work cleanly too.
                if kind == SnapOptionKind::Intersection && settings.snap_options.extension {
                    opts.extension = true;
                }
                let grid_on = kind == SnapOptionKind::Grid;
                self.free_draw_snap_point_with_opts(world, true, grid_on, opts, settings)
            }
            Some(FreeDrawSnapOverride::MidBetweenTwoPoints { .. }) | None => {
                let snap_on = settings.snap && !self.alt_held;
                self.free_draw_snap_point_with_opts(
                    world,
                    snap_on,
                    settings.grid,
                    settings.snap_options,
                    settings,
                )
            }
        }
    }

    // -------------------------------------------------------------------------
    // 3-click Rotate Tool (Click 1 pivot -> Click 2 ref ray -> Click 3 confirm)
    // -------------------------------------------------------------------------

    pub fn cancel_rotate_tool(&mut self) -> bool {
        let Some(draft) = self.rotate_draft.take() else {
            return false;
        };
        self.active_snaps.clear();
        if let RotateToolStage::Rotating { pre_snapshot, .. } = draft.stage {
            self.project = *pre_snapshot;
            self.prune_stale_selection();
        }
        true
    }

    fn rotate_tool_snap_point(&mut self, world: Vec2, settings: &AppSettings) -> Vec2 {
        let snap_on = settings.snap && !self.alt_held;
        if !snap_on {
            self.active_snaps.clear();
            return world;
        }
        // Do NOT exclude selected rooms so the user can snap Click 1 & Click 2 directly onto
        // vertices/midpoints of the room being rotated!
        let mut snap_ctx = self.build_snap_ctx(&[], true, settings);
        if let Some(RotateToolDraft {
            stage: RotateToolStage::PickingRefRay { pivot, .. },
        }) = &self.rotate_draft
        {
            snap_ctx.set_ref_anchors(&[*pivot]);
        }
        use crate::geometry::SnapProvider;
        let pt = snap_ctx.snap_point(world);
        self.active_snaps = snap_ctx.take_hits();
        pt
    }

    fn handle_rotate_tool_move(&mut self, screen_x: f64, screen_y: f64, settings: &AppSettings) {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        let snap_on = settings.snap && !self.alt_held;

        let Some(mut draft) = self.rotate_draft.take() else {
            // Hovering before Click 1: snap cursor to vertices/midpoints so pivot picking feels magnetic.
            let _ = self.rotate_tool_snap_point(world, settings);
            self.hovered_presence_id = self.hit_test_presence(world);
            return;
        };

        match &mut draft.stage {
            RotateToolStage::PickingRefRay { .. } => {
                // Temporarily put `draft` back so `rotate_tool_snap_point` sees the pivot anchor.
                self.rotate_draft = Some(draft);
                let snapped = self.rotate_tool_snap_point(world, settings);
                if let Some(RotateToolDraft {
                    stage: RotateToolStage::PickingRefRay { preview_pt, .. },
                }) = &mut self.rotate_draft
                {
                    *preview_pt = snapped;
                }
                return;
            }
            RotateToolStage::Rotating {
                pivot,
                ref_angle,
                current_pt,
                delta_angle_rad,
                snapped_45,
                orig_geoms,
                ..
            } => {
                self.active_snaps.clear();
                let cur_angle = (world.y - pivot.y).atan2(world.x - pivot.x);
                let mut raw_delta = (cur_angle - *ref_angle).rem_euclid(std::f64::consts::TAU);
                if raw_delta > std::f64::consts::PI {
                    raw_delta -= std::f64::consts::TAU;
                }
                let exclude: Vec<String> = orig_geoms.iter().map(|(id, _)| id.clone()).collect();
                let (applied_delta, did_snap) = if let Some((_, anchor_orig)) = orig_geoms.first() {
                    let mut snap_ctx = self.build_snap_ctx(&exclude, snap_on, settings);
                    let res = snap_ctx.snap_rotation_angle(
                        anchor_orig,
                        *pivot,
                        *ref_angle,
                        raw_delta,
                        world,
                        0.0,
                        self.shift_held,
                    );
                    self.active_snaps = snap_ctx.take_hits();
                    res
                } else {
                    let (snapped_delta_norm, did_snap) =
                        snap_angle_45(raw_delta, snap_on, self.shift_held);
                    let mut d = snapped_delta_norm;
                    if d > std::f64::consts::PI {
                        d -= std::f64::consts::TAU;
                    }
                    (d, did_snap)
                };
                *delta_angle_rad = applied_delta;
                *snapped_45 = did_snap;

                let vis_ang = *ref_angle + applied_delta;
                let dist = if let Some(first_hit) = self.active_snaps.first() {
                    let d_hit = first_hit.point.dist(*pivot);
                    let ang_hit =
                        (first_hit.point.y - pivot.y).atan2(first_hit.point.x - pivot.x);
                    let mut ang_diff = (ang_hit - vis_ang).rem_euclid(std::f64::consts::TAU);
                    if ang_diff > std::f64::consts::PI {
                        ang_diff -= std::f64::consts::TAU;
                    }
                    if d_hit > 1e-4 && ang_diff.abs() < 1e-3 {
                        d_hit
                    } else {
                        world.dist(*pivot).max(0.5)
                    }
                } else {
                    world.dist(*pivot).max(0.5)
                };
                *current_pt = Vec2::new(
                    pivot.x + vis_ang.cos() * dist,
                    pivot.y + vis_ang.sin() * dist,
                );
                for (id, orig_g) in orig_geoms.iter() {
                    if let Some(fp) = self.project.footprint_mut(id) {
                        fp.geometry = orig_g.rotate_around(*pivot, applied_delta);
                    }
                }
            }
        }
        self.rotate_draft = Some(draft);
    }

    fn handle_rotate_tool_click(
        &mut self,
        screen_x: f64,
        screen_y: f64,
        settings: &AppSettings,
    ) -> Option<Toast> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);

        match self.rotate_draft.take() {
            // Click 1: Pick pivot vertex/point!
            None => {
                let pivot = self.rotate_tool_snap_point(world, settings);
                // If no room is selected yet, auto-select the room whose vertex or interior is clicked!
                if self.selection.is_empty() {
                    let hit_pr = self
                        .active_floor()
                        .and_then(|fl| {
                            let tol = 14.0 / vp.zoom.max(1e-3);
                            // Prefer a room with a vertex right at `pivot`
                            fl.rooms
                                .iter()
                                .rev()
                                .find(|pr| {
                                    self.project
                                        .footprint(&pr.fp_id)
                                        .is_some_and(|fp| {
                                            fp.geometry
                                                .points()
                                                .iter()
                                                .any(|v| v.dist(pivot) <= tol)
                                        })
                                })
                                .map(|pr| pr.id.clone())
                        })
                        .or_else(|| self.hit_test_presence(pivot))
                        .or_else(|| self.hit_test_presence(world));
                    if let Some(pr_id) = hit_pr {
                        self.select_presence(&pr_id, false);
                    } else {
                        return Some(Toast::info(
                            "Click a room or vertex to pick rotation pivot (or select rooms first)",
                        ));
                    }
                }
                self.rotate_draft = Some(RotateToolDraft {
                    stage: RotateToolStage::PickingRefRay {
                        pivot,
                        preview_pt: pivot,
                    },
                });
                None
            }
            // Click 2: Pick second vertex/point to establish reference vector ray!
            Some(RotateToolDraft {
                stage: RotateToolStage::PickingRefRay { pivot, .. },
            }) => {
                self.rotate_draft = Some(RotateToolDraft {
                    stage: RotateToolStage::PickingRefRay {
                        pivot,
                        preview_pt: pivot,
                    },
                });
                let ref_pt = self.rotate_tool_snap_point(world, settings);
                if ref_pt.dist(pivot) <= 1e-4 {
                    return Some(Toast::info(
                        "Pick a second point away from the pivot to define the reference ray",
                    ));
                }
                let ref_angle = (ref_pt.y - pivot.y).atan2(ref_pt.x - pivot.x);
                let sel_fps = self.selected_footprint_ids();
                let cluster_ids = self.glued_room_cluster(&sel_fps);
                let orig_geoms: Vec<(String, ShapeGeometry)> = cluster_ids
                    .iter()
                    .filter_map(|id| {
                        self.project
                            .footprint(id)
                            .map(|f| (f.id.clone(), f.geometry.clone()))
                    })
                    .collect();
                if orig_geoms.is_empty() {
                    self.rotate_draft = None;
                    return Some(Toast::warning("No room selected to rotate"));
                }
                let pre_snapshot = Box::new(self.project.clone());
                self.active_snaps.clear();
                self.rotate_draft = Some(RotateToolDraft {
                    stage: RotateToolStage::Rotating {
                        pivot,
                        ref_pt,
                        ref_angle,
                        current_pt: ref_pt,
                        delta_angle_rad: 0.0,
                        snapped_45: false,
                        orig_geoms,
                        pre_snapshot,
                    },
                });
                None
            }
            // Click 3: Confirm rotation and commit 1 atomic undo step!
            Some(RotateToolDraft {
                stage:
                    RotateToolStage::Rotating {
                        delta_angle_rad,
                        pre_snapshot,
                        ..
                    },
            }) => {
                self.active_snaps.clear();
                let pre_snapshot = *pre_snapshot;
                if self.project != pre_snapshot {
                    self.refresh_all_floors_auto_vertex_locks();
                    let fl = self.active_floor_id.clone();
                    self.commit_snapshot(pre_snapshot, fl.clone(), fl);
                }
                let deg = delta_angle_rad.to_degrees();
                self.tool = Tool::Select;
                Some(Toast::success(format!("Rotated {deg:.1}°")))
            }
        }
    }

    pub fn free_draw_undo_vertex(&mut self) -> Option<Toast> {
        self.free_draw_snap_override = None;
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
        if self.free_draw_snap_override.take().is_some() {
            self.active_snaps.clear();
            return true;
        }
        if self.free_draw_draft.take().is_some() {
            self.active_snaps.clear();
            return true;
        }
        false
    }

    fn place_free_draw_vertex(
        &mut self,
        snapped: Vec2,
        screen_x: Option<f64>,
        screen_y: Option<f64>,
    ) -> Option<Toast> {
        let vp = self.viewport();
        // Check if closing back onto the first vertex (auto-close when >= 3 vertices).
        if let Some(draft) = &self.free_draw_draft
            && draft.pts.len() >= 3
        {
            let first = draft.pts[0];
            let close_px = if let (Some(sx), Some(sy)) = (screen_x, screen_y) {
                let (fx, fy) = vp.w2s(first);
                (f64::from(fx) - sx).hypot(f64::from(fy) - sy)
            } else {
                f64::INFINITY
            };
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
                self.free_draw_snap_override = None;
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
                self.refresh_all_floors_auto_vertex_locks();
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

    fn handle_free_draw_click(
        &mut self,
        screen_x: f64,
        screen_y: f64,
        settings: &AppSettings,
    ) -> Option<Toast> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);

        // Two-click "Mid Between 2 Points" single-vertex override:
        // Click 1 records P1; Click 2 immediately places the vertex at exact `(P1 + P2) / 2`!
        if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { first_pt, .. }) =
            self.free_draw_snap_override.clone()
        {
            let picked = self.free_draw_snap_point(world, settings);
            match first_pt {
                None => {
                    self.free_draw_snap_override =
                        Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
                            first_pt: Some(picked),
                            preview_pt: picked,
                        });
                    return Some(Toast::info("Mid Between 2 Points: click 2nd point"));
                }
                Some(p1) => {
                    let mid = Vec2::new((p1.x + picked.x) * 0.5, (p1.y + picked.y) * 0.5);
                    self.free_draw_snap_override = None;
                    self.active_snaps.clear();
                    return self.place_free_draw_vertex(mid, None, None);
                }
            }
        }

        let snapped = self.free_draw_snap_point(world, settings);
        let res = self.place_free_draw_vertex(snapped, Some(screen_x), Some(screen_y));
        // Single-vertex snap override clears immediately once this vertex is placed!
        if !matches!(res, Some(Toast { level: ToastLevel::Error, .. })) {
            self.free_draw_snap_override = None;
        }
        res
    }

    // -------------------------------------------------------------------------
    // N-click Detail Line Annotation helpers (polyline; Esc finishes)
    // -------------------------------------------------------------------------

    fn handle_annot_line_click(&mut self, screen_x: f64, screen_y: f64) -> Option<Toast> {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        if let Some(draft) = &mut self.annot_line_draft {
            // Ignore accidental duplicate click right on top of the last placed vertex
            if let Some(&last) = draft.pts.last()
                && last.dist(world) * vp.zoom < 3.0
            {
                return None;
            }
            draft.pts.push(world);
            draft.preview_pt = Some(world);
        } else {
            self.annot_line_draft = Some(AnnotLineDraft {
                pts: vec![world],
                preview_pt: Some(world),
            });
        }
        None
    }

    /// Finish an active N-click detail line right where the user last clicked (triggered by Esc).
    /// Commits the polyline annotation if >= 2 vertices were placed; otherwise cancels cleanly.
    pub fn finish_annot_line(&mut self) -> Option<Toast> {
        let draft = self.annot_line_draft.take()?;
        if draft.pts.len() < 2 {
            return Some(Toast::info("Line cancelled"));
        }
        let before = self.project.clone();
        let fl_id = self.active_floor_id.clone();
        let an = Annotation::new(
            self.annot_config.color.clone(),
            self.annot_config.stroke_width,
            AnnotationKind::Line {
                pts: draft.pts,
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
        Some(Toast::success("Line finished"))
    }

    /// Pop the last placed vertex while sketching an N-click detail line (`Ctrl+Z`).
    pub fn annot_line_undo_vertex(&mut self) -> Option<Toast> {
        let draft = self.annot_line_draft.as_mut()?;
        draft.pts.pop();
        if draft.pts.is_empty() {
            self.annot_line_draft = None;
            return Some(Toast::info("Line cleared"));
        }
        Some(Toast::info("Removed last line vertex"))
    }

    /// Hit-test a vertex on a single selected detail line annotation (for right-click remove).
    pub fn hit_test_selected_line_vertex(
        &self,
        screen_x: f64,
        screen_y: f64,
    ) -> Option<(String, usize, bool)> {
        if self.selected_annotations.len() != 1 || self.tool != Tool::Select {
            return None;
        }
        let an = self.selected_annotation()?;
        let AnnotationKind::Line { pts, .. } = &an.kind else {
            return None;
        };
        let vp = self.viewport();
        let mut best: Option<(f64, usize)> = None;
        for (i, &p) in pts.iter().enumerate() {
            let (hx, hy) = vp.w2s(p);
            let d = (f64::from(hx) - screen_x).hypot(f64::from(hy) - screen_y);
            if d <= HANDLE_HIT_RADIUS_PX + 2.0 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, i));
            }
        }
        best.map(|(_, idx)| (an.id.clone(), idx, pts.len() > 2))
    }

    /// Hit-test a segment on a single selected detail line annotation (for right-click insert).
    pub fn hit_test_selected_line_edge(
        &self,
        screen_x: f64,
        screen_y: f64,
    ) -> Option<(String, usize, Vec2)> {
        if self.selected_annotations.len() != 1 || self.tool != Tool::Select {
            return None;
        }
        let an = self.selected_annotation()?;
        let AnnotationKind::Line { pts, .. } = &an.kind else {
            return None;
        };
        if pts.len() < 2 {
            return None;
        }
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        let tol = 10.0 / vp.zoom.max(1e-3);
        let mut best: Option<(f64, usize, Vec2)> = None;
        for (i, w) in pts.windows(2).enumerate() {
            let (proj, t, d) = project_point_to_segment(world, w[0], w[1]);
            if d <= tol && t > 0.04 && t < 0.96 && best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, i, proj));
            }
        }
        best.map(|(_, idx, proj)| (an.id.clone(), idx, proj))
    }

    pub fn insert_annot_line_vertex(
        &mut self,
        annot_id: &str,
        after_idx: usize,
        pt: Vec2,
    ) -> Result<Toast, String> {
        if !pt.is_finite() {
            return Err("Invalid vertex coordinate".into());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let inserted = if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Line { pts, .. } = &mut an.kind
            && after_idx + 1 < pts.len()
        {
            pts.insert(after_idx + 1, pt);
            true
        } else {
            false
        };
        if !inserted {
            return Err("Could not insert vertex on line".into());
        }
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::info("Vertex added to line (Ctrl+Z to undo)"))
    }

    pub fn remove_annot_line_vertex(
        &mut self,
        annot_id: &str,
        vertex_idx: usize,
    ) -> Result<Toast, String> {
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let res = if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Line { pts, .. } = &mut an.kind
        {
            if pts.len() <= 2 {
                Err("A line must keep at least 2 vertices".to_string())
            } else if vertex_idx >= pts.len() {
                Err("Invalid vertex index".to_string())
            } else {
                pts.remove(vertex_idx);
                Ok(())
            }
        } else {
            Err("Line not found".to_string())
        };
        res?;
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::info("Vertex removed from line (Ctrl+Z to undo)"))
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
        self.glue_drag_warning = None;

        // Middle-drag or Space-drag always pans the infinite canvas.
        if middle_button || self.space_held {
            self.gesture = Some(DragGesture::Pan {
                last_screen: Vec2::new(screen_x, screen_y),
            });
            return None;
        }

        // Active Ctrl+V ghost paste placement: left-click commits paste at the preview anchor!
        if self.paste_preview.is_some() {
            self.update_paste_preview(world, settings);
            return self.commit_paste();
        }

        // Active imported Media placement outline: left-click places the PDF/PNG/JPG annotation!
        if self.media_place_preview.is_some() {
            self.update_media_placement(world);
            return self.commit_media_placement();
        }

        // Active click-to-move side / corner / radius / vertex / glued-wall:
        // If Mid Between 2 Points snap override is active, Click 1 sets P1 and Click 2 snaps & commits!
        if matches!(
            self.gesture,
            Some(
                DragGesture::Resize {
                    click_move: true,
                    ..
                } | DragGesture::GlueWallDrag {
                    click_move: true,
                    ..
                }
            )
        ) {
            if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { first_pt, .. }) =
                self.free_draw_snap_override.clone()
            {
                let picked = self.snap_m2p_pick_point(world, settings);
                match first_pt {
                    None => {
                        self.free_draw_snap_override =
                            Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
                                first_pt: Some(picked),
                                preview_pt: picked,
                            });
                        return Some(Toast::info("Mid Between 2 Points: click 2nd point"));
                    }
                    Some(p1) => {
                        let mid = Vec2::new((p1.x + picked.x) * 0.5, (p1.y + picked.y) * 0.5);
                        self.free_draw_snap_override = Some(FreeDrawSnapOverride::None);
                        let (msx, msy) = vp.w2s(mid);
                        self.pointer_move(f64::from(msx), f64::from(msy), settings);
                        self.free_draw_snap_override = None;
                    }
                }
            } else {
                self.pointer_move(screen_x, screen_y, settings);
            }
            if self.poly_drag_rejected {
                return Some(Toast::warning(
                    "Cannot place vertex here — lines cannot overlap (Esc to cancel)",
                ));
            }
            self.free_draw_snap_override = None;
            if let Some(
                DragGesture::Resize { pre_snapshot, .. }
                | DragGesture::GlueWallDrag { pre_snapshot, .. },
            ) = self.gesture.take()
            {
                self.active_snaps.clear();
                self.poly_drag_rejected = false;
                self.glue_drag_warning = None;
                if self.project != pre_snapshot {
                    self.refresh_all_floors_auto_vertex_locks();
                    let fl = self.active_floor_id.clone();
                    self.commit_snapshot(pre_snapshot, fl.clone(), fl);
                }
            }
            return None;
        }

        // Active 2-point Media scale calibration: click P1 -> click P2 (then UI prompts for length)!
        if let Some(ref mut scale) = self.media_scale_draft {
            if scale.p1.is_none() {
                scale.p1 = Some(world);
                scale.preview_pt = world;
                return Some(Toast::info("Scale Media: click 2nd reference point"));
            } else if scale.p2.is_none() {
                if scale.p1.is_some_and(|p1| p1.dist(world) <= 1e-4) {
                    return Some(Toast::warning(
                        "Pick a 2nd point away from the 1st point",
                    ));
                }
                scale.p2 = Some(world);
                scale.preview_pt = world;
                return Some(Toast::info(
                    "Enter the real-world distance between the two points",
                ));
            }
            return None;
        }

        // Free-Draw boundary sketch tool (click-by-click polyline with auto-close).
        if self.tool == Tool::FreeDraw {
            return self.handle_free_draw_click(screen_x, screen_y, settings);
        }

        // Glue tool (one-click on shared walls to glue/unglue, or two-click on parallel walls).
        if self.tool == Tool::Glue {
            return self.handle_glue_click(screen_x, screen_y);
        }

        // 3-click Rotate tool (pivot -> reference ray -> target angle).
        if self.tool == Tool::Rotate {
            return self.handle_rotate_tool_click(screen_x, screen_y, settings);
        }

        // Annotation creation tools (NO snapping!).
        match self.tool {
            Tool::AnnotLine => {
                return self.handle_annot_line_click(screen_x, screen_y);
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

        // Standard shape draw tools (Rect, Circle, Tri, L): 2-click creation!
        // Click 1 sets the start corner (or Circle center); move mouse freely; Click 2 places the room!
        // Also honours one-shot Shift+Right-Click snap overrides (including Mid Between 2 Points).
        if let Some(kind) = self.tool.draw_kind() {
            let resolved_pt = if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
                first_pt,
                ..
            }) = self.free_draw_snap_override.clone()
            {
                let picked = self.snap_m2p_pick_point(world, settings);
                match first_pt {
                    None => {
                        self.free_draw_snap_override =
                            Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
                                first_pt: Some(picked),
                                preview_pt: picked,
                            });
                        return Some(Toast::info("Mid Between 2 Points: click 2nd point"));
                    }
                    Some(p1) => {
                        self.free_draw_snap_override = None;
                        self.active_snaps.clear();
                        Vec2::new((p1.x + picked.x) * 0.5, (p1.y + picked.y) * 0.5)
                    }
                }
            } else {
                let (eff_snap_on, eff_settings, _) = self.effective_snap_for_override(settings);
                let mut snap_ctx = self.build_snap_ctx(&[], eff_snap_on, &eff_settings);
                let pt = if eff_snap_on {
                    use crate::geometry::SnapProvider;
                    snap_ctx.snap_point(world)
                } else {
                    world
                };
                self.active_snaps = snap_ctx.take_hits();
                pt
            };

            if let Some(DragGesture::Draw {
                kind: active_kind,
                start,
                ..
            }) = self.gesture.clone()
            {
                let end = resolved_pt;
                let final_geom = ShapeGeometry::draft_from_drag(active_kind, start, end);
                if !final_geom.is_valid_draft() {
                    let min_msg = match active_kind {
                        ShapeKind::L => "L-room must be at least 1.00 m × 1.00 m",
                        ShapeKind::Circle => "Circle radius must be at least 0.50 m",
                        _ => "Room must be at least 0.50 m on each side",
                    };
                    return Some(Toast::error(min_msg));
                }
                self.gesture = None;
                self.free_draw_snap_override = None;
                self.active_snaps.clear();
                let before = self.project.clone();
                let fl_id = self.active_floor_id.clone();
                let next_num = self.project.footprints.len() + 1;
                let fp = Footprint::new(format!("Room {next_num}"), final_geom);
                let fp_id = fp.id.clone();
                let pr = Presence::new(&fp_id, PresenceRole::Occupied);
                let pr_id = pr.id.clone();
                self.project.footprints.push(fp);
                if let Some(floor) = self.project.floor_mut(&fl_id) {
                    floor.rooms.push(pr);
                }
                self.refresh_all_floors_auto_vertex_locks();
                self.tool = Tool::Select;
                self.selected_annotations.clear();
                self.selection = vec![pr_id];
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                return Some(Toast::success(format!(
                    "{} created",
                    active_kind.display_name()
                )));
            }

            self.free_draw_snap_override = None;
            let start = resolved_pt;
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

        // 2) Check single-room resize / rotation / room-label / polygon-vertex handle.
        if let Some(h) = self.hit_test_handle_scaled(screen_x, screen_y, settings) {
            if h.rejected {
                return Some(Toast::warning(
                    "Circle radius cannot be dragged while area is locked (1 degree of freedom — unlock or edit area)",
                ));
            }
            if let Some(fp) = self.anchor_footprint().cloned() {
                if h.id == HandleId::RoomLabel {
                    let start_anchor = fp.label_anchor();
                    self.gesture = Some(DragGesture::MoveRoomLabel {
                        fp_id: fp.id,
                        start_anchor,
                        p0: world,
                        pre_snapshot: self.project.clone(),
                        moved: false,
                    });
                    return None;
                }
                if h.id == HandleId::Rotate {
                    let pivot = fp.geometry.rotation_pivot();
                    let start_pointer_angle = (world.y - pivot.y).atan2(world.x - pivot.x);
                    let base_angle = fp.geometry.rotation();
                    let cluster_ids = self.glued_room_cluster(std::slice::from_ref(&fp.id));
                    let orig_geoms: Vec<(String, ShapeGeometry)> = cluster_ids
                        .iter()
                        .filter_map(|id| {
                            self.project
                                .footprint(id)
                                .map(|f| (f.id.clone(), f.geometry.clone()))
                        })
                        .collect();
                    self.gesture = Some(DragGesture::Rotate {
                        fp_id: fp.id,
                        pivot,
                        base_angle,
                        start_pointer_angle,
                        g0: fp.geometry,
                        orig_geoms,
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
                    click_move: false,
                });
                return None;
            }
        }

        // 2b) Direct drag on any glued wall seam (touching OR separated dashed connector!).
        if self.editing_poly_fp_id.is_none()
            && let Some(seam) = self.hit_test_existing_glue_seam(screen_x, screen_y)
        {
            // Always derive the wall plane normal from `wall_a`'s actual geometry so both
            // overlapping seams AND separated vertex-to-vertex connectors drag perpendicular to the wall!
            let (normal, origin, half_span) = if let Some(fp) =
                self.project.footprint(&seam.wall_a.fp_id)
                && let Some((a1, a2)) = fp.geometry.wall_edge(seam.wall_a.edge_index)
                && a1.dist(a2) > 1e-6
            {
                let l = a1.dist(a2);
                let n = Vec2::new(-(a2.y - a1.y) / l, (a2.x - a1.x) / l);
                let slen = seam.seg_a.dist(seam.seg_b);
                if slen > 1e-6 {
                    (
                        n,
                        Vec2::new(
                            (seam.seg_a.x + seam.seg_b.x) * 0.5,
                            (seam.seg_a.y + seam.seg_b.y) * 0.5,
                        ),
                        slen * 0.5,
                    )
                } else {
                    (
                        n,
                        Vec2::new((a1.x + a2.x) * 0.5, (a1.y + a2.y) * 0.5),
                        l * 0.5,
                    )
                }
            } else {
                (Vec2::new(1.0, 0.0), world, 0.5)
            };
            self.gesture = Some(DragGesture::GlueWallDrag {
                p0: world,
                primary_wall: seam.wall_a,
                plane_normal: normal,
                seam_origin: origin,
                seam_half_span: half_span,
                pre_snapshot: self.project.clone(),
                moved: false,
                click_move: false,
            });
            return None;
        }

        // 3) Hit test FOREGROUND annotations (drawn above rooms; edge-only for Media!).
        if self.editing_poly_fp_id.is_none()
            && let Some(annot_id) = self.hit_test_annotation_band(
                world,
                settings.show_annotations,
                settings.text_size_scale(),
                false,
            )
        {
            self.start_select_annotation_down(annot_id, world, ctrl_held);
            return None;
        }

        // 4) Hit test rooms front-to-back.
        if let Some(hit_pr_id) = self.hit_test_presence(world) {
            self.preview_fill_hex = None;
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
                // Defer Ctrl+Click multi-select toggle until pointer_up (if !moved),
                // so Ctrl+Drag (> 2.5px) smoothly clones and drags fresh duplicates!
                let anchor_fp_id = self
                    .active_floor()
                    .and_then(|f| f.rooms.iter().find(|r| r.id == hit_pr_id))
                    .map(|r| r.fp_id.clone())
                    .unwrap_or_default();
                self.gesture = Some(DragGesture::Move {
                    p0: world,
                    anchor_fp_id,
                    orig_geoms: Vec::new(),
                    orig_annots: Vec::new(),
                    pre_snapshot: self.project.clone(),
                    moved: false,
                    ctrl_duplicate_from: Some(CtrlDupTarget::Room(hit_pr_id)),
                    duplicated_yet: false,
                });
                return None;
            }
            if !self.is_presence_selected(&hit_pr_id) {
                self.selected_annotations.clear();
                self.selection = vec![hit_pr_id.clone()];
            }
            let selected_fps = self.selected_footprint_ids();
            let anchor_fp_id = self
                .active_floor()
                .and_then(|f| f.rooms.iter().find(|r| r.id == hit_pr_id))
                .map(|r| r.fp_id.clone())
                .or_else(|| selected_fps.first().cloned());

            if let Some(anchor_fp_id) = anchor_fp_id {
                let cluster_fps = self.glued_room_cluster(&selected_fps);
                let orig_geoms: Vec<(String, ShapeGeometry)> = cluster_fps
                    .iter()
                    .filter_map(|id| {
                        self.project
                            .footprint(id)
                            .map(|fp| (fp.id.clone(), fp.geometry.clone()))
                    })
                    .collect();
                let orig_annots = self.selected_annotations_snapshot();
                self.gesture = Some(DragGesture::Move {
                    p0: world,
                    anchor_fp_id,
                    orig_geoms,
                    orig_annots,
                    pre_snapshot: self.project.clone(),
                    moved: false,
                    ctrl_duplicate_from: None,
                    duplicated_yet: false,
                });
            }
            return None;
        }

        // 4b) Hit test BACKGROUND Media edges (drawn behind rooms; edge-only selection!).
        if self.editing_poly_fp_id.is_none()
            && let Some(annot_id) = self.hit_test_annotation_band(
                world,
                settings.show_annotations,
                settings.text_size_scale(),
                true,
            )
        {
            self.start_select_annotation_down(annot_id, world, ctrl_held);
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

    fn selected_annotations_snapshot(&self) -> Vec<(String, Annotation)> {
        self.active_floor()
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
            .unwrap_or_default()
    }

    fn start_select_annotation_down(&mut self, annot_id: String, world: Vec2, ctrl_held: bool) {
        if ctrl_held {
            if !self.selection.is_empty() {
                let anchor_fp_id = self
                    .selected_footprint_ids()
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                self.gesture = Some(DragGesture::Move {
                    p0: world,
                    anchor_fp_id,
                    orig_geoms: Vec::new(),
                    orig_annots: Vec::new(),
                    pre_snapshot: self.project.clone(),
                    moved: false,
                    ctrl_duplicate_from: Some(CtrlDupTarget::Annot(annot_id)),
                    duplicated_yet: false,
                });
            } else {
                let ids_to_move: Vec<String> = if self.is_annotation_selected(&annot_id) {
                    self.selected_annotations.clone()
                } else {
                    vec![annot_id.clone()]
                };
                let origs: Vec<(String, Annotation)> = self
                    .active_floor()
                    .map(|fl| {
                        ids_to_move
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
                self.gesture = Some(DragGesture::AnnotMove {
                    p0: world,
                    origs,
                    pre_snapshot: self.project.clone(),
                    moved: false,
                    ctrl_duplicate_from: Some(annot_id),
                    duplicated_yet: false,
                });
            }
            return;
        }

        if self.is_annotation_selected(&annot_id) && !self.selection.is_empty() {
            let selected_fps = self.selected_footprint_ids();
            let anchor_fp_id = selected_fps.first().cloned().unwrap_or_default();
            let cluster_fps = self.glued_room_cluster(&selected_fps);
            let orig_geoms: Vec<(String, ShapeGeometry)> = cluster_fps
                .iter()
                .filter_map(|id| {
                    self.project
                        .footprint(id)
                        .map(|fp| (fp.id.clone(), fp.geometry.clone()))
                })
                .collect();
            let orig_annots = self.selected_annotations_snapshot();
            self.gesture = Some(DragGesture::Move {
                p0: world,
                anchor_fp_id,
                orig_geoms,
                orig_annots,
                pre_snapshot: self.project.clone(),
                moved: false,
                ctrl_duplicate_from: None,
                duplicated_yet: false,
            });
            return;
        }

        if !self.is_annotation_selected(&annot_id) {
            self.select_annotation(&annot_id);
        }
        let origs = self.selected_annotations_snapshot();
        if !origs.is_empty() {
            self.gesture = Some(DragGesture::AnnotMove {
                p0: world,
                origs,
                pre_snapshot: self.project.clone(),
                moved: false,
                ctrl_duplicate_from: None,
                duplicated_yet: false,
            });
        }
    }

    pub fn pointer_move(&mut self, screen_x: f64, screen_y: f64, settings: &AppSettings) {
        let vp = self.viewport();
        let world = vp.s2w(screen_x, screen_y);
        self.cursor_world = Some(world);
        self.cursor_screen = Some((screen_x as f32, screen_y as f32));

        let Some(mut gesture) = self.gesture.take() else {
            // Active Ctrl+V ghost paste placement: bottom-left bbox corner tracks cursor!
            if self.paste_preview.is_some() {
                self.update_paste_preview(world, settings);
                self.hovered_handle = None;
                self.hovered_presence_id = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                self.hovered_glue_seam = None;
                self.hovered_poly_edge = None;
                return;
            }

            // Active imported Media outline placement: outline with corner-to-corner X tracks cursor!
            if self.media_place_preview.is_some() {
                self.update_media_placement(world);
                self.active_snaps.clear();
                self.hovered_handle = None;
                self.hovered_presence_id = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                self.hovered_glue_seam = None;
                self.hovered_poly_edge = None;
                return;
            }

            // Active 2-point Media scale calibration live preview
            if let Some(ref mut scale) = self.media_scale_draft {
                if scale.p2.is_none() {
                    scale.preview_pt = world;
                }
                self.active_snaps.clear();
                self.hovered_handle = None;
                self.hovered_presence_id = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                self.hovered_glue_seam = None;
                self.hovered_poly_edge = None;
                return;
            }

            // Free-draw live rubber-band & snapping preview (including Mid Between 2 Points!)
            if self.tool == Tool::FreeDraw {
                let snapped = self.free_draw_snap_point(world, settings);
                let mut effective_target = snapped;
                let mut is_m2p_mid = false;
                if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
                    first_pt,
                    preview_pt,
                }) = &mut self.free_draw_snap_override
                {
                    *preview_pt = snapped;
                    if let Some(p1) = *first_pt {
                        effective_target =
                            Vec2::new((p1.x + snapped.x) * 0.5, (p1.y + snapped.y) * 0.5);
                        is_m2p_mid = true;
                    }
                }
                if let Some(draft) = &mut self.free_draw_draft {
                    let mut closing_hover = false;
                    let mut target = effective_target;
                    if draft.pts.len() >= 3 {
                        let first = draft.pts[0];
                        let close_px = if is_m2p_mid {
                            f64::INFINITY
                        } else {
                            let (fx, fy) = vp.w2s(first);
                            (f64::from(fx) - screen_x).hypot(f64::from(fy) - screen_y)
                        };
                        if close_px <= 12.0 || effective_target.dist(first) <= 1e-4 {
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
                self.hovered_glue_seam = None;
                return;
            }

            // N-click detail line live rubber-band preview (NO snapping!)
            if self.tool == Tool::AnnotLine {
                if let Some(draft) = &mut self.annot_line_draft {
                    draft.preview_pt = Some(world);
                }
                self.active_snaps.clear();
                self.hovered_handle = None;
                self.hovered_presence_id = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                self.hovered_glue_seam = None;
                return;
            }

            // Glue tool live hover detection
            if self.tool == Tool::Glue {
                self.hovered_glue_seam = self.hit_test_glue_target(screen_x, screen_y);
                self.hovered_handle = None;
                self.hovered_presence_id = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                self.hovered_poly_edge = None;
                return;
            }

            if self.tool == Tool::Rotate {
                self.handle_rotate_tool_move(screen_x, screen_y, settings);
                self.hovered_handle = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                self.hovered_glue_seam = None;
                self.hovered_poly_edge = None;
                return;
            }

            // Active custom-axis reference wall picker hover preview
            if self.pending_custom_axis_lock.is_some() {
                self.hovered_custom_axis_edge = self.hit_test_any_room_wall_edge(screen_x, screen_y);
                self.hovered_vertex_lock_idx = None;
                self.hovered_handle = None;
                self.hovered_presence_id = None;
                self.hovered_annotation_id = None;
                self.hovered_annot_handle = None;
                self.hovered_glue_seam = None;
                self.hovered_poly_edge = None;
                return;
            }
            self.hovered_custom_axis_edge = None;

            // Idle hover detection
            self.hovered_vertex_lock_idx = self
                .hit_test_vertex_lock_badge(screen_x, screen_y)
                .map(|b| b.vertex_idx);
            self.hovered_annot_handle = if self.hovered_vertex_lock_idx.is_some() {
                None
            } else if settings.show_annotations {
                self.hit_test_annot_handle_scaled(screen_x, screen_y, settings.text_size_scale())
            } else {
                None
            };
            self.hovered_handle =
                if self.hovered_vertex_lock_idx.is_some() || self.hovered_annot_handle.is_some() {
                    None
                } else {
                    self.hit_test_handle_scaled(screen_x, screen_y, settings)
                };
            self.hovered_glue_seam = if self.tool == Tool::Select
                && self.hovered_annot_handle.is_none()
                && self.hovered_handle.is_none()
                && self.editing_poly_fp_id.is_none()
            {
                self.hit_test_existing_glue_seam(screen_x, screen_y)
            } else {
                None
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
                    && self.hovered_glue_seam.is_none()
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
            self.hovered_presence_id = if self.hovered_vertex_lock_idx.is_some()
                || self.hovered_annot_handle.is_some()
                || self.hovered_handle.is_some()
                || self.hovered_glue_seam.is_some()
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
                orig_annots,
                moved,
                ctrl_duplicate_from,
                duplicated_yet,
                ..
            } => {
                let raw_dx = world.x - p0.x;
                let raw_dy = world.y - p0.y;
                if (raw_dx.hypot(raw_dy)) * vp.zoom > 2.5 {
                    *moved = true;
                }
                if *moved {
                    // Ctrl+Drag duplication: lazily clone the dragged room(s) and/or co-selected
                    // annotation(s) + internal glues on first drag > 2.5 px, leaving originals untouched!
                    if let Some(target) = ctrl_duplicate_from.clone()
                        && !*duplicated_yet
                    {
                        *duplicated_yet = true;
                        let fl_id = self.active_floor_id.clone();
                        let (src_prs, src_an_ids): (Vec<String>, Vec<String>) = match &target {
                            CtrlDupTarget::Room(pr_id) if self.is_presence_selected(pr_id) => {
                                (self.selection.clone(), self.selected_annotations.clone())
                            }
                            CtrlDupTarget::Annot(an_id) if self.is_annotation_selected(an_id) => {
                                (self.selection.clone(), self.selected_annotations.clone())
                            }
                            CtrlDupTarget::Room(pr_id) => (vec![pr_id.clone()], Vec::new()),
                            CtrlDupTarget::Annot(an_id) => (Vec::new(), vec![an_id.clone()]),
                        };

                        let mut src_items: Vec<(String, Footprint, PresenceRole)> = Vec::new();
                        let mut fp_idx_map: HashMap<String, usize> = HashMap::new();
                        if let Some(floor) = self.project.floor(&fl_id).cloned() {
                            for pr_id in &src_prs {
                                if let Some(pr) = floor.rooms.iter().find(|r| &r.id == pr_id)
                                    && let Some(fp) = self.project.footprint(&pr.fp_id)
                                    && !fp_idx_map.contains_key(&fp.id)
                                {
                                    let idx = src_items.len();
                                    fp_idx_map.insert(fp.id.clone(), idx);
                                    src_items.push((fp.id.clone(), fp.clone(), pr.role));
                                }
                            }
                        }
                        let mut internal_glues = Vec::new();
                        for g in &self.project.glues {
                            if let (Some(&ia), Some(&ib)) =
                                (fp_idx_map.get(&g.a.fp_id), fp_idx_map.get(&g.b.fp_id))
                            {
                                internal_glues.push((ia, g.a.edge_index, ib, g.b.edge_index));
                            }
                        }
                        let mut new_fp_ids = Vec::with_capacity(src_items.len());
                        let mut new_pr_ids = Vec::with_capacity(src_items.len());
                        let mut new_orig_geoms = Vec::with_capacity(src_items.len());
                        let mut old_to_new_fp: HashMap<String, String> = HashMap::new();
                        let mut new_anchor = String::new();
                        for (old_id, orig_fp, role) in src_items {
                            let mut clone_fp = orig_fp;
                            clone_fp.id = new_id("fp");
                            let cid = clone_fp.id.clone();
                            let geom = clone_fp.geometry.clone();
                            let pr = Presence::new(&cid, role);
                            let pid = pr.id.clone();
                            if old_id == *anchor_fp_id {
                                new_anchor = cid.clone();
                            }
                            old_to_new_fp.insert(old_id, cid.clone());
                            self.project.footprints.push(clone_fp);
                            if let Some(floor) = self.project.floor_mut(&fl_id) {
                                floor.rooms.push(pr);
                            }
                            new_fp_ids.push(cid.clone());
                            new_pr_ids.push(pid);
                            new_orig_geoms.push((cid, geom));
                        }
                        for (ia, ea, ib, eb) in internal_glues {
                            if let (Some(fa), Some(fb)) = (new_fp_ids.get(ia), new_fp_ids.get(ib)) {
                                self.project.glues.push(WallGlue::new(
                                    WallRef {
                                        fp_id: fa.clone(),
                                        edge_index: ea,
                                    },
                                    WallRef {
                                        fp_id: fb.clone(),
                                        edge_index: eb,
                                    },
                                ));
                            }
                        }
                        if new_anchor.is_empty()
                            && let Some(first_id) = new_fp_ids.first()
                        {
                            new_anchor = first_id.clone();
                        }

                        let mut new_an_ids = Vec::with_capacity(src_an_ids.len());
                        let mut new_orig_annots = Vec::with_capacity(src_an_ids.len());
                        if let Some(floor_snap) = self.project.floor(&fl_id).cloned() {
                            for an_id in &src_an_ids {
                                if let Some(orig_an) =
                                    floor_snap.annotations.iter().find(|a| &a.id == an_id)
                                {
                                    let mut cloned = orig_an.clone();
                                    if let AnnotationKind::Text {
                                        has_leader: true,
                                        leader_tip,
                                        leader_attach,
                                        ..
                                    } = &mut cloned.kind
                                        && let Some(att) = leader_attach.as_mut()
                                    {
                                        if let Some(mapped_fp) = old_to_new_fp.get(&att.fp_id) {
                                            att.fp_id = mapped_fp.clone();
                                        } else {
                                            *leader_tip =
                                                orig_an.resolved_leader_tip(&self.project, &fl_id);
                                            *leader_attach = None;
                                        }
                                    }
                                    cloned.id = new_id("an");
                                    let cid = cloned.id.clone();
                                    if let Some(floor) = self.project.floor_mut(&fl_id) {
                                        floor.annotations.push(cloned.clone());
                                    }
                                    new_an_ids.push(cid.clone());
                                    new_orig_annots.push((cid, cloned));
                                }
                            }
                        }

                        *anchor_fp_id = new_anchor;
                        *orig_geoms = new_orig_geoms;
                        *orig_annots = new_orig_annots;
                        self.selection = new_pr_ids;
                        self.selected_annotations = new_an_ids;
                    }

                    let exclude: Vec<String> = orig_geoms.iter().map(|(id, _)| id.clone()).collect();
                    let anchor_geom = orig_geoms
                        .iter()
                        .find(|(id, _)| id == anchor_fp_id)
                        .map(|(_, g)| g);
                    let (dx, dy) = if let Some(g_anchor) = anchor_geom {
                        let mut snap_ctx = self.build_snap_ctx(&exclude, snap_on, settings);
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
                    if !orig_annots.is_empty()
                        && let Some(fl) = self.project.floor_mut(&self.active_floor_id)
                    {
                        for (id, orig_an) in orig_annots.iter() {
                            let mut updated = orig_an.clone();
                            updated.translate(dx, dy);
                            if let Some(slot) = fl.annotations.iter_mut().find(|a| &a.id == id) {
                                *slot = updated;
                            }
                        }
                    }
                }
            }
            DragGesture::Resize {
                p0,
                fp_id,
                handle,
                g0,
                pre_snapshot,
                moved,
                click_move,
            } => {
                // Handle active Mid Between 2 Points one-shot snap override on any shape resize!
                let mut m2p_target: Option<Vec2> = None;
                if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { first_pt, .. }) =
                    self.free_draw_snap_override.clone()
                {
                    let picked = self.snap_m2p_pick_point(world, settings);
                    if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { preview_pt, .. }) =
                        &mut self.free_draw_snap_override
                    {
                        *preview_pt = picked;
                    }
                    if let Some(p1) = first_pt {
                        m2p_target = Some(Vec2::new((p1.x + picked.x) * 0.5, (p1.y + picked.y) * 0.5));
                    } else {
                        self.gesture = Some(gesture);
                        return;
                    }
                }

                let mut target_world = m2p_target.unwrap_or(world);
                let (mut eff_snap_on, eff_settings, only_kind) = if m2p_target.is_some() {
                    (false, settings.clone(), None)
                } else {
                    self.effective_snap_for_override(settings)
                };

                if *click_move || m2p_target.is_some() || world.dist(*p0) * vp.zoom > 1.5 {
                    *moved = true;
                }
                if *moved {
                    let prev_geom = self.project.footprint(fp_id).map(|fp| fp.geometry.clone());
                    let (locked, target_area, primary_label, vertex_locks) = pre_snapshot
                        .footprint(fp_id)
                        .map(|fp| {
                            (
                                fp.area_lock,
                                fp.area_target.unwrap_or_else(|| g0.area()),
                                fp.label.clone(),
                                fp.vertex_locks.clone(),
                            )
                        })
                        .unwrap_or((false, g0.area(), "Room".into(), Vec::new()));

                    // Collect any glued walls attached to the edge(s) moved by this handle.
                    let moved_edges = g0.handle_edges(*handle);
                    let frozen_edges = self.frozen_edges_mask(fp_id, &moved_edges);
                    let mut coupled_components: Vec<(usize, Vec<WallRef>)> = Vec::new();
                    let mut exclude: Vec<String> = vec![fp_id.clone()];
                    for &e_idx in &moved_edges {
                        let start_w = WallRef {
                            fp_id: fp_id.clone(),
                            edge_index: e_idx,
                        };
                        let comp = self.glued_wall_plane_component(&start_w);
                        if comp.len() > 1 {
                            for w in &comp {
                                if !exclude.iter().any(|id| id == &w.fp_id) {
                                    exclude.push(w.fp_id.clone());
                                }
                            }
                            coupled_components.push((e_idx, comp));
                        }
                    }

                    // For explicit one-shot point overrides (`Only(Vertex | Midpoint | Center | Intersection)`,
                    // or any non-grid override on Circle radius), pre-snap the cursor directly so hovering
                    // an off-axis target aligns a Rect/L side, Circle radius, or vertex straight onto it!
                    let mut direct_override_hits: Option<Vec<SnapHit>> = None;
                    if let Some(ok) = only_kind {
                        let pre_snap_cursor = matches!(
                            ok,
                            SnapOptionKind::Vertex
                                | SnapOptionKind::Midpoint
                                | SnapOptionKind::Center
                                | SnapOptionKind::Intersection
                        ) || (matches!(g0, ShapeGeometry::Circle { .. })
                            && ok != SnapOptionKind::Grid);
                        if pre_snap_cursor {
                            use crate::geometry::SnapProvider;
                            let pre_excl = if matches!(handle, HandleId::Vertex(_))
                                && !coupled_components.is_empty()
                            {
                                vec![fp_id.clone()]
                            } else {
                                exclude.clone()
                            };
                            let mut pre_ctx =
                                self.build_snap_ctx(&pre_excl, true, &eff_settings);
                            let q = pre_ctx.snap_point(world);
                            let pre_hits = pre_ctx.take_hits();
                            if !pre_hits.is_empty() {
                                target_world = q;
                                eff_snap_on = false;
                                direct_override_hits = Some(pre_hits);
                            }
                        }
                    }

                    // Special constraint: when dragging a single vertex of a Triangle or Free-Draw
                    // room that lies on a glued wall, project the pointer perpendicularly onto that
                    // glued wall's line so the vertex glides smoothly even when the mouse is offset
                    // parallel to the wall!
                    if let HandleId::Vertex(vi) = *handle
                        && matches!(g0, ShapeGeometry::Tri { .. } | ShapeGeometry::Poly { .. })
                        && !coupled_components.is_empty()
                    {
                        let glued_edges: Vec<usize> =
                            coupled_components.iter().map(|(e, _)| *e).collect();
                        let pinned_by_two = glued_edges.len() >= 2
                            && !g0.edges_are_parallel(glued_edges[0], glued_edges[1]);
                        if pinned_by_two {
                            self.glue_drag_warning = Some(format!(
                                "Vertex is pinned by two glued walls on '{primary_label}'"
                            ));
                        } else if let Some((ra, rb)) = g0.wall_edge(glued_edges[0]) {
                            let pts0 = g0.outline_polygon().unwrap_or_default();
                            if let Some(&v0) = pts0.get(vi) {
                                let rlen = ra.dist(rb);
                                if rlen > 1e-6 {
                                    let d = Vec2::new((rb.x - ra.x) / rlen, (rb.y - ra.y) / rlen);
                                    let my_lock = vertex_locks
                                        .get(vi)
                                        .copied()
                                        .unwrap_or(VertexLock::Unlocked);
                                    let shift_pins_to_origin = self.shift_held
                                        && match my_lock {
                                            VertexLock::Fixed => true,
                                            VertexLock::Unlocked => false,
                                            _ => my_lock.axis_unit().is_some_and(|u| {
                                                (u.x * d.y - u.y * d.x).abs() > 1e-3
                                            }),
                                        };
                                    let raw_t = if shift_pins_to_origin {
                                        0.0
                                    } else {
                                        (target_world.x - v0.x) * d.x
                                            + (target_world.y - v0.y) * d.y
                                    };
                                    {
                                        let projected = Vec2::new(v0.x + d.x * raw_t, v0.y + d.y * raw_t);
                                        // Only exclude `fp_id` itself so the sliding vertex can snap cleanly
                                        // to the glued partner's corners, midpoints, and perpendicular walls!
                                        let mut slide_pt = if shift_pins_to_origin {
                                            v0
                                        } else if eff_snap_on {
                                            use crate::geometry::SnapProvider;
                                            let mut snap_ctx = self.build_snap_ctx(
                                                std::slice::from_ref(fp_id),
                                                true,
                                                &eff_settings,
                                            );
                                            match &*g0 {
                                                ShapeGeometry::Poly { pts } if vi < pts.len() && pts.len() >= 3 => {
                                                    let n = pts.len();
                                                    let prev_i = (vi + n - 1) % n;
                                                    let next_i = (vi + 1) % n;
                                                    snap_ctx.set_ref_anchors(&[pts[prev_i], pts[next_i]]);
                                                    let other_pts: Vec<Vec2> = pts
                                                        .iter()
                                                        .enumerate()
                                                        .filter_map(|(idx, &pt)| (idx != vi).then_some(pt))
                                                        .collect();
                                                    snap_ctx.add_extra_points(&other_pts);
                                                    let mut adj_edges = Vec::new();
                                                    let mut non_adj_edges = Vec::new();
                                                    for i in 0..n {
                                                        let j = (i + 1) % n;
                                                        if i == vi || j == vi {
                                                            continue;
                                                        }
                                                        if j == prev_i || i == next_i {
                                                            adj_edges.push((pts[i], pts[j]));
                                                        }
                                                        non_adj_edges.push((pts[i], pts[j]));
                                                    }
                                                    snap_ctx.add_adjacent_ref_edges(&adj_edges);
                                                    snap_ctx.add_extra_edges(&non_adj_edges);
                                                }
                                                ShapeGeometry::Tri { v } if vi < 3 => {
                                                    let prev = v[(vi + 2) % 3];
                                                    let next = v[(vi + 1) % 3];
                                                    snap_ctx.set_ref_anchors(&[prev, next]);
                                                    snap_ctx.add_extra_points(&[prev, next]);
                                                    snap_ctx.add_adjacent_ref_edges(&[(prev, next)]);
                                                    snap_ctx.add_extra_edges(&[(prev, next)]);
                                                }
                                                _ => {}
                                            }
                                            let q = snap_ctx.snap_on_line(projected, v0, d.x, d.y);
                                            self.active_snaps = snap_ctx.take_hits();
                                            q
                                        } else {
                                            if let Some(hits) = direct_override_hits.take() {
                                                self.active_snaps = hits;
                                            }
                                            projected
                                        };

                                        // Intersect raw vertex locks with EVERY glued wall on `fp_id`
                                        // (including `glued_edges[0]` itself!) so compensating
                                        // endpoints on glued walls slide strictly along their glued
                                        // wall line instead of tilting off the wall and failing
                                        // `verify_glues_intact`!
                                        let effective_locks = self
                                            .effective_vertex_locks_with_stationary_glues(
                                                fp_id,
                                                g0,
                                                &vertex_locks,
                                                &[],
                                            );

                                        // Keep the sliding vertex on the valid side of the glued edge's
                                        // opposite endpoint (minimum edge length 0.10 m) whenever that
                                        // opposite endpoint is stationary (`!locked` or `Fixed`), so
                                        // fast drags stop cleanly rather than inverting the wall.
                                        if !shift_pins_to_origin {
                                            let other_idx = if glued_edges[0] == vi {
                                                (vi + 1) % pts0.len()
                                            } else {
                                                (vi + pts0.len() - 1) % pts0.len()
                                            };
                                            let other_stationary = !locked
                                                || effective_locks
                                                    .get(other_idx)
                                                    .copied()
                                                    .unwrap_or(VertexLock::Unlocked)
                                                    == VertexLock::Fixed;
                                            if other_stationary {
                                                let other_v = pts0[other_idx];
                                                let o_len = v0.dist(other_v);
                                                if o_len > 1e-6 {
                                                    let out_dir = Vec2::new(
                                                        (v0.x - other_v.x) / o_len,
                                                        (v0.y - other_v.y) / o_len,
                                                    );
                                                    let s_from_other = (slide_pt.x - other_v.x)
                                                        * out_dir.x
                                                        + (slide_pt.y - other_v.y) * out_dir.y;
                                                    if s_from_other < 0.10 {
                                                        slide_pt = Vec2::new(
                                                            other_v.x + out_dir.x * 0.10,
                                                            other_v.y + out_dir.y * 0.10,
                                                        );
                                                    }
                                                }
                                            }
                                        }

                                        let mut solve_err: Option<String> = None;
                                        let candidate_opt = if shift_pins_to_origin
                                            && (!locked || (g0.area() - target_area).abs() <= AREA_EPS * 5.0)
                                        {
                                            Some(g0.clone())
                                        } else {
                                            match g0 {
                                                ShapeGeometry::Tri { v } if vi < 3 => {
                                                    let mut proposed = v.to_vec();
                                                    proposed[vi] = slide_pt;
                                                    if locked {
                                                        let mut fm = [false; 3];
                                                        fm[vi] = true;
                                                        let prev_v = match prev_geom.as_ref() {
                                                            Some(ShapeGeometry::Tri { v: pv }) => Some(&pv[..]),
                                                            _ => None,
                                                        };
                                                        let sol = solve_polygon_area_lock_with_prev(
                                                            v,
                                                            &proposed,
                                                            prev_v,
                                                            &fm,
                                                            &effective_locks,
                                                            target_area,
                                                            0.05,
                                                        );
                                                        if sol.exact && sol.pts.len() == 3 {
                                                            Some(ShapeGeometry::Tri {
                                                                v: [sol.pts[0], sol.pts[1], sol.pts[2]],
                                                            })
                                                        } else {
                                                            solve_err = sol.failure_reason;
                                                            None
                                                        }
                                                    } else {
                                                        let cand = ShapeGeometry::Tri {
                                                            v: [proposed[0], proposed[1], proposed[2]],
                                                        };
                                                        (cand.area() >= 0.05).then_some(cand)
                                                    }
                                                }
                                                ShapeGeometry::Poly { pts } if vi < pts.len() => {
                                                    let mut proposed = pts.clone();
                                                    proposed[vi] = slide_pt;
                                                    if locked {
                                                        let mut fm = vec![false; pts.len()];
                                                        fm[vi] = true;
                                                        let prev_p = match prev_geom.as_ref() {
                                                            Some(ShapeGeometry::Poly { pts: pp }) if pp.len() == pts.len() => Some(pp.as_slice()),
                                                            _ => None,
                                                        };
                                                        let sol = solve_polygon_area_lock_with_prev(
                                                            pts,
                                                            &proposed,
                                                            prev_p,
                                                            &fm,
                                                            &effective_locks,
                                                            target_area,
                                                            MIN_POLY_AREA,
                                                        );
                                                        if sol.exact && sol.pts.len() == pts.len() {
                                                            Some(ShapeGeometry::Poly { pts: sol.pts })
                                                        } else {
                                                            solve_err = sol.failure_reason;
                                                            self.poly_drag_rejected = true;
                                                            None
                                                        }
                                                    } else if polygon_is_simple(&proposed)
                                                        && polygon_area(&proposed) >= MIN_POLY_AREA
                                                    {
                                                        Some(ShapeGeometry::Poly { pts: proposed })
                                                    } else {
                                                        self.poly_drag_rejected = true;
                                                        None
                                                    }
                                                }
                                                _ => None,
                                            }
                                        };

                                        if let Some(cand) = candidate_opt {
                                            let mut proposed = HashMap::new();
                                            proposed.insert(fp_id.clone(), cand.clone());
                                            if let Err(warn) = self.verify_glues_intact(
                                                pre_snapshot,
                                                &proposed,
                                                fp_id,
                                                locked,
                                                &primary_label,
                                            ) {
                                                self.glue_drag_warning = Some(warn);
                                            } else {
                                                self.glue_drag_warning = None;
                                                self.poly_drag_rejected = false;
                                                self.live_drift = None;
                                                if let Some(fp) = self.project.footprint_mut(fp_id) {
                                                    fp.geometry = cand;
                                                }
                                            }
                                        } else if let Some(err) = solve_err {
                                            self.glue_drag_warning = Some(err);
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        // Edge Case 7: incorporate stationary glued wall directions into effective
                        // vertex locks BEFORE solving so short glued seams on long polygon walls
                        // stay strictly collinear during area-locked vertex drags!
                        let effective_locks = if matches!(
                            g0,
                            ShapeGeometry::Poly { .. } | ShapeGeometry::Tri { .. }
                        ) {
                            self.effective_vertex_locks_with_stationary_glues(
                                fp_id,
                                g0,
                                &vertex_locks,
                                &moved_edges,
                            )
                        } else {
                            vertex_locks.clone()
                        };

                        let mut res = if eff_snap_on {
                            let mut snap_ctx = self.build_snap_ctx(&exclude, true, &eff_settings);
                            // When dragging a polygon or triangle vertex, register adjacent vertices
                            // as Perpendicular/Parallel anchors AND non-adjacent edges as snap targets!
                            if let HandleId::Vertex(vi) = *handle {
                                match &*g0 {
                                    ShapeGeometry::Poly { pts } if vi < pts.len() && pts.len() >= 3 => {
                                        let n = pts.len();
                                        let prev_i = (vi + n - 1) % n;
                                        let next_i = (vi + 1) % n;
                                        snap_ctx.set_ref_anchors(&[pts[prev_i], pts[next_i]]);
                                        let other_pts: Vec<Vec2> = pts
                                            .iter()
                                            .enumerate()
                                            .filter_map(|(idx, &pt)| (idx != vi).then_some(pt))
                                            .collect();
                                        snap_ctx.add_extra_points(&other_pts);
                                        let mut adj_edges = Vec::new();
                                        let mut non_adj_edges = Vec::new();
                                        for i in 0..n {
                                            let j = (i + 1) % n;
                                            if i == vi || j == vi {
                                                continue;
                                            }
                                            if j == prev_i || i == next_i {
                                                adj_edges.push((pts[i], pts[j]));
                                            }
                                            non_adj_edges.push((pts[i], pts[j]));
                                        }
                                        snap_ctx.add_adjacent_ref_edges(&adj_edges);
                                        snap_ctx.add_extra_edges(&non_adj_edges);
                                    }
                                    ShapeGeometry::Tri { v } if vi < 3 => {
                                        let prev = v[(vi + 2) % 3];
                                        let next = v[(vi + 1) % 3];
                                        snap_ctx.set_ref_anchors(&[prev, next]);
                                        snap_ctx.add_extra_points(&[prev, next]);
                                        snap_ctx.add_adjacent_ref_edges(&[(prev, next)]);
                                        snap_ctx.add_extra_edges(&[(prev, next)]);
                                    }
                                    _ => {}
                                }
                            } else if let HandleId::PolyMid(edge_i) = *handle
                                && let Some(pts) = g0.outline_polygon()
                                && edge_i < pts.len()
                                && pts.len() >= 3
                            {
                                let n = pts.len();
                                let ej = (edge_i + 1) % n;
                                let other_pts: Vec<Vec2> = pts
                                    .iter()
                                    .enumerate()
                                    .filter_map(|(idx, &pt)| {
                                        (idx != edge_i && idx != ej).then_some(pt)
                                    })
                                    .collect();
                                snap_ctx.add_extra_points(&other_pts);
                                let mut non_adj_edges = Vec::new();
                                for i in 0..n {
                                    let j = (i + 1) % n;
                                    if i == edge_i || j == edge_i || i == ej || j == ej {
                                        continue;
                                    }
                                    non_adj_edges.push((pts[i], pts[j]));
                                }
                                snap_ctx.add_extra_edges(&non_adj_edges);
                            }
                            let visible_ref_edges = snap_ctx.visible_reference_edges();
                            let tol_world = snap_ctx.tol_world();
                            let mut r = ShapeGeometry::drag_handle_with_constraints_and_prev(
                                g0,
                                *handle,
                                target_world,
                                *p0,
                                locked,
                                target_area,
                                &mut snap_ctx,
                                &effective_locks,
                                frozen_edges,
                                self.shift_held,
                                prev_geom.as_ref(),
                            );
                            let mut hits = snap_ctx.take_hits();

                            // Post-compensation Perpendicular (⊥) & Parallel (//) refinement for
                            // area-locked Poly & Tri vertex drags where an adjacent vertex ALSO moves
                            // during area compensation (e.g. Shift axis-lock sliding parallel to a
                            // neighbor wall while the adjacent vertex slides along that same wall!).
                            // NEVER run when `Shift` is held on a `Fixed` (Free-locked) vertex!
                            let shift_pins_fixed_vertex = self.shift_held
                                && match handle {
                                    HandleId::Vertex(vi) => {
                                        effective_locks
                                            .get(*vi)
                                            .copied()
                                            .unwrap_or(VertexLock::Unlocked)
                                            == VertexLock::Fixed
                                    }
                                    HandleId::PolyMid(ei) => {
                                        let n = g0.outline_polygon().map_or(0, |p| p.len());
                                        n >= 3
                                            && effective_locks
                                                .get(*ei)
                                                .copied()
                                                .unwrap_or(VertexLock::Unlocked)
                                                == VertexLock::Fixed
                                            && effective_locks
                                                .get((*ei + 1) % n)
                                                .copied()
                                                .unwrap_or(VertexLock::Unlocked)
                                                == VertexLock::Fixed
                                    }
                                    _ => false,
                                };
                            if shift_pins_fixed_vertex {
                                hits.clear();
                            }
                            if locked
                                && !shift_pins_fixed_vertex
                                && m2p_target.is_none()
                                && direct_override_hits.is_none()
                                && (eff_settings.snap_options.perpendicular
                                    || eff_settings.snap_options.parallel)
                                && let HandleId::Vertex(vi) = *handle
                                && !visible_ref_edges.is_empty()
                                && let Some((orig_pts, min_area, is_tri)) = match &*g0 {
                                    ShapeGeometry::Poly { pts } if vi < pts.len() => {
                                        Some((pts.clone(), MIN_POLY_AREA, false))
                                    }
                                    ShapeGeometry::Tri { v } if vi < 3 => {
                                        Some((v.to_vec(), 0.05, true))
                                    }
                                    _ => None,
                                }
                            {
                                let n = orig_pts.len();
                                let prev_i = (vi + n - 1) % n;
                                let next_i = (vi + 1) % n;
                                let movable_nbs: Vec<usize> = [prev_i, next_i]
                                    .into_iter()
                                    .filter(|&nb| {
                                        effective_locks
                                            .get(nb)
                                            .copied()
                                            .unwrap_or(VertexLock::Unlocked)
                                            != VertexLock::Fixed
                                    })
                                    .collect();
                                let direct_pt_snap = hits.iter().any(|h| {
                                    matches!(
                                        h.kind,
                                        SnapKind::Vertex
                                            | SnapKind::Midpoint
                                            | SnapKind::Center
                                            | SnapKind::Intersection
                                    )
                                });
                                if !movable_nbs.is_empty() && !direct_pt_snap {
                                    let my_lock = effective_locks
                                        .get(vi)
                                        .copied()
                                        .unwrap_or(VertexLock::Unlocked);
                                    let axis_constraint = if self.shift_held {
                                        my_lock.axis_unit()
                                    } else {
                                        None
                                    };
                                    let orig_pt = orig_pts[vi];
                                    let base_pt = if let Some(u) = axis_constraint {
                                        let t0 = (target_world.x - orig_pt.x) * u.x
                                            + (target_world.y - orig_pt.y) * u.y;
                                        Vec2::new(orig_pt.x + u.x * t0, orig_pt.y + u.y * t0)
                                    } else {
                                        target_world
                                    };
                                    let prev_pts_for_post = prev_geom
                                        .as_ref()
                                        .and_then(|pg| pg.outline_polygon())
                                        .filter(|pp| pp.len() == n);
                                    let solve_for_v = |cand_v: Vec2| -> Option<Vec<Vec2>> {
                                        let mut prop = orig_pts.clone();
                                        prop[vi] = cand_v;
                                        let mut fm = vec![false; n];
                                        fm[vi] = true;
                                        let sol = solve_polygon_area_lock_with_prev(
                                            &orig_pts,
                                            &prop,
                                            prev_pts_for_post.as_deref(),
                                            &fm,
                                            &effective_locks,
                                            target_area,
                                            min_area,
                                        );
                                        (sol.exact && sol.pts.len() == n).then_some(sol.pts)
                                    };
                                    // Best post-compensation snap: (dist_from_base, nb_on_edge_bonus, solved_pts, SnapHit)
                                    let mut best_post: Option<(f64, bool, Vec<Vec2>, SnapHit)> = None;
                                    for &nb_i in &movable_nbs {
                                        for &(ea, eb) in &visible_ref_edges {
                                            let elen = ea.dist(eb);
                                            if elen <= 1e-6 {
                                                continue;
                                            }
                                            let e_dir =
                                                Vec2::new((eb.x - ea.x) / elen, (eb.y - ea.y) / elen);
                                            let e_norm = Vec2::new(-e_dir.y, e_dir.x);

                                            let mut modes: Vec<(SnapKind, Vec2)> = Vec::with_capacity(2);
                                            if eff_settings.snap_options.perpendicular {
                                                // Want `(v - nb) · e_dir == 0` (segment ⊥ edge)
                                                modes.push((SnapKind::Perpendicular, e_dir));
                                            }
                                            if eff_settings.snap_options.parallel {
                                                // Want `(v - nb) · e_norm == 0` (segment // edge)
                                                modes.push((SnapKind::Parallel, e_norm));
                                            }

                                            for (kind, check_axis) in modes {
                                                let move_dir = axis_constraint.unwrap_or(check_axis);
                                                let eval_f = |s: f64| -> Option<(f64, Vec<Vec2>)> {
                                                    let v_s = Vec2::new(
                                                        base_pt.x + move_dir.x * s,
                                                        base_pt.y + move_dir.y * s,
                                                    );
                                                    let pts_s = solve_for_v(v_s)?;
                                                    let nb_s = pts_s[nb_i];
                                                    let err = (v_s.x - nb_s.x) * check_axis.x
                                                        + (v_s.y - nb_s.y) * check_axis.y;
                                                    Some((err, pts_s))
                                                };
                                                let Some((mut f0, pts0_s)) = eval_f(0.0) else {
                                                    continue;
                                                };
                                                if kind == SnapKind::Parallel {
                                                    // Skip edges collinear with `nb`
                                                    let nb0 = pts0_s[nb_i];
                                                    let line_d = ((nb0.x - ea.x) * e_norm.x
                                                        + (nb0.y - ea.y) * e_norm.y)
                                                        .abs();
                                                    if line_d <= 1e-3 {
                                                        continue;
                                                    }
                                                }
                                                // Quick proximity reject before secant iterations
                                                if f0.abs() > tol_world * 3.0 {
                                                    continue;
                                                }
                                                let mut s0 = 0.0;
                                                let mut s1 = if f0.abs() <= 1e-7 {
                                                    0.0
                                                } else {
                                                    let dot_mc = move_dir.x * check_axis.x
                                                        + move_dir.y * check_axis.y;
                                                    if dot_mc.abs() < 1e-3 {
                                                        continue;
                                                    }
                                                    (-f0 / dot_mc).clamp(-tol_world * 1.5, tol_world * 1.5)
                                                };
                                                let mut solved_final: Option<(f64, Vec<Vec2>)> = None;
                                                if f0.abs() <= 1e-6 {
                                                    solved_final = Some((0.0, pts0_s));
                                                } else {
                                                    for _ in 0..5 {
                                                        let Some((f1, pts1_s)) = eval_f(s1) else {
                                                            break;
                                                        };
                                                        if f1.abs() <= 1e-5 {
                                                            solved_final = Some((s1, pts1_s));
                                                            break;
                                                        }
                                                        let df = f1 - f0;
                                                        if df.abs() <= 1e-12 {
                                                            break;
                                                        }
                                                        let next_s = s1 - f1 * (s1 - s0) / df;
                                                        if !next_s.is_finite()
                                                            || next_s.abs() > tol_world * 2.5
                                                        {
                                                            break;
                                                        }
                                                        s0 = s1;
                                                        f0 = f1;
                                                        s1 = next_s;
                                                    }
                                                }
                                                if let Some((s_star, pts_star)) = solved_final {
                                                    let dist = s_star.abs();
                                                    let v_star = pts_star[vi];
                                                    let nb_star = pts_star[nb_i];
                                                    // Prefer reference edges that `nb_star` literally touches
                                                    // (e.g. a neighbor wall the adjacent vertex slides along!).
                                                    let nb_on_edge = closest_point_on_segment(nb_star, ea, eb)
                                                        .0
                                                        .dist(nb_star)
                                                        <= 0.025;
                                                    let better = match &best_post {
                                                        None => true,
                                                        Some((bd, b_on, _, _)) => {
                                                            (nb_on_edge && !*b_on)
                                                                || (nb_on_edge == *b_on && dist < *bd)
                                                        }
                                                    };
                                                    if dist <= tol_world
                                                        && v_star.dist(nb_star) > 0.10
                                                        && better
                                                    {
                                                        best_post = Some((
                                                            dist,
                                                            nb_on_edge,
                                                            pts_star,
                                                            SnapHit {
                                                                point: v_star,
                                                                kind,
                                                                guides: vec![SnapGuide {
                                                                    from: nb_star,
                                                                    to: v_star,
                                                                    kind,
                                                                }],
                                                                highlight_edge: Some((ea, eb)),
                                                            },
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if let Some((_, _, pts_star, hit_star)) = best_post {
                                        r.geometry = if is_tri {
                                            ShapeGeometry::Tri {
                                                v: [pts_star[0], pts_star[1], pts_star[2]],
                                            }
                                        } else {
                                            ShapeGeometry::Poly { pts: pts_star }
                                        };
                                        r.rejected = false;
                                        r.reject_reason = None;
                                        r.drift = None;
                                        hits = vec![hit_star];
                                    }
                                }
                            }

                            self.active_snaps = hits;
                            r
                        } else {
                            if let Some(hits) = direct_override_hits.take() {
                                self.active_snaps = hits;
                            }
                            let mut no_snap = NoSnap;
                            ShapeGeometry::drag_handle_with_constraints_and_prev(
                                g0,
                                *handle,
                                target_world,
                                *p0,
                                locked,
                                target_area,
                                &mut no_snap,
                                &effective_locks,
                                frozen_edges,
                                self.shift_held,
                                prev_geom.as_ref(),
                            )
                        };
                        let _ = &mut res;

                        if res.rejected {
                            if matches!(g0, ShapeGeometry::Poly { .. }) {
                                self.poly_drag_rejected = true;
                            }
                            if let Some(reason) = res.reject_reason {
                                self.glue_drag_warning = Some(reason);
                            }
                        } else if coupled_components.is_empty() {
                            // Even when dragging an UNGLUED handle on a room with glued walls elsewhere
                            // (e.g. an area-locked room compensating its orthogonal dimension, or a
                            // triangle/polygon vertex tilting an adjacent glued wall), verify that NO
                            // glued wall separates or tilts off its reference plane!
                            let mut proposed: HashMap<String, ShapeGeometry> = HashMap::new();
                            proposed.insert(fp_id.clone(), res.geometry.clone());
                            if let Err(warn) = self.verify_glues_intact(
                                pre_snapshot,
                                &proposed,
                                fp_id,
                                locked,
                                &primary_label,
                            ) {
                                self.glue_drag_warning = Some(warn);
                            } else {
                                self.glue_drag_warning = None;
                                self.poly_drag_rejected = false;
                                if let Some(fp) = self.project.footprint_mut(fp_id) {
                                    fp.geometry = res.geometry;
                                }
                                self.live_drift = res.drift;
                            }
                        } else if locked && res.drift.is_some() {
                            self.glue_drag_warning = Some(format!(
                                "Locked area on '{primary_label}' prevents moving glued wall"
                            ));
                        } else {
                            // Propagate all moved glued wall planes simultaneously to all glued
                            // partner rooms so multi-wall corner drags (e.g. G4/G5) solve jointly
                            // instead of failing on an intermediate single-wall step!
                            let mut solved: HashMap<String, ShapeGeometry> = HashMap::new();
                            solved.insert(fp_id.clone(), res.geometry.clone());
                            let plane_list: Vec<(&[WallRef], Vec2)> = coupled_components
                                .iter()
                                .filter_map(|(e_idx, comp)| {
                                    res.geometry.wall_edge(*e_idx).map(|(a1, b1)| {
                                        (
                                            comp.as_slice(),
                                            Vec2::new((a1.x + b1.x) * 0.5, (a1.y + b1.y) * 0.5),
                                        )
                                    })
                                })
                                .collect();
                            let mut err_msg: Option<String> = self
                                .solve_coupled_wall_planes(
                                    pre_snapshot,
                                    &plane_list,
                                    Some(fp_id.as_str()),
                                    &mut solved,
                                )
                                .err();
                            if err_msg.is_none()
                                && let Err(msg) = self.verify_glues_intact(
                                    pre_snapshot,
                                    &solved,
                                    fp_id,
                                    locked,
                                    &primary_label,
                                )
                            {
                                err_msg = Some(msg);
                            }
                            if let Some(warn) = err_msg {
                                // Smooth parallel-sliding fallback for 2-edge corner handles on Rect / L:
                                // When one incident wall of a corner (e.g. LTopRight's glued inner vertical
                                // wall against a double-glued area-locked room) is blocked, still allow the
                                // corner to glide smoothly along the other free wall!
                                let mut slid = false;
                                if let Some((h_a, h_b)) = g0.split_corner_handle(*handle)
                                    && let Some(cur_g) =
                                        self.project.footprint(fp_id).map(|f| f.geometry.clone())
                                {
                                    let cur_snapshot = self.project.clone();
                                    let try_a = self.evaluate_handle_resize_step(
                                        &cur_snapshot,
                                        fp_id,
                                        h_a,
                                        &cur_g,
                                        target_world,
                                        *p0,
                                        locked,
                                        target_area,
                                        &primary_label,
                                        eff_snap_on,
                                        &eff_settings,
                                    );
                                    let try_b = self.evaluate_handle_resize_step(
                                        &cur_snapshot,
                                        fp_id,
                                        h_b,
                                        &cur_g,
                                        target_world,
                                        *p0,
                                        locked,
                                        target_area,
                                        &primary_label,
                                        eff_snap_on,
                                        &eff_settings,
                                    );
                                    let chosen = match (try_a, try_b) {
                                        (Ok(a), Err(_)) => Some(a),
                                        (Err(_), Ok(b)) => Some(b),
                                        (Ok(a), Ok(b)) => {
                                            let da = a
                                                .solved
                                                .get(fp_id)
                                                .map(|g| g.bbox().center().dist(cur_g.bbox().center()))
                                                .unwrap_or(0.0);
                                            let db = b
                                                .solved
                                                .get(fp_id)
                                                .map(|g| g.bbox().center().dist(cur_g.bbox().center()))
                                                .unwrap_or(0.0);
                                            Some(if da >= db { a } else { b })
                                        }
                                        (Err(_), Err(_)) => None,
                                    };
                                    if let Some(ResizeEvalResult {
                                        solved: sub_solved,
                                        snaps: sub_snaps,
                                        drift: sub_drift,
                                    }) = chosen
                                    {
                                        let next_primary =
                                            sub_solved.get(fp_id).cloned().unwrap_or_else(|| cur_g.clone());
                                        let deadlocked_at_start =
                                            next_primary == cur_g && next_primary == *g0;
                                        self.active_snaps = sub_snaps;
                                        self.poly_drag_rejected = false;
                                        self.live_drift = sub_drift;
                                        for (id, next_g) in sub_solved {
                                            if let Some(fp) = self.project.footprint_mut(&id) {
                                                fp.geometry = next_g;
                                            }
                                        }
                                        self.glue_drag_warning =
                                            if deadlocked_at_start { Some(warn.clone()) } else { None };
                                        slid = true;
                                    }
                                }
                                if !slid {
                                    self.glue_drag_warning = Some(warn);
                                }
                            } else {
                                self.glue_drag_warning = None;
                                self.poly_drag_rejected = false;
                                self.live_drift = None;
                                for (id, next_g) in solved {
                                    if let Some(fp) = self.project.footprint_mut(&id) {
                                        fp.geometry = next_g;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            DragGesture::GlueWallDrag {
                p0,
                primary_wall,
                plane_normal,
                seam_origin,
                seam_half_span,
                pre_snapshot,
                moved,
                click_move,
            } => {
                // Honour Mid Between 2 Points & single-step snap overrides on glued walls too!
                let mut m2p_target: Option<Vec2> = None;
                if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { first_pt, .. }) =
                    self.free_draw_snap_override.clone()
                {
                    let picked = self.snap_m2p_pick_point(world, settings);
                    if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { preview_pt, .. }) =
                        &mut self.free_draw_snap_override
                    {
                        *preview_pt = picked;
                    }
                    if let Some(p1) = first_pt {
                        m2p_target = Some(Vec2::new((p1.x + picked.x) * 0.5, (p1.y + picked.y) * 0.5));
                    } else {
                        self.gesture = Some(gesture);
                        return;
                    }
                }
                let mut target_world = m2p_target.unwrap_or(world);
                let (mut eff_snap_on, eff_settings, only_kind) = if m2p_target.is_some() {
                    (false, settings.clone(), None)
                } else {
                    self.effective_snap_for_override(settings)
                };

                if *click_move || m2p_target.is_some() || world.dist(*p0) * vp.zoom > 1.5 {
                    *moved = true;
                }
                if *moved {
                    let comp = self.glued_wall_plane_component(primary_wall);
                    let exclude: Vec<String> = comp.iter().map(|w| w.fp_id.clone()).collect();
                    if let Some(ok) = only_kind
                        && matches!(
                            ok,
                            SnapOptionKind::Vertex
                                | SnapOptionKind::Midpoint
                                | SnapOptionKind::Center
                                | SnapOptionKind::Intersection
                        )
                    {
                        use crate::geometry::SnapProvider;
                        let mut pre_ctx = self.build_snap_ctx(&exclude, true, &eff_settings);
                        let q = pre_ctx.snap_point(world);
                        let pre_hits = pre_ctx.take_hits();
                        if !pre_hits.is_empty() {
                            target_world = q;
                            eff_snap_on = false;
                            self.active_snaps = pre_hits;
                        }
                    }
                    let raw_delta = (target_world.x - seam_origin.x) * plane_normal.x
                        + (target_world.y - seam_origin.y) * plane_normal.y;
                    let snapped_delta = if eff_snap_on {
                        use crate::geometry::SnapProvider;
                        let mut snap_ctx = self.build_snap_ctx(&exclude, true, &eff_settings);
                        let d = snap_ctx.snap_along_axis(
                            *seam_origin,
                            *plane_normal,
                            raw_delta,
                            *seam_half_span,
                            f64::NEG_INFINITY,
                            f64::INFINITY,
                        );
                        self.active_snaps = snap_ctx.take_hits();
                        d
                    } else {
                        raw_delta
                    };
                    let target_pt = Vec2::new(
                        seam_origin.x + plane_normal.x * snapped_delta,
                        seam_origin.y + plane_normal.y * snapped_delta,
                    );
                    let (primary_locked, primary_label) = pre_snapshot
                        .footprint(&primary_wall.fp_id)
                        .map(|fp| (fp.area_lock, fp.label.clone()))
                        .unwrap_or((false, "Room".into()));
                    let mut solved = HashMap::new();
                    let solve_res = self
                        .solve_coupled_wall_plane(
                            pre_snapshot,
                            &comp,
                            target_pt,
                            None,
                            &mut solved,
                        )
                        .and_then(|()| {
                            self.verify_glues_intact(
                                pre_snapshot,
                                &solved,
                                &primary_wall.fp_id,
                                primary_locked,
                                &primary_label,
                            )
                        });
                    match solve_res {
                        Ok(()) => {
                            self.glue_drag_warning = None;
                            self.live_drift = None;
                            for (id, next_g) in solved {
                                if let Some(fp) = self.project.footprint_mut(&id) {
                                    fp.geometry = next_g;
                                }
                            }
                        }
                        Err(warn) => {
                            self.glue_drag_warning = Some(warn);
                        }
                    }
                }
            }
            DragGesture::Rotate {
                pivot,
                base_angle,
                start_pointer_angle,
                g0,
                orig_geoms,
                moved,
                live_angle_rad,
                snapped_45,
                ..
            } => {
                let cur_ptr_angle = (world.y - pivot.y).atan2(world.x - pivot.x);
                let mut raw_delta =
                    (cur_ptr_angle - *start_pointer_angle).rem_euclid(std::f64::consts::TAU);
                if raw_delta > std::f64::consts::PI {
                    raw_delta -= std::f64::consts::TAU;
                }
                if raw_delta.abs() > 0.004 {
                    *moved = true;
                }
                if *moved {
                    let exclude: Vec<String> = orig_geoms.iter().map(|(id, _)| id.clone()).collect();
                    let mut snap_ctx = self.build_snap_ctx(&exclude, snap_on, settings);
                    let (applied_delta, did_snap) = snap_ctx.snap_rotation_angle(
                        g0,
                        *pivot,
                        *start_pointer_angle,
                        raw_delta,
                        world,
                        *base_angle,
                        self.shift_held,
                    );
                    self.active_snaps = snap_ctx.take_hits();
                    *live_angle_rad = normalize_angle_rad(*base_angle + applied_delta);
                    *snapped_45 = did_snap;
                    for (id, orig_g) in orig_geoms.iter() {
                        if let Some(fp) = self.project.footprint_mut(id) {
                            fp.geometry = orig_g.rotate_around(*pivot, applied_delta);
                        }
                    }
                }
            }
            DragGesture::MoveRoomLabel {
                fp_id,
                start_anchor,
                p0,
                moved,
                ..
            } => {
                let dx = world.x - p0.x;
                let dy = world.y - p0.y;
                if dx.hypot(dy) * vp.zoom > 1.5 {
                    *moved = true;
                }
                if *moved
                    && let Some(fp) = self.project.footprint_mut(fp_id)
                {
                    let raw = Vec2::new(start_anchor.x + dx, start_anchor.y + dy);
                    let clamped = fp.geometry.clamp_point_inside(raw);
                    let auto_c = fp.geometry.center();
                    let rot = fp.geometry.rotation();
                    let local = rotate_pt(clamped, auto_c, -rot);
                    fp.label_offset = Some(Vec2::new(local.x - auto_c.x, local.y - auto_c.y));
                }
            }
            DragGesture::Draw {
                kind,
                start,
                current,
            } => {
                let end = if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { first_pt, .. }) =
                    self.free_draw_snap_override.clone()
                {
                    let picked = self.snap_m2p_pick_point(world, settings);
                    if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints { preview_pt, .. }) =
                        &mut self.free_draw_snap_override
                    {
                        *preview_pt = picked;
                    }
                    if let Some(p1) = first_pt {
                        Vec2::new((p1.x + picked.x) * 0.5, (p1.y + picked.y) * 0.5)
                    } else {
                        self.gesture = Some(gesture);
                        return;
                    }
                } else {
                    let (eff_snap_on, eff_settings, _) =
                        self.effective_snap_for_override(settings);
                    if eff_snap_on {
                        use crate::geometry::SnapProvider;
                        let mut snap_ctx = self.build_snap_ctx(&[], true, &eff_settings);
                        let pt = snap_ctx.snap_point(world);
                        self.active_snaps = snap_ctx.take_hits();
                        pt
                    } else {
                        world
                    }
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
                ctrl_duplicate_from,
                duplicated_yet,
                ..
            } => {
                let dx = world.x - p0.x;
                let dy = world.y - p0.y;
                if dx.hypot(dy) * vp.zoom > 2.5 {
                    *moved = true;
                }
                if *moved {
                    // Ctrl+Drag duplication for annotations: lazily clone on first drag > 2.5 px!
                    if ctrl_duplicate_from.is_some() && !*duplicated_yet {
                        *duplicated_yet = true;
                        let fl_id = self.active_floor_id.clone();
                        let mut new_origs = Vec::with_capacity(origs.len());
                        let mut new_ids = Vec::with_capacity(origs.len());
                        for (_, orig_an) in origs.iter() {
                            let mut cloned = orig_an.clone();
                            // Detach any geometry-bound text leader while keeping its live tip
                            if let AnnotationKind::Text {
                                has_leader: true,
                                leader_tip,
                                leader_attach,
                                ..
                            } = &mut cloned.kind
                                && leader_attach.is_some()
                            {
                                *leader_tip = orig_an.resolved_leader_tip(&self.project, &fl_id);
                                *leader_attach = None;
                            }
                            cloned.id = new_id("an");
                            let cid = cloned.id.clone();
                            if let Some(floor) = self.project.floor_mut(&fl_id) {
                                floor.annotations.push(cloned.clone());
                            }
                            new_ids.push(cid.clone());
                            new_origs.push((cid, cloned));
                        }
                        *origs = new_origs;
                        self.selection.clear();
                        self.selected_annotations = new_ids;
                    }
                    if let Some(fl) = self.project.floor_mut(&self.active_floor_id) {
                        for (id, orig) in origs.iter() {
                            let mut updated = orig.clone();
                            updated.translate(dx, dy);
                            if let Some(slot) = fl.annotations.iter_mut().find(|a| &a.id == id) {
                                *slot = updated;
                            }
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
                        (AnnotationKind::Line { pts, .. }, AnnotHandle::LineVertex(idx)) => {
                            if let Some(slot) = pts.get_mut(idx) {
                                *slot = world;
                            }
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
                        (
                            AnnotationKind::Media {
                                x,
                                y,
                                w,
                                h,
                                px_w,
                                px_h,
                                ..
                            },
                            AnnotHandle::MediaCorner(ci),
                        ) => {
                            if let AnnotationKind::Media {
                                x: ox,
                                y: oy,
                                w: ow,
                                h: oh,
                                ..
                            } = orig.kind
                            {
                                let aspect = (f64::from(*px_w) / f64::from((*px_h).max(1)))
                                    .clamp(0.05, 20.0);
                                // Anchor opposite corner so proportional scaling stays rock-solid!
                                let (ax, ay, sx, sy) = match ci {
                                    0 => (ox + ow, oy + oh, -1.0, -1.0), // dragging TL, anchor BR
                                    1 => (ox, oy + oh, 1.0, -1.0),       // dragging TR, anchor BL
                                    2 => (ox, oy, 1.0, 1.0),             // dragging BR, anchor TL
                                    _ => (ox + ow, oy, -1.0, 1.0),       // dragging BL, anchor TR
                                };
                                let raw_w = ((world.x - ax) * sx).max(0.25);
                                let raw_h = ((world.y - ay) * sy).max(0.25);
                                let scale = (raw_w / ow).max(raw_h / oh).max(0.25 / ow.min(oh));
                                let nw = (ow * scale).max(0.25);
                                let nh = (nw / aspect).max(0.25);
                                *w = nw;
                                *h = nh;
                                *x = if sx < 0.0 { ax - nw } else { ax };
                                *y = if sy < 0.0 { ay - nh } else { ay };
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

    /// Re-evaluate an active pointer drag gesture at the last cursor position (e.g. when pressing
    /// or releasing `Shift` for vertex constraint bind or `Alt` for snap override mid-drag without
    /// moving the mouse).
    pub fn refresh_active_gesture(&mut self, settings: &AppSettings) {
        if (self.gesture.is_some() || self.rotate_draft.is_some())
            && let Some((sx, sy)) = self.cursor_screen
        {
            self.pointer_move(f64::from(sx), f64::from(sy), settings);
        }
    }

    pub fn pointer_up(&mut self) -> Option<Toast> {
        // Click-to-form rooms (`Rect`, `Circle`, `Tri`, `L`): Click 1 starts `Draw`,
        // mouse release keeps the live preview active until Click 2 in `pointer_down`!
        if matches!(self.gesture, Some(DragGesture::Draw { .. })) {
            return None;
        }
        // Click-to-move ANY room side / corner / radius / vertex / glued-wall:
        // clicking & releasing without dragging arms `click_move = true` so the handle
        // follows the cursor until the next left-click (or Esc cancel), while holding &
        // dragging commits immediately on release!
        match &mut self.gesture {
            Some(DragGesture::Resize {
                moved, click_move, ..
            })
            | Some(DragGesture::GlueWallDrag {
                moved, click_move, ..
            }) => {
                if *click_move {
                    return None;
                }
                if !*moved {
                    *click_move = true;
                    return None;
                }
            }
            _ => {}
        }

        let gesture = self.gesture.take()?;
        self.active_snaps.clear();
        self.poly_drag_rejected = false;
        self.glue_drag_warning = None;
        if matches!(
            gesture,
            DragGesture::Resize { .. } | DragGesture::GlueWallDrag { .. }
        ) {
            self.free_draw_snap_override = None;
        }

        match gesture {
            DragGesture::Pan { .. } => None,
            DragGesture::Move {
                pre_snapshot,
                moved,
                ctrl_duplicate_from,
                duplicated_yet,
                ..
            } => {
                if !moved {
                    match ctrl_duplicate_from {
                        Some(CtrlDupTarget::Room(clicked_pr)) => {
                            self.select_presence(&clicked_pr, true);
                        }
                        Some(CtrlDupTarget::Annot(clicked_an)) => {
                            self.toggle_select_annotation(&clicked_an, true);
                        }
                        None => {}
                    }
                    return None;
                }
                if self.project != pre_snapshot {
                    if !self.selection.is_empty() {
                        self.refresh_all_floors_auto_vertex_locks();
                    }
                    let fl = self.active_floor_id.clone();
                    self.commit_snapshot(pre_snapshot, fl.clone(), fl);
                    if duplicated_yet {
                        let r_cnt = self.selection.len();
                        let a_cnt = self.selected_annotations.len();
                        if r_cnt > 0 && a_cnt > 0 {
                            return Some(Toast::success(format!(
                                "Duplicated {r_cnt} room(s) & {a_cnt} annotation(s)"
                            )));
                        }
                        if a_cnt > 0 {
                            return Some(Toast::success(if a_cnt > 1 {
                                "Duplicated annotations"
                            } else {
                                "Duplicated annotation"
                            }));
                        }
                        let any_opening = self.active_floor().is_some_and(|fl| {
                            self.selection.iter().any(|pid| {
                                fl.rooms
                                    .iter()
                                    .find(|r| &r.id == pid)
                                    .is_some_and(|r| r.role == PresenceRole::OpenToBelow)
                            })
                        });
                        return Some(Toast::success(if any_opening {
                            "Duplicated standalone opening (not linked to an occupied floor)"
                        } else if r_cnt > 1 {
                            "Duplicated rooms"
                        } else {
                            "Duplicated room"
                        }));
                    }
                }
                None
            }
            DragGesture::Resize {
                pre_snapshot,
                moved,
                ..
            }
            | DragGesture::GlueWallDrag {
                pre_snapshot,
                moved,
                ..
            }
            | DragGesture::Rotate {
                pre_snapshot,
                moved,
                ..
            } => {
                if moved && self.project != pre_snapshot {
                    self.refresh_all_floors_auto_vertex_locks();
                    let fl = self.active_floor_id.clone();
                    self.commit_snapshot(pre_snapshot, fl.clone(), fl);
                }
                None
            }
            DragGesture::MoveRoomLabel {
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
            DragGesture::AnnotMove {
                pre_snapshot,
                moved,
                ctrl_duplicate_from,
                duplicated_yet,
                ..
            } => {
                if !moved {
                    if let Some(clicked_an) = ctrl_duplicate_from {
                        self.toggle_select_annotation(&clicked_an, true);
                    }
                    return None;
                }
                if self.project != pre_snapshot {
                    let fl = self.active_floor_id.clone();
                    self.commit_snapshot(pre_snapshot, fl.clone(), fl);
                    if duplicated_yet {
                        return Some(Toast::success(if self.selected_annotations.len() > 1 {
                            "Duplicated annotations"
                        } else {
                            "Duplicated annotation"
                        }));
                    }
                }
                None
            }
            DragGesture::Draw { .. } => None,
            DragGesture::Marquee {
                start,
                current,
                additive,
                dragged,
            } => {
                if dragged {
                    let rect = BBox::from_points(start, current);
                    // Directional box selection:
                    // Left -> Right = Window (must be 100% contained inside the box)
                    // Right -> Left = Crossing (any overlapping / touching portion selects the room)
                    // Annotations are excluded from box select; Ctrl+marquee preserves any
                    // already-selected annotations.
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
                    if !additive {
                        self.selected_annotations.clear();
                    }
                    self.selection = newly_selected;
                }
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
        self.glue_drag_warning = None;
        self.free_draw_snap_override = None;
        match gesture {
            DragGesture::Move { pre_snapshot, .. }
            | DragGesture::Resize { pre_snapshot, .. }
            | DragGesture::GlueWallDrag { pre_snapshot, .. }
            | DragGesture::Rotate { pre_snapshot, .. }
            | DragGesture::MoveRoomLabel { pre_snapshot, .. }
            | DragGesture::AnnotMove { pre_snapshot, .. }
            | DragGesture::AnnotHandleDrag { pre_snapshot, .. } => {
                self.project = pre_snapshot;
                self.prune_stale_selection();
            }
            DragGesture::Draw { .. }
            | DragGesture::Marquee { .. }
            | DragGesture::Pan { .. }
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
        self.cancel_rotate_tool();
        self.cancel_media_placement();
        self.cancel_media_scale();
        self.free_draw_draft = None;
        self.free_draw_snap_override = None;
        self.annot_line_draft = None;
        self.pending_glue_wall = None;
        self.hovered_glue_seam = None;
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
        self.cancel_rotate_tool();
        self.cancel_media_placement();
        self.cancel_media_scale();
        self.free_draw_draft = None;
        self.free_draw_snap_override = None;
        self.annot_line_draft = None;
        self.pending_glue_wall = None;
        self.hovered_glue_seam = None;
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

    /// Labels of footprints whose ONLY remaining occupied presence lives on `floor_id` while at
    /// least one `OpenToBelow` opening remains on another floor (Edge Case 19 warning check).
    pub fn deleting_floor_orphans_openings(&self, floor_id: &str) -> Vec<String> {
        let Some(target) = self.project.floor(floor_id) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for pr in &target.rooms {
            if pr.role != PresenceRole::Occupied || !seen.insert(pr.fp_id.clone()) {
                continue;
            }
            let mut other_occ = 0usize;
            let mut other_open = 0usize;
            for fl in &self.project.floors {
                if fl.id == floor_id {
                    continue;
                }
                for r in &fl.rooms {
                    if r.fp_id == pr.fp_id {
                        match r.role {
                            PresenceRole::Occupied => other_occ += 1,
                            PresenceRole::OpenToBelow => other_open += 1,
                        }
                    }
                }
            }
            if other_occ == 0 && other_open > 0 {
                let lbl = self
                    .project
                    .footprint(&pr.fp_id)
                    .map(|f| f.label.clone())
                    .unwrap_or_else(|| "Room".into());
                out.push(lbl);
            }
        }
        out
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
        let orphaned = self.deleting_floor_orphans_openings(floor_id);
        self.cancel_gesture();
        self.cancel_rotate_tool();
        self.cancel_media_placement();
        self.cancel_media_scale();
        self.pending_glue_wall = None;
        self.hovered_glue_seam = None;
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
        self.project.prune_invalid_glues();
        self.refresh_all_floors_auto_vertex_locks();

        let next_idx = idx.saturating_sub(1).min(self.project.floors.len() - 1);
        let after_fl = self.project.floors[next_idx].id.clone();
        self.active_floor_id = after_fl.clone();
        self.selection.clear();
        self.selected_annotations.clear();
        self.live_drift = None;
        self.commit_snapshot(before, before_fl, after_fl);
        if !orphaned.is_empty() {
            Ok(Toast::warning(format!(
                "Deleted {removed_name} — opening(s) for {} no longer have an occupied room below",
                orphaned.join(", ")
            )))
        } else {
            Ok(Toast::info(format!("Deleted {removed_name}")))
        }
    }

    // -------------------------------------------------------------------------
    // Room editing, keyboard nudge, duplicate, annotations, area lock
    // -------------------------------------------------------------------------

    pub fn nudge_selection(&mut self, dx: f64, dy: f64) {
        let fp_ids = self.selected_footprint_ids();
        let annot_ids = self.selected_annotations.clone();
        if fp_ids.is_empty() && annot_ids.is_empty() {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();

        if !fp_ids.is_empty() {
            let cluster_ids = self.glued_room_cluster(&fp_ids);
            for id in &cluster_ids {
                if let Some(fp) = self.project.footprint_mut(id) {
                    fp.geometry = fp.geometry.translate(dx, dy);
                }
            }
        }
        if !annot_ids.is_empty()
            && let Some(floor) = self.project.floor_mut(&fl)
        {
            for an in &mut floor.annotations {
                if annot_ids.iter().any(|id| id == &an.id) {
                    an.translate(dx, dy);
                }
            }
        }
        if !fp_ids.is_empty() {
            self.refresh_all_floors_auto_vertex_locks();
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
        // Edge Case 19: preserve PresenceRole (never silently convert an opening into occupied area!)
        let role = anchor_pr.role;
        let new_pr = Presence::new(&new_fp_id, role);
        let new_pr_id = new_pr.id.clone();

        self.project.footprints.push(copy_fp);
        if let Some(floor) = self.project.floor_mut(&fl) {
            floor.rooms.push(new_pr);
        }
        // Edge Case 12: refresh automatic locks identically to Paste while preserving manual locks!
        self.refresh_all_floors_auto_vertex_locks();
        self.selection = vec![new_pr_id];
        self.commit_snapshot(before, fl.clone(), fl);
        if role == PresenceRole::OpenToBelow {
            Some(Toast::warning(
                "Duplicated standalone opening (not linked to an occupied floor)",
            ))
        } else {
            Some(Toast::success("Room duplicated"))
        }
    }

    // -------------------------------------------------------------------------
    // Copy & Paste (ghost outline following cursor, bottom-left anchor)
    // -------------------------------------------------------------------------

    /// Copy selected room(s), selected annotation(s), or a mixed selection of BOTH onto the clipboard.
    pub fn copy_selection(&mut self) -> Option<Toast> {
        let floor = self.active_floor()?.clone();

        let mut room_items: Vec<(Footprint, PresenceRole)> = Vec::new();
        let mut fp_index: HashMap<String, usize> = HashMap::new();
        let mut acc_bb: Option<BBox> = None;

        for pr_id in &self.selection {
            if let Some(pr) = floor.rooms.iter().find(|r| &r.id == pr_id)
                && let Some(fp) = self.project.footprint(&pr.fp_id)
                && !fp_index.contains_key(&fp.id)
            {
                let idx = room_items.len();
                fp_index.insert(fp.id.clone(), idx);
                let bb = fp.geometry.bbox();
                acc_bb = Some(match acc_bb {
                    None => bb,
                    Some(prev) => prev.union(bb),
                });
                room_items.push((fp.clone(), pr.role));
            }
        }

        let mut internal_glues = Vec::new();
        if !room_items.is_empty() {
            for g in &self.project.glues {
                if let (Some(&ia), Some(&ib)) =
                    (fp_index.get(&g.a.fp_id), fp_index.get(&g.b.fp_id))
                {
                    internal_glues.push((ia, g.a.edge_index, ib, g.b.edge_index));
                }
            }
        }

        let mut annot_items: Vec<Annotation> = Vec::new();
        for an_id in &self.selected_annotations {
            if let Some(an) = floor.annotations.iter().find(|a| &a.id == an_id) {
                let mut cloned = an.clone();
                if let AnnotationKind::Text {
                    has_leader: true,
                    leader_tip,
                    leader_attach,
                    ..
                } = &mut cloned.kind
                    && let Some(att) = leader_attach.as_ref()
                    && !fp_index.contains_key(&att.fp_id)
                {
                    let tip = an.resolved_leader_tip(&self.project, &self.active_floor_id);
                    *leader_tip = tip;
                    *leader_attach = None;
                }
                let bb = cloned.bbox_in_project(&self.project, &self.active_floor_id);
                acc_bb = Some(match acc_bb {
                    None => bb,
                    Some(prev) => prev.union(bb),
                });
                annot_items.push(cloned);
            }
        }

        let bbox = acc_bb.unwrap_or(BBox {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        });

        match (room_items.is_empty(), annot_items.is_empty()) {
            (true, true) => None,
            (false, false) => {
                let rc = room_items.len();
                let ac = annot_items.len();
                self.clipboard = Some(ClipboardContent::Mixed {
                    rooms: room_items,
                    internal_glues,
                    annotations: annot_items,
                    bbox,
                });
                Some(Toast::info(format!(
                    "Copied {rc} room(s) & {ac} annotation(s) (Ctrl+V to paste)"
                )))
            }
            (false, true) => {
                let count = room_items.len();
                self.clipboard = Some(ClipboardContent::Rooms {
                    items: room_items,
                    internal_glues,
                    bbox,
                });
                Some(Toast::info(if count == 1 {
                    "Copied 1 room (Ctrl+V to paste)".into()
                } else {
                    format!("Copied {count} rooms (Ctrl+V to paste)")
                }))
            }
            (true, false) => {
                let count = annot_items.len();
                self.clipboard = Some(ClipboardContent::Annotations {
                    items: annot_items,
                    bbox,
                });
                Some(Toast::info(if count == 1 {
                    "Copied 1 annotation (Ctrl+V to paste)".into()
                } else {
                    format!("Copied {count} annotations (Ctrl+V to paste)")
                }))
            }
        }
    }

    /// Enter interactive ghost paste mode where the bottom-left corner of the copied
    /// bounding box tracks the cursor until left-click (or Esc to cancel).
    pub fn begin_paste(&mut self, settings: &AppSettings) -> Option<Toast> {
        let clip_bbox = self.clipboard.as_ref()?.bbox();
        self.cancel_gesture();
        self.cancel_rotate_tool();
        self.cancel_media_placement();
        self.cancel_media_scale();
        self.free_draw_draft = None;
        self.free_draw_snap_override = None;
        self.annot_line_draft = None;
        self.exit_poly_vertex_edit();
        self.pending_text_placement = None;
        self.pending_glue_wall = None;
        self.tool = Tool::Select;

        let initial_world = self.cursor_world.unwrap_or_else(|| {
            if let Some((cw, ch)) = self.canvas_size {
                self.viewport().s2w(cw * 0.5, ch * 0.5)
            } else {
                Vec2::new(clip_bbox.x + 1.0, clip_bbox.max_y() + 1.0)
            }
        });
        self.paste_preview = Some(PastePreview {
            anchor: initial_world,
        });
        self.update_paste_preview(initial_world, settings);
        None
    }

    pub fn cancel_paste(&mut self) -> bool {
        if self.paste_preview.take().is_some() {
            self.active_snaps.clear();
            return true;
        }
        false
    }

    /// Update the live paste ghost anchor from the raw cursor world point.
    /// Snaps ONLY the bottom-left bounding-box anchor point (cursor) when pasting rooms;
    /// strictly NO snapping when pasting annotations!
    pub fn update_paste_preview(&mut self, world: Vec2, settings: &AppSettings) {
        let Some(ref clip) = self.clipboard else {
            self.paste_preview = None;
            self.active_snaps.clear();
            return;
        };
        let is_rooms = clip.is_rooms();
        let anchor = if is_rooms && settings.snap && !self.alt_held {
            use crate::geometry::SnapProvider;
            let mut snap_ctx = self.build_snap_ctx(&[], true, settings);
            let pt = snap_ctx.snap_point(world);
            self.active_snaps = snap_ctx.take_hits();
            pt
        } else {
            self.active_snaps.clear();
            world
        };
        self.paste_preview = Some(PastePreview { anchor });
    }

    /// Place the clipboard contents at the current paste preview anchor in one undoable step.
    pub fn commit_paste(&mut self) -> Option<Toast> {
        let preview = self.paste_preview.take()?;
        self.active_snaps.clear();
        let clip = self.clipboard.clone()?;
        let before = self.project.clone();
        let fl_id = self.active_floor_id.clone();

        match clip {
            ClipboardContent::Rooms {
                items,
                internal_glues,
                bbox,
            } => {
                // Bottom-left corner of bbox = (bbox.x, bbox.max_y()) maps directly to `preview.anchor`!
                let dx = preview.anchor.x - bbox.x;
                let dy = preview.anchor.y - bbox.max_y();
                let mut new_fp_ids = Vec::with_capacity(items.len());
                let mut new_pr_ids = Vec::with_capacity(items.len());
                let mut any_opening = false;
                for (orig_fp, role) in items {
                    if role == PresenceRole::OpenToBelow {
                        any_opening = true;
                    }
                    let mut fp = orig_fp;
                    fp.id = new_id("fp");
                    fp.geometry = fp.geometry.translate(dx, dy);
                    let fp_id = fp.id.clone();
                    let pr = Presence::new(&fp_id, role);
                    let pr_id = pr.id.clone();
                    self.project.footprints.push(fp);
                    if let Some(floor) = self.project.floor_mut(&fl_id) {
                        floor.rooms.push(pr);
                    }
                    new_fp_ids.push(fp_id);
                    new_pr_ids.push(pr_id);
                }
                for (ia, ea, ib, eb) in internal_glues {
                    if let (Some(fa), Some(fb)) = (new_fp_ids.get(ia), new_fp_ids.get(ib)) {
                        self.project.glues.push(WallGlue::new(
                            WallRef {
                                fp_id: fa.clone(),
                                edge_index: ea,
                            },
                            WallRef {
                                fp_id: fb.clone(),
                                edge_index: eb,
                            },
                        ));
                    }
                }
                self.refresh_all_floors_auto_vertex_locks();
                let count = new_pr_ids.len();
                self.selected_annotations.clear();
                self.selection = new_pr_ids;
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                if any_opening {
                    Some(Toast::warning(if count == 1 {
                        "Pasted standalone opening (not linked to an occupied floor)".into()
                    } else {
                        format!("Pasted {count} items (includes standalone opening not linked below)")
                    }))
                } else {
                    Some(Toast::success(if count == 1 {
                        "Pasted 1 room".into()
                    } else {
                        format!("Pasted {count} rooms")
                    }))
                }
            }
            ClipboardContent::Annotations { items, bbox } => {
                let dx = preview.anchor.x - bbox.x;
                let dy = preview.anchor.y - bbox.max_y();
                let mut new_ids = Vec::with_capacity(items.len());
                for orig_an in items {
                    let mut an = orig_an;
                    an.id = new_id("an");
                    an.translate(dx, dy);
                    let id = an.id.clone();
                    if let Some(floor) = self.project.floor_mut(&fl_id) {
                        floor.annotations.push(an);
                    }
                    new_ids.push(id);
                }
                let count = new_ids.len();
                self.selection.clear();
                self.selected_annotations = new_ids;
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                Some(Toast::success(if count == 1 {
                    "Pasted 1 annotation".into()
                } else {
                    format!("Pasted {count} annotations")
                }))
            }
            ClipboardContent::Mixed {
                rooms,
                internal_glues,
                annotations,
                bbox,
            } => {
                let dx = preview.anchor.x - bbox.x;
                let dy = preview.anchor.y - bbox.max_y();
                let mut new_fp_ids = Vec::with_capacity(rooms.len());
                let mut new_pr_ids = Vec::with_capacity(rooms.len());
                let mut old_to_new_fp: HashMap<String, String> = HashMap::new();
                for (orig_fp, role) in rooms {
                    let old_id = orig_fp.id.clone();
                    let mut fp = orig_fp;
                    fp.id = new_id("fp");
                    fp.geometry = fp.geometry.translate(dx, dy);
                    let fp_id = fp.id.clone();
                    old_to_new_fp.insert(old_id, fp_id.clone());
                    let pr = Presence::new(&fp_id, role);
                    let pr_id = pr.id.clone();
                    self.project.footprints.push(fp);
                    if let Some(floor) = self.project.floor_mut(&fl_id) {
                        floor.rooms.push(pr);
                    }
                    new_fp_ids.push(fp_id);
                    new_pr_ids.push(pr_id);
                }
                for (ia, ea, ib, eb) in internal_glues {
                    if let (Some(fa), Some(fb)) = (new_fp_ids.get(ia), new_fp_ids.get(ib)) {
                        self.project.glues.push(WallGlue::new(
                            WallRef {
                                fp_id: fa.clone(),
                                edge_index: ea,
                            },
                            WallRef {
                                fp_id: fb.clone(),
                                edge_index: eb,
                            },
                        ));
                    }
                }
                let mut new_an_ids = Vec::with_capacity(annotations.len());
                for orig_an in annotations {
                    let mut an = orig_an;
                    an.id = new_id("an");
                    if let AnnotationKind::Text {
                        has_leader: true,
                        leader_attach: Some(att),
                        ..
                    } = &mut an.kind
                        && let Some(mapped) = old_to_new_fp.get(&att.fp_id)
                    {
                        att.fp_id = mapped.clone();
                    }
                    an.translate(dx, dy);
                    let id = an.id.clone();
                    if let Some(floor) = self.project.floor_mut(&fl_id) {
                        floor.annotations.push(an);
                    }
                    new_an_ids.push(id);
                }
                self.refresh_all_floors_auto_vertex_locks();
                let rc = new_pr_ids.len();
                let ac = new_an_ids.len();
                self.selection = new_pr_ids;
                self.selected_annotations = new_an_ids;
                self.commit_snapshot(before, fl_id.clone(), fl_id);
                Some(Toast::success(format!(
                    "Pasted {rc} room(s) & {ac} annotation(s)"
                )))
            }
        }
    }

    /// Reset a room's custom label/dims/area position back to automatic centering.
    pub fn reset_room_label_position(&mut self, fp_id: &str) -> bool {
        let has_offset = self
            .project
            .footprint(fp_id)
            .is_some_and(|f| f.label_offset.is_some());
        if !has_offset {
            return false;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(fp) = self.project.footprint_mut(fp_id) {
            fp.label_offset = None;
        }
        self.commit_snapshot(before, fl.clone(), fl);
        true
    }

    /// Collapse any intermediate undo snapshots recorded since `(before_project, before_floor_id, prev_undo_len)`
    /// into ONE single clean undo step (used by the Properties panel's Apply button / mouse-exit batch commit).
    pub fn collapse_history_since(
        &mut self,
        before_project: Project,
        before_floor_id: String,
        prev_undo_len: usize,
    ) {
        if self.project == before_project {
            return;
        }
        self.history.truncate_undo(prev_undo_len);
        let after_fl = self.active_floor_id.clone();
        self.commit_snapshot(before_project, before_floor_id, after_fl);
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
        if fp.area_lock == lock {
            return None;
        }
        let is_poly_or_tri = matches!(
            fp.geometry,
            ShapeGeometry::Poly { .. } | ShapeGeometry::Tri { .. }
        );
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(fp) = self.project.footprint_mut(fp_id) {
            fp.area_lock = lock;
            if lock {
                fp.area_target = Some(fp.geometry.area());
                if is_poly_or_tri {
                    fp.ensure_vertex_locks_len();
                }
            } else {
                fp.area_target = None;
            }
        }
        self.live_drift = None;
        self.commit_snapshot(before, fl.clone(), fl);
        if lock && !self.lock_explained_once {
            self.lock_explained_once = true;
            return Some(Toast::info(if is_poly_or_tri {
                "Footprint locked: edit vertices and click lock icons to constrain how the solver preserves area"
            } else {
                "Footprint locked: dragging one dimension automatically compensates the other to keep area exact"
            }));
        }
        None
    }

    pub fn set_area_target(&mut self, fp_id: &str, target_sqm: f64) -> Result<Option<Toast>, String> {
        self.set_area_target_with_fallback(
            fp_id,
            target_sqm,
            ALLOW_GLUED_WALL_ORTHO_FALLBACK_ON_AREA_TARGET,
        )
    }

    /// Set a room's numeric target area (m²) with glue awareness:
    /// - Pass 1 ALWAYS adjusts ONLY free (unglued) walls so glued walls never move orthogonally.
    /// - Pass 2 (only when `allow_glued_wall_fallback` is `true` and Pass 1 cannot reach exact
    ///   target area) moves a single glued wall + its coupled glued partners orthogonally as a
    ///   last resort, preferring walls whose partners are not area-locked and smallest shift.
    pub fn set_area_target_with_fallback(
        &mut self,
        fp_id: &str,
        target_sqm: f64,
        allow_glued_wall_fallback: bool,
    ) -> Result<Option<Toast>, String> {
        if !target_sqm.is_finite() || target_sqm <= 0.0 {
            return Err("Area must be a positive number".into());
        }
        let Some(fp) = self.project.footprint(fp_id).cloned() else {
            return Err("Room not found".into());
        };
        let frozen_edges = self.frozen_edges_mask(fp_id, &[]);
        let has_any_glue = self
            .project
            .glues
            .iter()
            .any(|g| g.a.fp_id == fp_id || g.b.fp_id == fp_id);

        // For glued Triangles / Free-Draw polygons, intersect per-vertex locks with each glued
        // wall's direction during Pass 1 so glued walls stay collinear without orthogonal movement.
        let mut effective_locks = fp.vertex_locks.clone();
        if has_any_glue
            && matches!(
                fp.geometry,
                ShapeGeometry::Tri { .. } | ShapeGeometry::Poly { .. }
            )
            && let Some(poly) = fp.geometry.outline_polygon()
        {
            let n = poly.len();
            if effective_locks.len() < n {
                effective_locks.resize(n, VertexLock::Unlocked);
            }
            for e_idx in 0..n {
                let is_glued = self.project.glues.iter().any(|g| {
                    (g.a.fp_id == fp_id && g.a.edge_index == e_idx)
                        || (g.b.fp_id == fp_id && g.b.edge_index == e_idx)
                });
                if !is_glued {
                    continue;
                }
                let a = poly[e_idx];
                let b = poly[(e_idx + 1) % n];
                let Some(edge_lock) = VertexLock::from_edge_auto(a, b) else {
                    continue;
                };
                let Some(eu) = edge_lock.axis_unit() else {
                    continue;
                };
                for vi in [e_idx, (e_idx + 1) % n] {
                    effective_locks[vi] = match effective_locks[vi] {
                        VertexLock::Unlocked => edge_lock,
                        VertexLock::Fixed => VertexLock::Fixed,
                        other => {
                            if other
                                .axis_unit()
                                .is_some_and(|ou| (ou.x * eu.y - ou.y * eu.x).abs() <= 1e-3)
                            {
                                other
                            } else {
                                VertexLock::Fixed
                            }
                        }
                    };
                }
            }
        }

        // Pass 1: Adjust ONLY free (unglued) walls — zero orthogonal movement of glued walls!
        let mut pass1_clamped: Option<ShapeGeometry> = None;
        let pass1_err: Option<String> = match fp.geometry.scale_to_area_respecting_glues(
            target_sqm,
            &effective_locks,
            frozen_edges,
        ) {
            Ok((new_geom, exact)) => {
                let mut proposed = HashMap::new();
                proposed.insert(fp_id.to_string(), new_geom.clone());
                match self.verify_glues_intact(&self.project, &proposed, fp_id, true, &fp.label) {
                    Ok(()) if exact || !has_any_glue => {
                        let before = self.project.clone();
                        let fl = self.active_floor_id.clone();
                        if let Some(m) = self.project.footprint_mut(fp_id) {
                            m.geometry = new_geom;
                            m.area_lock = true;
                            m.area_target = Some(target_sqm);
                        }
                        self.refresh_all_floors_auto_vertex_locks();
                        self.live_drift = if exact {
                            None
                        } else {
                            self.project.footprint(fp_id).map(|f| f.geometry.area())
                        };
                        self.commit_snapshot(before, fl.clone(), fl);
                        return if !exact {
                            Ok(Some(Toast::warning(
                                "Minimum dimension limit reached — area cannot shrink further without unlocking",
                            )))
                        } else {
                            Ok(None)
                        };
                    }
                    Ok(()) => {
                        pass1_clamped = Some(new_geom);
                        None
                    }
                    Err(msg) => Some(msg),
                }
            }
            Err(e) => {
                if !has_any_glue {
                    return Err(e);
                }
                Some(e)
            }
        };

        // Pass 2 (Last Resort): Move a single glued wall + coupled glued partners orthogonally
        // when free walls alone cannot achieve `target_sqm`, gated by `allow_glued_wall_fallback`.
        // For `Poly`/`Tri` rooms (Edge Case 3): MANUALLY set vertex locks 100% stay locked,
        // while AUTOMATICALLY set vertex locks may be overwritten to push glued walls cleanly!
        if has_any_glue && allow_glued_wall_fallback {
            let edge_count = match &fp.geometry {
                ShapeGeometry::Rect { .. } => 4,
                ShapeGeometry::L { .. } => 6,
                ShapeGeometry::Tri { .. } => 3,
                ShapeGeometry::Poly { pts } => pts.len(),
                ShapeGeometry::Circle { .. } => 0,
            };
            if edge_count > 0 {
                // Try from `pass1_clamped` first (maximizes free-wall absorption so glued walls move
                // the smallest possible amount), then from original `fp.geometry` if needed.
                let mut bases: Vec<ShapeGeometry> = Vec::with_capacity(2);
                if let Some(ref p1) = pass1_clamped
                    && *p1 != fp.geometry
                {
                    bases.push(p1.clone());
                }
                bases.push(fp.geometry.clone());

                for base_geom in &bases {
                    let mut best: Option<(bool, f64, HashMap<String, ShapeGeometry>)> = None;
                    for e_idx in 0..edge_count {
                        let start_w = WallRef {
                            fp_id: fp_id.to_string(),
                            edge_index: e_idx,
                        };
                        let comp = self.glued_wall_plane_component(&start_w);
                        if comp.len() <= 1 {
                            continue;
                        }
                        let cand_opt = match base_geom {
                            ShapeGeometry::Rect { .. } | ShapeGeometry::L { .. } => {
                                solve_single_wall_to_area(base_geom, e_idx, target_sqm)
                            }
                            ShapeGeometry::Poly { .. } | ShapeGeometry::Tri { .. } => {
                                solve_poly_or_tri_single_wall_to_area(
                                    base_geom,
                                    e_idx,
                                    target_sqm,
                                    &fp.vertex_locks,
                                    &fp.vertex_locks_manual,
                                )
                            }
                            ShapeGeometry::Circle { .. } => None,
                        };
                        let Some((cand_geom, plane_pt, disp)) = cand_opt else {
                            continue;
                        };
                        let mut solved = HashMap::new();
                        solved.insert(fp_id.to_string(), cand_geom);
                        if self
                            .solve_coupled_wall_plane(
                                &self.project,
                                &comp,
                                plane_pt,
                                Some(fp_id),
                                &mut solved,
                            )
                            .is_err()
                        {
                            continue;
                        }
                        if self
                            .verify_glues_intact(&self.project, &solved, fp_id, true, &fp.label)
                            .is_err()
                        {
                            continue;
                        }
                        let has_locked_partner = comp.iter().any(|w| {
                            w.fp_id != fp_id
                                && self
                                    .project
                                    .footprint(&w.fp_id)
                                    .is_some_and(|p| p.area_lock)
                        });
                        let better = match &best {
                            None => true,
                            Some((b_locked, b_disp, _)) => {
                                (!has_locked_partner && *b_locked)
                                    || (has_locked_partner == *b_locked && disp < *b_disp)
                            }
                        };
                        if better {
                            best = Some((has_locked_partner, disp, solved));
                        }
                    }

                    if let Some((_, _, solved)) = best {
                        let before = self.project.clone();
                        let fl = self.active_floor_id.clone();
                        for (id, g) in solved {
                            if let Some(m) = self.project.footprint_mut(&id) {
                                m.geometry = g;
                                if id == fp_id {
                                    m.area_lock = true;
                                    m.area_target = Some(target_sqm);
                                }
                            }
                        }
                        self.refresh_all_floors_auto_vertex_locks();
                        self.live_drift = None;
                        self.commit_snapshot(before, fl.clone(), fl);
                        return Ok(Some(Toast::info(
                            "Adjusted glued wall to reach target area",
                        )));
                    }
                }
            }
        }

        if let Some(msg) = pass1_err {
            Err(format!("{msg} — unglue walls first"))
        } else if !allow_glued_wall_fallback {
            Err("Cannot reach target area using free walls alone (glued-wall fallback disabled)".into())
        } else {
            Err(
                "Cannot reach target area without breaking glued walls — unglue a wall or unlock adjacent rooms"
                    .into(),
            )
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
                let orig_v = v;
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
                    let effective_locks = self.effective_vertex_locks_with_stationary_glues(
                        fp_id,
                        &fp.geometry,
                        &fp.vertex_locks,
                        &[],
                    );
                    let mut proposed = orig_v.to_vec();
                    proposed[index] = target_pt;
                    let mut fm = [false; 3];
                    fm[index] = true;
                    let sol = solve_polygon_area_lock(
                        &orig_v,
                        &proposed,
                        &fm,
                        &effective_locks,
                        target_area,
                        0.05,
                    );
                    if !sol.exact || sol.pts.len() != 3 {
                        return Err(sol
                            .failure_reason
                            .unwrap_or_else(|| "Cannot maintain locked area with current vertex locks".into()));
                    }
                    v = [sol.pts[0], sol.pts[1], sol.pts[2]];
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

        let mut proposed = HashMap::new();
        proposed.insert(fp_id.to_string(), new_geom.clone());
        if let Err(msg) =
            self.verify_glues_intact(&self.project, &proposed, fp_id, locked, &fp.label)
        {
            return Err(format!("{msg} — unglue walls first"));
        }

        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(m) = self.project.footprint_mut(fp_id) {
            m.geometry = new_geom;
        }
        self.refresh_all_floors_auto_vertex_locks();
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
        self.refresh_all_floors_auto_vertex_locks();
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
        self.refresh_all_floors_auto_vertex_locks();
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
        // Edge Case 1: prune all glues referencing the deleted footprint so project stays valid & saveable!
        self.project.prune_invalid_glues();
        self.refresh_all_floors_auto_vertex_locks();
        self.prune_stale_selection();
        self.live_drift = None;
        self.commit_snapshot(before, fl.clone(), fl);
        Some(Toast::info(format!("Deleted '{label}' everywhere")))
    }

    /// Bulk delete (Delete/Backspace key): deletes selected room(s), selected annotation(s),
    /// or BOTH together in one atomic undoable step when mixed-selected!
    pub fn delete_selected(&mut self) -> Option<Toast> {
        if self.selection.is_empty() && !self.selected_annotations.is_empty() {
            return self.delete_selected_annotation();
        }
        if self.selection.is_empty() {
            return None;
        }
        let sel_set: HashSet<String> = self.selection.iter().cloned().collect();
        let an_set: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let affected_fps: Vec<String> = self.selected_footprint_ids();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();

        let (removed_rooms, removed_annots) = if let Some(floor) = self.project.floor_mut(&fl) {
            let r_before = floor.rooms.len();
            floor.rooms.retain(|r| !sel_set.contains(&r.id));
            let a_before = floor.annotations.len();
            if !an_set.is_empty() {
                floor.annotations.retain(|a| !an_set.contains(&a.id));
            }
            (r_before - floor.rooms.len(), a_before - floor.annotations.len())
        } else {
            (0, 0)
        };
        if removed_rooms == 0 && removed_annots == 0 {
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

        self.project.prune_invalid_glues();
        self.refresh_all_floors_auto_vertex_locks();
        self.selection.clear();
        self.selected_annotations.clear();
        self.live_drift = None;
        self.commit_snapshot(before, fl.clone(), fl);

        if orphaned_any {
            Some(Toast::warning(format!(
                "Removed {removed_rooms} room(s) — some openings on other floors now lack an occupied room below"
            )))
        } else if removed_rooms > 0 && removed_annots > 0 {
            Some(Toast::info(format!(
                "Removed {removed_rooms} room(s) & {removed_annots} annotation(s)"
            )))
        } else if removed_rooms == 1 {
            Some(Toast::info("Room removed"))
        } else {
            Some(Toast::info(format!("Removed {removed_rooms} rooms")))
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
        let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
        let trimmed = normalized.trim_end_matches('\n');
        if trimmed.trim().is_empty() {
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
                leader_gap: self.annot_config.text_leader_gap,
                leader_text_attach: self.annot_config.text_leader_text_attach,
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
        let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
        let trimmed = normalized.trim_end_matches('\n');
        if trimmed.trim().is_empty() {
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

    pub fn set_selected_annotations_text_leader_gap(&mut self, gap_px: f64) {
        if self.selected_annotations.is_empty() || !gap_px.is_finite() {
            return;
        }
        let clamped = gap_px.clamp(0.0, 200.0);
        let ids: HashSet<String> = self.selected_annotations.iter().cloned().collect();
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            for an in &mut floor.annotations {
                if ids.contains(&an.id)
                    && let AnnotationKind::Text { leader_gap, .. } = &mut an.kind
                    && (*leader_gap - clamped).abs() > 1e-4
                {
                    *leader_gap = clamped;
                    changed = true;
                }
            }
        }
        if changed {
            self.commit_snapshot(before, fl.clone(), fl);
        }
    }

    pub fn set_selected_annotations_text_leader_attach(&mut self, attach: LeaderTextAttachment) {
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
                        leader_text_attach, ..
                    } = &mut an.kind
                    && *leader_text_attach != attach
                {
                    *leader_text_attach = attach;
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
    // Imported Media (PDF / PNG / JPG) Placement, Scaling, Transparency & Order
    // -------------------------------------------------------------------------

    /// Compute viewport-scaled world dimensions `(w_m, h_m)` matching `px_w / px_h` so freshly
    /// placed imported media fills ~48% of the current visible viewport!
    fn viewport_scaled_media_size(&self, px_w: u32, px_h: u32) -> (f64, f64) {
        let aspect = (f64::from(px_w.max(1)) / f64::from(px_h.max(1))).clamp(0.05, 20.0);
        let vp = self.viewport();
        let (cw, ch) = self.canvas_size.unwrap_or((920.0, 720.0));
        let vis_w_m = (cw / vp.zoom.max(1e-3)).max(2.0);
        let vis_h_m = (ch / vp.zoom.max(1e-3)).max(2.0);
        let max_w = vis_w_m * 0.48;
        let max_h = vis_h_m * 0.48;
        if max_w / aspect <= max_h {
            (max_w.max(0.5), (max_w / aspect).max(0.5))
        } else {
            ((max_h * aspect).max(0.5), max_h.max(0.5))
        }
    }

    pub fn begin_media_placement(
        &mut self,
        name: String,
        png_base64: impl Into<SharedStr>,
        px_w: u32,
        px_h: u32,
    ) {
        self.cancel_gesture();
        self.cancel_paste();
        self.cancel_rotate_tool();
        self.cancel_media_scale();
        self.free_draw_draft = None;
        self.free_draw_snap_override = None;
        self.annot_line_draft = None;
        self.exit_poly_vertex_edit();
        self.pending_text_placement = None;
        self.pending_glue_wall = None;
        self.tool = Tool::Select;

        let center = self.cursor_world.unwrap_or_else(|| {
            let (cw, ch) = self.canvas_size.unwrap_or((920.0, 720.0));
            self.viewport().s2w(cw * 0.5, ch * 0.5)
        });
        let (w_m, h_m) = self.viewport_scaled_media_size(px_w, px_h);
        self.media_place_preview = Some(MediaPlacePreview {
            name,
            png_base64: png_base64.into(),
            px_w,
            px_h,
            center_world: center,
            w_m,
            h_m,
        });
    }

    pub fn update_media_placement(&mut self, world: Vec2) {
        let Some((px_w, px_h)) = self
            .media_place_preview
            .as_ref()
            .map(|p| (p.px_w, p.px_h))
        else {
            return;
        };
        let (w_m, h_m) = self.viewport_scaled_media_size(px_w, px_h);
        if let Some(prev) = &mut self.media_place_preview {
            prev.center_world = world;
            prev.w_m = w_m;
            prev.h_m = h_m;
        }
    }

    pub fn cancel_media_placement(&mut self) -> bool {
        self.media_place_preview.take().is_some()
    }

    pub fn commit_media_placement(&mut self) -> Option<Toast> {
        let prev = self.media_place_preview.take()?;
        let before = self.project.clone();
        let fl_id = self.active_floor_id.clone();
        let label = prev.name.clone();
        let an = Annotation::new(
            "#2563EB",
            1.5,
            AnnotationKind::Media {
                name: prev.name,
                png_base64: prev.png_base64,
                px_w: prev.px_w,
                px_h: prev.px_h,
                x: prev.center_world.x - prev.w_m * 0.5,
                y: prev.center_world.y - prev.h_m * 0.5,
                w: prev.w_m,
                h: prev.h_m,
                opacity: 1.0,
                behind_rooms: false,
            },
        );
        let id = an.id.clone();
        if let Some(floor) = self.project.floor_mut(&fl_id) {
            floor.annotations.push(an);
        }
        self.select_annotation(&id);
        self.commit_snapshot(before, fl_id.clone(), fl_id);
        Some(Toast::success(format!("Placed media '{label}'")))
    }

    pub fn set_media_opacity(&mut self, annot_id: &str, opacity: f64) {
        if !opacity.is_finite() {
            return;
        }
        let clamped = opacity.clamp(0.05, 1.0);
        let unchanged = self
            .active_floor()
            .and_then(|f| f.annotations.iter().find(|a| a.id == annot_id))
            .is_some_and(|a| {
                matches!(
                    a.kind,
                    AnnotationKind::Media { opacity: o, .. } if (o - clamped).abs() < 1e-4
                )
            });
        if unchanged {
            return;
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == annot_id))
            && let AnnotationKind::Media { opacity: o, .. } = &mut an.kind
        {
            *o = clamped;
        }
        self.commit_snapshot(before, fl.clone(), fl);
    }

    /// Reorder a Media annotation across BOTH other annotations AND the room layer:
    /// - `Bottom`: behind rooms, index 0 (very back of everything)
    /// - `Top`: above rooms, last index (very front of everything)
    /// - `MoveBack`: step one slot back within band, or cross behind rooms if already first in foreground
    /// - `MoveFront`: step one slot forward within band, or cross above rooms if already last in background
    pub fn reorder_media(&mut self, annot_id: &str, action: MediaOrderAction) -> Option<Toast> {
        let fl = self.active_floor_id.clone();
        let (idx, cur_behind, len) = {
            let floor = self.project.floor(&fl)?;
            let idx = floor.annotations.iter().position(|a| a.id == annot_id)?;
            let AnnotationKind::Media { behind_rooms, .. } = floor.annotations[idx].kind else {
                return None;
            };
            (idx, behind_rooms, floor.annotations.len())
        };
        let before = self.project.clone();
        let mut changed = false;
        if let Some(floor) = self.project.floor_mut(&fl) {
            match action {
                MediaOrderAction::Bottom => {
                    if let AnnotationKind::Media { behind_rooms, .. } =
                        &mut floor.annotations[idx].kind
                        && !*behind_rooms
                    {
                        *behind_rooms = true;
                        changed = true;
                    }
                    if idx > 0 {
                        let item = floor.annotations.remove(idx);
                        floor.annotations.insert(0, item);
                        changed = true;
                    }
                }
                MediaOrderAction::Top => {
                    if let AnnotationKind::Media { behind_rooms, .. } =
                        &mut floor.annotations[idx].kind
                        && *behind_rooms
                    {
                        *behind_rooms = false;
                        changed = true;
                    }
                    if idx + 1 < len {
                        let item = floor.annotations.remove(idx);
                        floor.annotations.push(item);
                        changed = true;
                    }
                }
                MediaOrderAction::MoveBack => {
                    // Find nearest earlier annotation in the same band
                    let prev_same = (0..idx)
                        .rev()
                        .find(|&k| floor.annotations[k].is_background_media() == cur_behind);
                    if let Some(p) = prev_same {
                        let item = floor.annotations.remove(idx);
                        floor.annotations.insert(p, item);
                        changed = true;
                    } else if !cur_behind {
                        // Cross behind rooms -> place at top of the background media band!
                        let mut item = floor.annotations.remove(idx);
                        if let AnnotationKind::Media { behind_rooms, .. } = &mut item.kind {
                            *behind_rooms = true;
                        }
                        floor.annotations.push(item);
                        changed = true;
                    }
                }
                MediaOrderAction::MoveFront => {
                    let next_same = ((idx + 1)..len)
                        .find(|&k| floor.annotations[k].is_background_media() == cur_behind);
                    if let Some(n) = next_same {
                        let item = floor.annotations.remove(idx);
                        floor.annotations.insert(n, item);
                        changed = true;
                    } else if cur_behind {
                        // Cross above rooms -> place at bottom of the foreground annotations band!
                        let mut item = floor.annotations.remove(idx);
                        if let AnnotationKind::Media { behind_rooms, .. } = &mut item.kind {
                            *behind_rooms = false;
                        }
                        floor.annotations.insert(0, item);
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            return None;
        }
        self.commit_snapshot(before, fl.clone(), fl);
        let msg = match action {
            MediaOrderAction::Bottom => "Media sent to bottom (behind rooms)",
            MediaOrderAction::MoveBack => "Media moved back",
            MediaOrderAction::MoveFront => "Media moved forward",
            MediaOrderAction::Top => "Media brought to top (above rooms)",
        };
        Some(Toast::info(msg))
    }

    pub fn begin_media_scale(&mut self, annot_id: &str) -> Option<Toast> {
        let is_media = self
            .active_floor()
            .and_then(|f| f.annotations.iter().find(|a| a.id == annot_id))
            .is_some_and(|a| matches!(a.kind, AnnotationKind::Media { .. }));
        if !is_media {
            return None;
        }
        self.cancel_gesture();
        self.cancel_paste();
        self.cancel_rotate_tool();
        self.cancel_media_placement();
        self.tool = Tool::Select;
        let p = self.cursor_world.unwrap_or(Vec2::ZERO);
        self.media_scale_draft = Some(MediaScaleDraft {
            annot_id: annot_id.to_string(),
            p1: None,
            p2: None,
            preview_pt: p,
        });
        Some(Toast::info(
            "Scale Media: click 1st reference point on the media",
        ))
    }

    pub fn cancel_media_scale(&mut self) -> bool {
        self.media_scale_draft.take().is_some()
    }

    /// Apply uniform scaling to the Media annotation in `media_scale_draft` so the distance between
    /// picked points `p1` and `p2` equals `desired_meters` (anchoring `p1` in world space).
    pub fn apply_media_scale_distance(&mut self, desired_meters: f64) -> Result<Toast, String> {
        if !desired_meters.is_finite() || desired_meters <= 0.01 {
            return Err("Enter a positive distance greater than 0.01 m".into());
        }
        let Some(draft) = self.media_scale_draft.clone() else {
            return Err("No active media scale calibration".into());
        };
        let (Some(p1), Some(p2)) = (draft.p1, draft.p2) else {
            return Err("Pick both reference points on the media first".into());
        };
        let cur_dist = p1.dist(p2);
        if cur_dist <= 1e-6 {
            return Err("Reference points are too close together".into());
        }
        let factor = desired_meters / cur_dist;
        if !factor.is_finite() || factor <= 1e-4 || factor > 10_000.0 {
            return Err("Resulting media scale is out of valid range".into());
        }
        let before = self.project.clone();
        let fl = self.active_floor_id.clone();
        let mut applied = false;
        if let Some(an) = self
            .project
            .floor_mut(&fl)
            .and_then(|f| f.annotations.iter_mut().find(|a| a.id == draft.annot_id))
            && let AnnotationKind::Media { x, y, w, h, .. } = &mut an.kind
        {
            let nw = *w * factor;
            let nh = *h * factor;
            if nw < 0.05 || nh < 0.05 || !nw.is_finite() || !nh.is_finite() {
                return Err("Resulting media size is too small".into());
            }
            // Scale smoothly around P1 so P1 stays anchored in place!
            *x = p1.x + (*x - p1.x) * factor;
            *y = p1.y + (*y - p1.y) * factor;
            *w = nw;
            *h = nh;
            applied = true;
        }
        if !applied {
            return Err("Media annotation not found".into());
        }
        self.media_scale_draft = None;
        self.commit_snapshot(before, fl.clone(), fl);
        Ok(Toast::success(format!("Media scaled ({factor:.2}×)")))
    }

    // -------------------------------------------------------------------------
    // Floor-aware Undo & Redo
    // -------------------------------------------------------------------------

    pub fn undo(&mut self) -> Option<Toast> {
        // While sketching a Free-Draw room or N-click Detail Line, Ctrl+Z removes the last placed vertex!
        if self.free_draw_draft.is_some() {
            return self.free_draw_undo_vertex();
        }
        if self.annot_line_draft.is_some() {
            return self.annot_line_undo_vertex();
        }
        self.pending_custom_axis_lock = None;
        self.hovered_custom_axis_edge = None;
        self.free_draw_snap_override = None;
        self.cancel_paste();
        self.cancel_media_placement();
        self.cancel_media_scale();
        self.cancel_rotate_tool();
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
        self.annot_line_draft = None;
        self.pending_custom_axis_lock = None;
        self.hovered_custom_axis_edge = None;
        self.free_draw_snap_override = None;
        self.cancel_paste();
        self.cancel_media_placement();
        self.cancel_media_scale();
        self.cancel_rotate_tool();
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
