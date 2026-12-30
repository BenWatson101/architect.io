//! Core persisted data model: Projects, Floors, Shared Footprints, Per-Floor Presences,
//! User-Defined Categories, App Settings, Validation, and Seeded Demo Projects.

use crate::color::{normalize_hex, PAPER_HEX};
use crate::geometry::MIN_DIM;
use crate::units::{UnitSystem, MAX_GRID_STEP_M, MIN_GRID_STEP_M};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn new_id(prefix: &str) -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = now_ms();
    format!("{prefix}_{ts:x}_{seq:x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn dist(self, other: Self) -> f64 {
        let dx = other.x - self.x;
        let dy = other.y - self.y;
        (dx * dx + dy * dy).sqrt()
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl BBox {
    pub fn from_points(a: Vec2, b: Vec2) -> Self {
        let x0 = a.x.min(b.x);
        let y0 = a.y.min(b.y);
        let x1 = a.x.max(b.x);
        let y1 = a.y.max(b.y);
        Self {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    pub fn max_x(self) -> f64 {
        self.x + self.w
    }

    pub fn max_y(self) -> f64 {
        self.y + self.h
    }

    pub fn center(self) -> Vec2 {
        Vec2::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x <= other.max_x()
            && self.max_x() >= other.x
            && self.y <= other.max_y()
            && self.max_y() >= other.y
    }

    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.max_x().max(other.max_x());
        let y1 = self.max_y().max(other.max_y());
        Self {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Rect,
    Circle,
    Tri,
    L,
    Poly,
}

impl ShapeKind {
    pub fn display_name(self) -> &'static str {
        match self {
            ShapeKind::Rect => "Rectangle",
            ShapeKind::Circle => "Circle",
            ShapeKind::Tri => "Triangle",
            ShapeKind::L => "L-Room",
            ShapeKind::Poly => "Free-draw",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ShapeGeometry {
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        #[serde(default)]
        rotation: f64,
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
    },
    Tri {
        v: [Vec2; 3],
    },
    /// L-shaped room: vertical arm on the left, horizontal arm on the bottom,
    /// notch at upper right (in local unrotated coordinates). Every arm and both notch spans >= MIN_DIM.
    L {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        leg_w: f64,
        leg_h: f64,
        #[serde(default)]
        rotation: f64,
    },
    /// Arbitrary non-self-intersecting simple polygon drawn with the Free-Draw boundary sketch tool.
    Poly {
        pts: Vec<Vec2>,
    },
}

// -----------------------------------------------------------------------------
// Per-Floor Annotations (Lines/Arrows, Text, Scribble/Highlighter, Symbols)
// -----------------------------------------------------------------------------

pub const ANNOTATION_SWATCHES: &[(&str, &str)] = &[
    ("Ink", "#1B2530"),
    ("Red", "#DC2626"),
    ("Blue", "#2563EB"),
    ("Green", "#16A34A"),
    ("Amber", "#D97706"),
    ("Purple", "#7C3AED"),
    ("Teal", "#0D9488"),
    ("Yellow", "#FDE047"),
    ("Pink", "#EC4899"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrowEnd {
    #[default]
    None,
    FilledArrow,
    OpenArrow,
    Dot,
    Tick,
}

impl ArrowEnd {
    pub const ALL: &'static [ArrowEnd] = &[
        ArrowEnd::None,
        ArrowEnd::FilledArrow,
        ArrowEnd::OpenArrow,
        ArrowEnd::Dot,
        ArrowEnd::Tick,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ArrowEnd::None => "None",
            ArrowEnd::FilledArrow => "Arrow",
            ArrowEnd::OpenArrow => "Open arrow",
            ArrowEnd::Dot => "Dot",
            ArrowEnd::Tick => "Tick",
        }
    }
}

impl std::fmt::Display for ArrowEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    #[default]
    BreakArrow,
    Triangle,
    Circle,
    Square,
    Diamond,
    Star,
    Cross,
    NorthArrow,
}

impl SymbolKind {
    pub const ALL: &'static [SymbolKind] = &[
        SymbolKind::BreakArrow,
        SymbolKind::Triangle,
        SymbolKind::Circle,
        SymbolKind::Square,
        SymbolKind::Diamond,
        SymbolKind::Star,
        SymbolKind::Cross,
        SymbolKind::NorthArrow,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SymbolKind::BreakArrow => "Break arrow",
            SymbolKind::Triangle => "Triangle",
            SymbolKind::Circle => "Circle",
            SymbolKind::Square => "Square",
            SymbolKind::Diamond => "Diamond",
            SymbolKind::Star => "Star",
            SymbolKind::Cross => "Cross",
            SymbolKind::NorthArrow => "North arrow",
        }
    }

    /// True for enclosed area-bearing symbols that support an interior Fill toggle.
    pub fn is_enclosed(self) -> bool {
        matches!(
            self,
            SymbolKind::Triangle
                | SymbolKind::Circle
                | SymbolKind::Square
                | SymbolKind::Diamond
                | SymbolKind::Star
        )
    }
}

impl std::fmt::Display for SymbolKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Parametric anchor pinning a Text annotation's leader tip to a room's geometry
/// so the leader automatically follows when that room moves, rotates, resizes, or edits vertices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LeaderAnchorMode {
    Vertex { index: usize },
    Edge { index: usize, t: f64 },
    CirclePerimeter { angle_rad: f64 },
    Center,
    LocalOffset { dx: f64, dy: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeaderAttachment {
    pub fp_id: String,
    pub mode: LeaderAnchorMode,
}

impl LeaderAttachment {
    pub fn resolve(&self, project: &Project, floor_id: &str) -> Option<Vec2> {
        let floor = project.floor(floor_id)?;
        if !floor.rooms.iter().any(|r| r.fp_id == self.fp_id) {
            return None;
        }
        let fp = project.footprint(&self.fp_id)?;
        match self.mode {
            LeaderAnchorMode::Vertex { index } => {
                if let Some(poly) = fp.geometry.outline_polygon()
                    && !poly.is_empty()
                {
                    return Some(poly[index % poly.len()]);
                }
                Some(fp.geometry.center())
            }
            LeaderAnchorMode::Edge { index, t } => {
                if let Some(poly) = fp.geometry.outline_polygon()
                    && poly.len() >= 2
                {
                    let a = poly[index % poly.len()];
                    let b = poly[(index + 1) % poly.len()];
                    let tt = t.clamp(0.0, 1.0);
                    return Some(Vec2::new(a.x + (b.x - a.x) * tt, a.y + (b.y - a.y) * tt));
                }
                Some(fp.geometry.center())
            }
            LeaderAnchorMode::CirclePerimeter { angle_rad } => match fp.geometry {
                ShapeGeometry::Circle { cx, cy, r } => Some(Vec2::new(
                    cx + r * angle_rad.cos(),
                    cy + r * angle_rad.sin(),
                )),
                _ => Some(fp.geometry.center()),
            },
            LeaderAnchorMode::Center => Some(fp.geometry.center()),
            LeaderAnchorMode::LocalOffset { dx, dy } => {
                let c = fp.geometry.center();
                let rot = fp.geometry.rotation();
                let p = crate::geometry::rotate_pt(Vec2::new(c.x + dx, c.y + dy), c, rot);
                Some(p)
            }
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self.mode {
            LeaderAnchorMode::Vertex { .. } => "vertex",
            LeaderAnchorMode::Edge { t, .. } if (t - 0.5).abs() < 1e-3 => "midpoint",
            LeaderAnchorMode::Edge { .. } | LeaderAnchorMode::CirclePerimeter { .. } => "edge",
            LeaderAnchorMode::Center => "center",
            LeaderAnchorMode::LocalOffset { .. } => "room",
        }
    }
}

/// Revit-style vertical attachment point where a leader connects to a (single- or multi-line) Text Note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaderTextAttachment {
    /// Attach to the vertical middle of the first line.
    Top,
    /// Attach to the vertical middle of the entire text block (default).
    #[default]
    Middle,
    /// Attach to the vertical middle of the last line.
    Bottom,
}

impl LeaderTextAttachment {
    pub const ALL: &'static [LeaderTextAttachment] = &[
        LeaderTextAttachment::Top,
        LeaderTextAttachment::Middle,
        LeaderTextAttachment::Bottom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LeaderTextAttachment::Top => "Top line",
            LeaderTextAttachment::Middle => "Middle",
            LeaderTextAttachment::Bottom => "Bottom line",
        }
    }
}

impl std::fmt::Display for LeaderTextAttachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

pub const DEFAULT_LEADER_GAP_PX: f64 = 6.0;

fn default_leader_arrow() -> ArrowEnd {
    ArrowEnd::FilledArrow
}

fn default_leader_gap() -> f64 {
    DEFAULT_LEADER_GAP_PX
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnotationKind {
    Line {
        start: Vec2,
        end: Vec2,
        #[serde(default)]
        start_arrow: ArrowEnd,
        #[serde(default)]
        end_arrow: ArrowEnd,
        #[serde(default)]
        dashed: bool,
    },
    Text {
        pos: Vec2,
        content: String,
        #[serde(default = "default_annot_font_size")]
        font_size: f64,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        has_leader: bool,
        #[serde(default)]
        leader_tip: Option<Vec2>,
        #[serde(default = "default_leader_arrow")]
        leader_arrow: ArrowEnd,
        #[serde(default)]
        leader_attach: Option<LeaderAttachment>,
        /// Horizontal spacing (in logical px) between the text block and leader shoulder.
        #[serde(default = "default_leader_gap")]
        leader_gap: f64,
        /// Revit-style vertical leader attachment point for multiline text (Top / Middle / Bottom).
        #[serde(default)]
        leader_text_attach: LeaderTextAttachment,
    },
    Scribble {
        pts: Vec<Vec2>,
        #[serde(default)]
        highlighter: bool,
    },
    Symbol {
        symbol: SymbolKind,
        cx: f64,
        cy: f64,
        w: f64,
        h: f64,
        #[serde(default)]
        rotation: f64,
        #[serde(default)]
        filled: bool,
    },
}

fn default_annot_font_size() -> f64 {
    14.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: String,
    pub color: String,
    #[serde(default = "default_annot_stroke")]
    pub stroke_width: f64,
    pub kind: AnnotationKind,
}

fn default_annot_stroke() -> f64 {
    2.2
}

impl Annotation {
    pub fn new(color: impl Into<String>, stroke_width: f64, kind: AnnotationKind) -> Self {
        let col = color.into();
        let norm = normalize_hex(&col).unwrap_or_else(|| "#1B2530".into());
        Self {
            id: new_id("an"),
            color: norm,
            stroke_width: stroke_width.clamp(0.5, 48.0),
            kind,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match &self.kind {
            AnnotationKind::Line { .. } => "Line / Arrow",
            AnnotationKind::Text { .. } => "Text Note",
            AnnotationKind::Scribble { highlighter: true, .. } => "Highlighter",
            AnnotationKind::Scribble { highlighter: false, .. } => "Scribble",
            AnnotationKind::Symbol { symbol, .. } => symbol.label(),
        }
    }

    pub fn is_valid(&self) -> bool {
        if self.id.trim().is_empty()
            || normalize_hex(&self.color).is_none()
            || !self.stroke_width.is_finite()
            || self.stroke_width <= 0.0
        {
            return false;
        }
        match &self.kind {
            AnnotationKind::Line { start, end, .. } => start.is_finite() && end.is_finite(),
            AnnotationKind::Text {
                pos,
                font_size,
                leader_tip,
                leader_gap,
                ..
            } => {
                pos.is_finite()
                    && font_size.is_finite()
                    && *font_size >= 6.0
                    && *font_size <= 96.0
                    && leader_gap.is_finite()
                    && (0.0..=200.0).contains(leader_gap)
                    && leader_tip.is_none_or(|p| p.is_finite())
            }
            AnnotationKind::Scribble { pts, .. } => {
                !pts.is_empty() && pts.iter().all(|p| p.is_finite())
            }
            AnnotationKind::Symbol {
                cx,
                cy,
                w,
                h,
                rotation,
                ..
            } => {
                cx.is_finite()
                    && cy.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && rotation.is_finite()
                    && *w > 0.05
                    && *h > 0.05
            }
        }
    }

    /// Live world-space leader tip for a Text annotation (resolving any geometry attachment dynamically).
    pub fn resolved_leader_tip(&self, project: &Project, floor_id: &str) -> Option<Vec2> {
        let AnnotationKind::Text {
            pos,
            has_leader: true,
            leader_tip,
            leader_attach,
            ..
        } = &self.kind
        else {
            return None;
        };
        if let Some(att) = leader_attach
            && let Some(pt) = att.resolve(project, floor_id)
        {
            return Some(pt);
        }
        Some(leader_tip.unwrap_or_else(|| Vec2::new(pos.x - 1.6, pos.y + 0.9)))
    }

    pub fn bbox(&self) -> BBox {
        match &self.kind {
            AnnotationKind::Line { start, end, .. } => BBox::from_points(*start, *end),
            AnnotationKind::Text {
                pos,
                has_leader,
                leader_tip,
                ..
            } => {
                let mut bb = BBox {
                    x: pos.x - 0.5,
                    y: pos.y - 0.25,
                    w: 1.0,
                    h: 0.5,
                };
                if *has_leader
                    && let Some(tip) = leader_tip
                {
                    bb = bb.union(BBox::from_points(*pos, *tip));
                }
                bb
            }
            AnnotationKind::Scribble { pts, .. } => {
                if let Some(&first) = pts.first() {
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
                        w: (x1 - x0).max(0.1),
                        h: (y1 - y0).max(0.1),
                    }
                } else {
                    BBox { x: 0.0, y: 0.0, w: 0.1, h: 0.1 }
                }
            }
            AnnotationKind::Symbol {
                cx,
                cy,
                w,
                h,
                rotation,
                ..
            } => {
                let hw = w * 0.5;
                let hh = h * 0.5;
                let pivot = Vec2::new(*cx, *cy);
                let corners = [
                    crate::geometry::rotate_pt(Vec2::new(cx - hw, cy - hh), pivot, *rotation),
                    crate::geometry::rotate_pt(Vec2::new(cx + hw, cy - hh), pivot, *rotation),
                    crate::geometry::rotate_pt(Vec2::new(cx + hw, cy + hh), pivot, *rotation),
                    crate::geometry::rotate_pt(Vec2::new(cx - hw, cy + hh), pivot, *rotation),
                ];
                let mut x0 = corners[0].x;
                let mut x1 = corners[0].x;
                let mut y0 = corners[0].y;
                let mut y1 = corners[0].y;
                for c in &corners[1..] {
                    x0 = x0.min(c.x);
                    x1 = x1.max(c.x);
                    y0 = y0.min(c.y);
                    y1 = y1.max(c.y);
                }
                BBox {
                    x: x0,
                    y: y0,
                    w: x1 - x0,
                    h: y1 - y0,
                }
            }
        }
    }

    /// Project-aware bounding box resolving live attached text leader tips.
    pub fn bbox_in_project(&self, project: &Project, floor_id: &str) -> BBox {
        let mut bb = self.bbox();
        if let Some(tip) = self.resolved_leader_tip(project, floor_id)
            && let AnnotationKind::Text { pos, .. } = &self.kind
        {
            bb = bb.union(BBox::from_points(*pos, tip));
        }
        bb
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        match &mut self.kind {
            AnnotationKind::Line { start, end, .. } => {
                start.x += dx;
                start.y += dy;
                end.x += dx;
                end.y += dy;
            }
            AnnotationKind::Text {
                pos,
                has_leader,
                leader_tip,
                leader_attach,
                ..
            } => {
                pos.x += dx;
                pos.y += dy;
                // Keep an attached leader tip pinned to its room; move unattached tips with the text.
                if *has_leader
                    && leader_attach.is_none()
                    && let Some(tip) = leader_tip
                {
                    tip.x += dx;
                    tip.y += dy;
                }
            }
            AnnotationKind::Scribble { pts, .. } => {
                for p in pts {
                    p.x += dx;
                    p.y += dy;
                }
            }
            AnnotationKind::Symbol { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
        }
    }

    pub fn hit_test_in_project(
        &self,
        project: &Project,
        floor_id: &str,
        pt: Vec2,
        tol_world: f64,
        zoom_px_per_m: f64,
        text_scale: f64,
    ) -> bool {
        let z = zoom_px_per_m.max(1e-3);
        let sw_world = (self.stroke_width * 0.5) / z;
        match &self.kind {
            AnnotationKind::Text {
                pos,
                content,
                font_size,
                has_leader,
                leader_gap,
                leader_text_attach,
                ..
            } => {
                let eff_fs = (*font_size * text_scale).clamp(6.0, 144.0);
                let (hw_px, hh_px, _, attach_dy_px) = crate::geometry::multiline_text_metrics(
                    content,
                    eff_fs,
                    0.62,
                    *leader_text_attach,
                );
                let half_w = (hw_px / z).max(tol_world * 2.0);
                let half_h = (hh_px / z).max(tol_world * 1.4);
                if (pt.x - pos.x).abs() <= half_w + tol_world
                    && (pt.y - pos.y).abs() <= half_h + tol_world
                {
                    return true;
                }
                if *has_leader
                    && let Some(tip) = self.resolved_leader_tip(project, floor_id)
                {
                    let (start, elbow, end) = crate::geometry::compute_leader_elbow_box(
                        (pos.x, pos.y),
                        half_w,
                        half_h,
                        attach_dy_px / z,
                        (tip.x, tip.y),
                        14.0 / z,
                        leader_gap.clamp(0.0, 200.0) / z,
                    );
                    let p_start = Vec2::new(start.0, start.1);
                    let p_end = Vec2::new(end.0, end.1);
                    if let Some(el) = elbow {
                        let p_el = Vec2::new(el.0, el.1);
                        return crate::geometry::dist_to_segment(pt, p_start, p_el)
                            <= tol_world + sw_world
                            || crate::geometry::dist_to_segment(pt, p_el, p_end)
                                <= tol_world + sw_world;
                    }
                    return crate::geometry::dist_to_segment(pt, p_start, p_end)
                        <= tol_world + sw_world;
                }
                false
            }
            _ => self.hit_test(pt, tol_world, zoom_px_per_m),
        }
    }

    pub fn hit_test(&self, pt: Vec2, tol_world: f64, zoom_px_per_m: f64) -> bool {
        let z = zoom_px_per_m.max(1e-3);
        let sw_world = (self.stroke_width * 0.5) / z;
        match &self.kind {
            AnnotationKind::Line { start, end, .. } => {
                crate::geometry::dist_to_segment(pt, *start, *end) <= tol_world + sw_world
            }
            AnnotationKind::Text {
                pos,
                content,
                font_size,
                leader_text_attach,
                ..
            } => {
                let (hw_px, hh_px, _, _) = crate::geometry::multiline_text_metrics(
                    content,
                    *font_size,
                    0.62,
                    *leader_text_attach,
                );
                let half_w = (hw_px / z).max(tol_world * 2.0);
                let half_h = (hh_px / z).max(tol_world * 1.4);
                (pt.x - pos.x).abs() <= half_w + tol_world
                    && (pt.y - pos.y).abs() <= half_h + tol_world
            }
            AnnotationKind::Scribble { pts, .. } => {
                if pts.len() == 1 {
                    return pt.dist(pts[0]) <= tol_world + sw_world;
                }
                for w in pts.windows(2) {
                    if crate::geometry::dist_to_segment(pt, w[0], w[1]) <= tol_world + sw_world {
                        return true;
                    }
                }
                false
            }
            AnnotationKind::Symbol {
                cx,
                cy,
                w,
                h,
                rotation,
                ..
            } => {
                let local = crate::geometry::rotate_pt(pt, Vec2::new(*cx, *cy), -*rotation);
                (local.x - cx).abs() <= w * 0.5 + tol_world
                    && (local.y - cy).abs() <= h * 0.5 + tol_world
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PresenceRole {
    #[default]
    Occupied,
    OpenToBelow,
}

impl PresenceRole {
    pub const ALL: &'static [PresenceRole] = &[PresenceRole::Occupied, PresenceRole::OpenToBelow];

    pub fn label(self) -> &'static str {
        match self {
            PresenceRole::Occupied => "Room here",
            PresenceRole::OpenToBelow => "Opening to below",
        }
    }
}

impl std::fmt::Display for PresenceRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Floor-local reference to a shared Footprint (Option B multi-floor model).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    pub id: String,
    pub fp_id: String,
    pub role: PresenceRole,
}

impl Presence {
    pub fn new(fp_id: impl Into<String>, role: PresenceRole) -> Self {
        Self {
            id: new_id("pr"),
            fp_id: fp_id.into(),
            role,
        }
    }
}

/// User-defined room semantic category (project-scoped).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub hex: Option<String>,
}

impl Category {
    pub fn new(name: impl Into<String>, hex: Option<&str>) -> Self {
        Self {
            id: new_id("cat"),
            name: name.into(),
            hex: hex.and_then(normalize_hex),
        }
    }
}

/// Canonical single room footprint shared across every floor that hosts a Presence of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Footprint {
    pub id: String,
    pub label: String,
    pub geometry: ShapeGeometry,
    pub category_id: Option<String>,
    pub fill: Option<String>,
    pub area_lock: bool,
    pub area_target: Option<f64>,
    pub show_label: bool,
    pub show_dims: bool,
    #[serde(default = "default_true")]
    pub show_area: bool,
    /// Optional user-dragged offset for the room's label/dims/area block in local unrotated
    /// coordinates relative to `geometry.center()` (`None` = automatic placement).
    #[serde(default)]
    pub label_offset: Option<Vec2>,
}

impl Footprint {
    pub fn new(label: impl Into<String>, geometry: ShapeGeometry) -> Self {
        Self {
            id: new_id("fp"),
            label: label.into(),
            geometry,
            category_id: None,
            fill: None,
            area_lock: false,
            area_target: None,
            show_label: true,
            show_dims: true,
            show_area: true,
            label_offset: None,
        }
    }

    /// World-space anchor point for this room's label, dimensions, and area block.
    /// Uses the user's custom `label_offset` (strictly clamped inside the room) when set,
    /// or `geometry.center()` when automatic.
    pub fn label_anchor(&self) -> Vec2 {
        let auto_c = self.geometry.center();
        let Some(off) = self.label_offset else {
            return auto_c;
        };
        if !off.is_finite() {
            return auto_c;
        }
        let rot = self.geometry.rotation();
        let world_cand = crate::geometry::rotate_pt(
            Vec2::new(auto_c.x + off.x, auto_c.y + off.y),
            auto_c,
            rot,
        );
        self.geometry.clamp_point_inside(world_cand)
    }
}

/// Floor containing a back-to-front ordered list of room Presences and per-floor Annotations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Floor {
    pub id: String,
    pub name: String,
    pub rooms: Vec<Presence>,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

/// Identifies a specific straight wall/edge on a non-circle Footprint.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WallRef {
    pub fp_id: String,
    pub edge_index: usize,
}

/// Revit-style locked shared wall constraint binding two collinear straight room edges together.
/// Dragging either glued wall moves the shared reference plane so one room grows while the other shrinks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WallGlue {
    pub id: String,
    pub a: WallRef,
    pub b: WallRef,
}

impl WallGlue {
    pub fn new(a: WallRef, b: WallRef) -> Self {
        Self {
            id: new_id("gl"),
            a,
            b,
        }
    }

    pub fn connects(&self, w1: &WallRef, w2: &WallRef) -> bool {
        (&self.a == w1 && &self.b == w2) || (&self.a == w2 && &self.b == w1)
    }

    pub fn other(&self, w: &WallRef) -> Option<&WallRef> {
        if &self.a == w {
            Some(&self.b)
        } else if &self.b == w {
            Some(&self.a)
        } else {
            None
        }
    }
}

impl Floor {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: new_id("fl"),
            name: name.into(),
            rooms: Vec::new(),
            annotations: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FillSource {
    Custom(String),
    Category { name: String, hex: String },
    Paper,
}

impl FillSource {
    pub fn hex(&self) -> &str {
        match self {
            FillSource::Custom(h) => h.as_str(),
            FillSource::Category { hex, .. } => hex.as_str(),
            FillSource::Paper => PAPER_HEX,
        }
    }

    pub fn description(&self) -> String {
        match self {
            FillSource::Custom(h) => format!("Custom · {h}"),
            FillSource::Category { name, .. } => format!("Category · {name}"),
            FillSource::Paper => "Paper · default".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FloorStats {
    pub occupied_count: usize,
    pub occupied_area: f64,
    pub opening_count: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProjectStats {
    pub floor_count: usize,
    pub unique_footprint_count: usize,
    pub unique_footprint_area: f64,
    pub total_occupied_presences: usize,
    pub total_occupied_area: f64,
    pub total_openings: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub categories: Vec<Category>,
    pub palette: Vec<String>,
    pub recents: Vec<String>,
    pub footprints: Vec<Footprint>,
    pub floors: Vec<Floor>,
    #[serde(default)]
    pub glues: Vec<WallGlue>,
}

impl Project {
    pub fn new_empty(name: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            id: new_id("proj"),
            name: name.into(),
            created_at_ms: now,
            updated_at_ms: now,
            categories: default_categories(),
            palette: Vec::new(),
            recents: Vec::new(),
            footprints: Vec::new(),
            floors: vec![Floor::new("Ground floor")],
            glues: Vec::new(),
        }
    }

    /// Remove any wall glue referencing a deleted footprint, circle, or out-of-range edge index.
    pub fn prune_invalid_glues(&mut self) {
        let fp_edge_counts: HashMap<String, usize> = self
            .footprints
            .iter()
            .filter_map(|fp| {
                fp.geometry
                    .outline_polygon()
                    .map(|poly| (fp.id.clone(), poly.len()))
            })
            .collect();
        self.glues.retain(|g| {
            g.a.fp_id != g.b.fp_id
                && fp_edge_counts
                    .get(&g.a.fp_id)
                    .is_some_and(|&n| g.a.edge_index < n)
                && fp_edge_counts
                    .get(&g.b.fp_id)
                    .is_some_and(|&n| g.b.edge_index < n)
        });
    }

    pub fn footprint(&self, id: &str) -> Option<&Footprint> {
        self.footprints.iter().find(|f| f.id == id)
    }

    pub fn footprint_mut(&mut self, id: &str) -> Option<&mut Footprint> {
        self.footprints.iter_mut().find(|f| f.id == id)
    }

    pub fn category(&self, id: &str) -> Option<&Category> {
        self.categories.iter().find(|c| c.id == id)
    }

    pub fn category_mut(&mut self, id: &str) -> Option<&mut Category> {
        self.categories.iter_mut().find(|c| c.id == id)
    }

    pub fn floor(&self, id: &str) -> Option<&Floor> {
        self.floors.iter().find(|f| f.id == id)
    }

    pub fn floor_mut(&mut self, id: &str) -> Option<&mut Floor> {
        self.floors.iter_mut().find(|f| f.id == id)
    }

    pub fn floor_index(&self, id: &str) -> Option<usize> {
        self.floors.iter().position(|f| f.id == id)
    }

    pub fn floor_below(&self, floor_id: &str) -> Option<&Floor> {
        let idx = self.floor_index(floor_id)?;
        if idx == 0 {
            None
        } else {
            self.floors.get(idx - 1)
        }
    }

    /// Resolve effective room fill colour: Custom fill override > Category hex > Paper.
    pub fn effective_fill(&self, fp: &Footprint) -> FillSource {
        if let Some(hex) = &fp.fill
            && let Some(norm) = normalize_hex(hex) {
                return FillSource::Custom(norm);
            }
        if let Some(cat_id) = &fp.category_id
            && let Some(cat) = self.category(cat_id)
                && let Some(hex) = &cat.hex
                    && let Some(norm) = normalize_hex(hex) {
                        return FillSource::Category {
                            name: cat.name.clone(),
                            hex: norm,
                        };
                    }
        FillSource::Paper
    }

    /// Occupied-only floor stats plus explicit opening count.
    pub fn floor_stats(&self, floor_id: &str) -> FloorStats {
        let Some(floor) = self.floor(floor_id) else {
            return FloorStats::default();
        };
        let mut stats = FloorStats::default();
        for pr in &floor.rooms {
            let Some(fp) = self.footprint(&pr.fp_id) else {
                continue;
            };
            match pr.role {
                PresenceRole::Occupied => {
                    stats.occupied_count += 1;
                    stats.occupied_area += fp.geometry.area();
                }
                PresenceRole::OpenToBelow => {
                    stats.opening_count += 1;
                }
            }
        }
        stats
    }

    /// Distinct unique-footprint area vs sum of per-floor occupied areas (Option B accounting).
    pub fn project_stats(&self) -> ProjectStats {
        let mut stats = ProjectStats {
            floor_count: self.floors.len(),
            unique_footprint_count: self.footprints.len(),
            unique_footprint_area: self.footprints.iter().map(|f| f.geometry.area()).sum(),
            ..ProjectStats::default()
        };
        for fl in &self.floors {
            let fs = self.floor_stats(&fl.id);
            stats.total_occupied_presences += fs.occupied_count;
            stats.total_occupied_area += fs.occupied_area;
            stats.total_openings += fs.opening_count;
        }
        stats
    }

    /// Per-category occupied count and occupied area on a given floor.
    pub fn category_stats_on_floor(&self, floor_id: &str) -> HashMap<String, (usize, f64)> {
        let mut map: HashMap<String, (usize, f64)> = HashMap::new();
        let Some(floor) = self.floor(floor_id) else {
            return map;
        };
        for pr in &floor.rooms {
            if pr.role != PresenceRole::Occupied {
                continue;
            }
            let Some(fp) = self.footprint(&pr.fp_id) else {
                continue;
            };
            if let Some(cat_id) = &fp.category_id {
                let entry = map.entry(cat_id.clone()).or_insert((0, 0.0));
                entry.0 += 1;
                entry.1 += fp.geometry.area();
            }
        }
        map
    }

    /// Strict document validation invariant: rejects malformed IDs, non-finite geometry,
    /// duplicate presences of the same footprint on the same floor, or missing floors.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("Project ID cannot be empty".into());
        }
        if self.name.trim().is_empty() {
            return Err("Project name cannot be empty".into());
        }
        if self.floors.is_empty() {
            return Err("Project must have at least one floor".into());
        }

        let mut cat_ids = HashSet::new();
        for cat in &self.categories {
            if cat.id.trim().is_empty() || !cat_ids.insert(cat.id.as_str()) {
                return Err(format!("Invalid or duplicate category id: {}", cat.id));
            }
            if let Some(hex) = &cat.hex
                && normalize_hex(hex).is_none() {
                    return Err(format!("Invalid category hex colour: {hex}"));
                }
        }

        let mut fp_ids = HashSet::new();
        for fp in &self.footprints {
            if fp.id.trim().is_empty() || !fp_ids.insert(fp.id.as_str()) {
                return Err(format!("Invalid or duplicate footprint id: {}", fp.id));
            }
            if !fp.geometry.is_valid() {
                return Err(format!("Invalid geometry on footprint '{}'", fp.label));
            }
            if let Some(hex) = &fp.fill
                && normalize_hex(hex).is_none() {
                    return Err(format!("Invalid fill colour on footprint '{}'", fp.label));
                }
            if let Some(target) = fp.area_target
                && (!target.is_finite() || target <= 0.0) {
                    return Err(format!("Invalid area target on footprint '{}'", fp.label));
                }
            if let Some(cid) = &fp.category_id
                && !cat_ids.contains(cid.as_str()) {
                    return Err(format!("Dangling category id '{cid}' on footprint '{}'", fp.label));
                }
        }

        let mut floor_ids = HashSet::new();
        let mut presence_ids = HashSet::new();
        let mut annot_ids = HashSet::new();
        for floor in &self.floors {
            if floor.id.trim().is_empty() || !floor_ids.insert(floor.id.as_str()) {
                return Err(format!("Invalid or duplicate floor id: {}", floor.id));
            }
            let mut seen_fp_on_floor = HashSet::new();
            for pr in &floor.rooms {
                if pr.id.trim().is_empty() || !presence_ids.insert(pr.id.as_str()) {
                    return Err(format!("Invalid or duplicate presence id: {}", pr.id));
                }
                if !fp_ids.contains(pr.fp_id.as_str()) {
                    return Err(format!(
                        "Presence '{}' references unknown footprint '{}'",
                        pr.id, pr.fp_id
                    ));
                }
                if !seen_fp_on_floor.insert(pr.fp_id.as_str()) {
                    return Err(format!(
                        "Duplicate presence for footprint '{}' on floor '{}'",
                        pr.fp_id, floor.name
                    ));
                }
            }
            for an in &floor.annotations {
                if !annot_ids.insert(an.id.as_str()) || !an.is_valid() {
                    return Err(format!("Invalid or duplicate annotation '{}' on floor '{}'", an.id, floor.name));
                }
            }
        }

        // Validate wall glue constraints.
        let mut glue_ids = HashSet::new();
        for g in &self.glues {
            if g.id.trim().is_empty() || !glue_ids.insert(g.id.as_str()) {
                return Err(format!("Invalid or duplicate wall glue id: {}", g.id));
            }
            if g.a.fp_id == g.b.fp_id {
                return Err(format!("Wall glue '{}' cannot link a room to itself", g.id));
            }
            for wref in [&g.a, &g.b] {
                let Some(fp) = self.footprint(&wref.fp_id) else {
                    return Err(format!(
                        "Wall glue '{}' references unknown footprint '{}'",
                        g.id, wref.fp_id
                    ));
                };
                let Some(poly) = fp.geometry.outline_polygon() else {
                    return Err(format!(
                        "Wall glue '{}' cannot attach to circle '{}'",
                        g.id, fp.label
                    ));
                };
                if wref.edge_index >= poly.len() {
                    return Err(format!(
                        "Wall glue '{}' edge index {} out of range on '{}'",
                        g.id, wref.edge_index, fp.label
                    ));
                }
            }
        }

        // Verify palette and recents contain valid hex strings.
        for hex in self.palette.iter().chain(self.recents.iter()) {
            if normalize_hex(hex).is_none() {
                return Err(format!("Invalid hex in palette/recents: {hex}"));
            }
        }

        const { assert!(MIN_DIM > 0.0) };
        Ok(())
    }
}

pub const TEXT_SIZE_STEPS: usize = 20;
pub const DEFAULT_TEXT_SIZE_STEP: u8 = 8;

/// 20-step annotative text size scale multipliers (step `1..=20`; step `8` = `1.00×` default).
pub const TEXT_SIZE_SCALES: [f64; TEXT_SIZE_STEPS] = [
    0.48, 0.56, 0.64, 0.72, 0.80, 0.88, 0.94, 1.00, 1.08, 1.16, 1.24, 1.34, 1.44, 1.56, 1.68,
    1.82, 1.96, 2.12, 2.28, 2.48,
];

fn default_text_size_step() -> u8 {
    DEFAULT_TEXT_SIZE_STEP
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub unit: UnitSystem,
    #[serde(default = "default_true")]
    pub snap: bool,
    #[serde(default = "default_true")]
    pub grid: bool,
    #[serde(default = "default_grid_step")]
    pub grid_step_m: f64,
    #[serde(default = "default_true")]
    pub show_labels: bool,
    #[serde(default = "default_true")]
    pub show_dims: bool,
    #[serde(default = "default_true")]
    pub show_area: bool,
    #[serde(default = "default_true")]
    pub show_annotations: bool,
    #[serde(default = "default_text_size_step")]
    pub text_size_step: u8,
}

fn default_true() -> bool {
    true
}

fn default_grid_step() -> f64 {
    0.5
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            unit: UnitSystem::Meters,
            snap: true,
            grid: true,
            grid_step_m: 0.5,
            show_labels: true,
            show_dims: true,
            show_area: true,
            show_annotations: true,
            text_size_step: DEFAULT_TEXT_SIZE_STEP,
        }
    }
}

impl AppSettings {
    pub fn sanitize(&mut self) {
        if !self.grid_step_m.is_finite() || self.grid_step_m <= 0.0 {
            self.grid_step_m = 0.5;
        }
        self.text_size_step = self.text_size_step.clamp(1, TEXT_SIZE_STEPS as u8);
    }

    /// Annotative text size scale factor for the active step (`1..=20`, where step 8 = `1.0`).
    pub fn text_size_scale(&self) -> f64 {
        let idx = (self.text_size_step.clamp(1, TEXT_SIZE_STEPS as u8) - 1) as usize;
        TEXT_SIZE_SCALES[idx]
    }

    pub fn is_valid_ui_grid_step(step_m: f64) -> bool {
        step_m.is_finite() && (MIN_GRID_STEP_M..=MAX_GRID_STEP_M).contains(&step_m)
    }
}

pub fn default_categories() -> Vec<Category> {
    vec![
        Category::new("Living", Some("#C9D6BF")),
        Category::new("Sleeping", Some("#CFC0D9")),
        Category::new("Wet areas", Some("#BCCFDD")),
        Category::new("Circulation", Some("#E6D3A3")),
        Category::new("Outdoor", Some("#E3BFB3")),
    ]
}

/// Seeded demonstration projects showcasing every capability:
/// - Hillside Residence: multi-floor double-height Living room (occupied on Ground,
///   Opening to below on First floor), area-locked Kitchen, L-shaped Study Wing,
///   Circle Reading Nook, Triangle Entry Canopy, coloured categories, project palette.
/// - Studio Annex: compact single-floor layout with Workshop + Loft stair.
/// - Boathouse: minimal rectilinear waterfront shed.
pub fn demo_projects() -> Vec<Project> {
    let now = now_ms();
    let hour = 3_600_000_u64;
    let day = 24 * hour;

    // 1. Hillside Residence
    let cats1 = default_categories();
    let c_living = cats1[0].id.clone();
    let c_sleep = cats1[1].id.clone();
    let c_wet = cats1[2].id.clone();
    let c_circ = cats1[3].id.clone();
    let c_out = cats1[4].id.clone();

    let mut living = Footprint::new(
        "Living room",
        ShapeGeometry::Rect {
            x: 2.0,
            y: 2.0,
            w: 6.4,
            h: 4.8,
            rotation: 0.0,
        },
    );
    living.category_id = Some(c_living.clone());

    let mut kitchen = Footprint::new(
        "Kitchen",
        ShapeGeometry::Rect {
            x: 8.8,
            y: 2.0,
            w: 4.3,
            h: 3.0,
            rotation: 0.0,
        },
    );
    kitchen.area_lock = true;
    kitchen.area_target = Some(12.9);
    kitchen.category_id = Some(c_out.clone());

    let mut study = Footprint::new(
        "Gallery studio",
        ShapeGeometry::L {
            x: 2.0,
            y: 7.4,
            w: 5.4,
            h: 4.2,
            leg_w: 2.4,
            leg_h: 2.0,
            rotation: 0.0,
        },
    );
    study.category_id = Some(c_circ.clone());

    let reading = Footprint::new(
        "Reading nook",
        ShapeGeometry::Circle {
            cx: 10.2,
            cy: 9.8,
            r: 1.9,
        },
    );

    let canopy = Footprint::new(
        "Entry canopy",
        ShapeGeometry::Tri {
            v: [
                Vec2::new(13.4, 7.6),
                Vec2::new(17.0, 7.6),
                Vec2::new(13.4, 10.8),
            ],
        },
    );

    let mut bedroom = Footprint::new(
        "Main bedroom",
        ShapeGeometry::Rect {
            x: 8.8,
            y: 2.0,
            w: 5.0,
            h: 4.0,
            rotation: 0.0,
        },
    );
    bedroom.category_id = Some(c_sleep.clone());

    let mut bath = Footprint::new(
        "Bathroom",
        ShapeGeometry::Rect {
            x: 8.8,
            y: 6.4,
            w: 2.8,
            h: 2.4,
            rotation: 0.0,
        },
    );
    bath.category_id = Some(c_wet.clone());

    let landing = Footprint::new(
        "Landing",
        ShapeGeometry::Tri {
            v: [
                Vec2::new(2.0, 7.4),
                Vec2::new(7.0, 7.4),
                Vec2::new(2.0, 10.8),
            ],
        },
    );

    let mut roof_garden = Footprint::new(
        "Roof garden",
        ShapeGeometry::Circle {
            cx: 7.0,
            cy: 5.5,
            r: 2.4,
        },
    );
    roof_garden.category_id = Some(c_out);

    let ground_floor = Floor {
        id: new_id("fl"),
        name: "Ground floor".into(),
        rooms: vec![
            Presence::new(&living.id, PresenceRole::Occupied),
            Presence::new(&kitchen.id, PresenceRole::Occupied),
            Presence::new(&study.id, PresenceRole::Occupied),
            Presence::new(&reading.id, PresenceRole::Occupied),
            Presence::new(&canopy.id, PresenceRole::Occupied),
        ],
        annotations: Vec::new(),
    };

    let first_floor = Floor {
        id: new_id("fl"),
        name: "First floor".into(),
        rooms: vec![
            // Double-height living room: Opening to below synced to the same Footprint!
            Presence::new(&living.id, PresenceRole::OpenToBelow),
            Presence::new(&bedroom.id, PresenceRole::Occupied),
            Presence::new(&bath.id, PresenceRole::Occupied),
            Presence::new(&landing.id, PresenceRole::Occupied),
        ],
        annotations: Vec::new(),
    };

    let roof_floor = Floor {
        id: new_id("fl"),
        name: "Roof terrace".into(),
        rooms: vec![Presence::new(&roof_garden.id, PresenceRole::Occupied)],
        annotations: Vec::new(),
    };

    let hillside = Project {
        id: "demo_hillside".into(),
        name: "Hillside Residence".into(),
        created_at_ms: now.saturating_sub(30 * day),
        updated_at_ms: now.saturating_sub(2 * hour),
        categories: cats1,
        palette: vec!["#BCCFDD".into(), "#E3BFB3".into()],
        recents: vec!["#E3BFB3".into(), "#C9D6BF".into(), "#CFC0D9".into()],
        footprints: vec![
            living,
            kitchen,
            study,
            reading,
            canopy,
            bedroom,
            bath,
            landing,
            roof_garden,
        ],
        floors: vec![ground_floor, first_floor, roof_floor],
        glues: Vec::new(),
    };

    // 2. Studio Annex
    let workshop = Footprint::new(
        "Workshop",
        ShapeGeometry::Rect {
            x: 1.5,
            y: 1.5,
            w: 6.0,
            h: 4.0,
            rotation: 0.0,
        },
    );
    let loft = Footprint::new(
        "Loft stair",
        ShapeGeometry::Tri {
            v: [
                Vec2::new(8.2, 1.5),
                Vec2::new(12.8, 1.5),
                Vec2::new(8.2, 5.5),
            ],
        },
    );
    let annex_floor = Floor {
        id: new_id("fl"),
        name: "Ground floor".into(),
        rooms: vec![
            Presence::new(&workshop.id, PresenceRole::Occupied),
            Presence::new(&loft.id, PresenceRole::Occupied),
        ],
        annotations: Vec::new(),
    };
    let annex = Project {
        id: "demo_annex".into(),
        name: "Studio Annex".into(),
        created_at_ms: now.saturating_sub(40 * day),
        updated_at_ms: now.saturating_sub(26 * hour),
        categories: default_categories(),
        palette: Vec::new(),
        recents: Vec::new(),
        footprints: vec![workshop, loft],
        floors: vec![annex_floor],
        glues: Vec::new(),
    };

    // 3. Boathouse
    let storage_cat = Category::new("Storage", Some("#E6D3A3"));
    let mut boathall = Footprint::new(
        "Boathall",
        ShapeGeometry::Rect {
            x: 2.0,
            y: 2.0,
            w: 8.0,
            h: 3.4,
            rotation: 0.0,
        },
    );
    boathall.category_id = Some(storage_cat.id.clone());
    let boathouse_floor = Floor {
        id: new_id("fl"),
        name: "Ground floor".into(),
        rooms: vec![Presence::new(&boathall.id, PresenceRole::Occupied)],
        annotations: Vec::new(),
    };
    let boathouse = Project {
        id: "demo_boathouse".into(),
        name: "Boathouse".into(),
        created_at_ms: now.saturating_sub(90 * day),
        updated_at_ms: now.saturating_sub(9 * day),
        categories: vec![storage_cat],
        palette: Vec::new(),
        recents: Vec::new(),
        footprints: vec![boathall],
        floors: vec![boathouse_floor],
        glues: Vec::new(),
    };

    vec![hillside, annex, boathouse]
}
