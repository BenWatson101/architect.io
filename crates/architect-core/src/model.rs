//! Core persisted data model: Projects, Floors, Shared Footprints, Per-Floor Presences,
//! User-Defined Categories, App Settings, Validation, and Seeded Demo Projects.

use crate::color::{normalize_hex, PAPER_HEX};
use crate::geometry::MIN_DIM;
use crate::units::{UnitSystem, MAX_GRID_STEP_M, MIN_GRID_STEP_M};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Cheaply cloneable immutable UTF-8 string backed by `Arc<String>`.
///
/// Used for large immutable media payloads (`AnnotationKind::Media::png_base64`) so cloning
/// `Project` snapshots for undo/redo shares one heap buffer instead of duplicating megabytes
/// on every committed edit, while serializing and deserializing as an ordinary JSON string.
#[derive(Clone, Eq, Default)]
pub struct SharedStr(Arc<String>);

impl SharedStr {
    pub fn new(s: impl Into<String>) -> Self {
        Self(Arc::new(s.into()))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Returns `true` if two `SharedStr` handles point to the exact same heap allocation.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Deref for SharedStr {
    type Target = str;

    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

impl AsRef<str> for SharedStr {
    fn as_ref(&self) -> &str {
        self.0.as_str()
    }
}

impl PartialEq for SharedStr {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

impl Hash for SharedStr {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl PartialEq<str> for SharedStr {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for SharedStr {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for SharedStr {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl From<String> for SharedStr {
    fn from(s: String) -> Self {
        Self(Arc::new(s))
    }
}

impl From<&str> for SharedStr {
    fn from(s: &str) -> Self {
        Self(Arc::new(s.to_owned()))
    }
}

impl fmt::Display for SharedStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for SharedStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl Serialize for SharedStr {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SharedStr {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer).map(SharedStr::from)
    }
}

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
                    && index < poly.len()
                {
                    return Some(poly[index]);
                }
                None
            }
            LeaderAnchorMode::Edge { index, t } => {
                if let Some(poly) = fp.geometry.outline_polygon()
                    && poly.len() >= 2
                    && index < poly.len()
                {
                    let a = poly[index];
                    let b = poly[(index + 1) % poly.len()];
                    let tt = t.clamp(0.0, 1.0);
                    return Some(Vec2::new(a.x + (b.x - a.x) * tt, a.y + (b.y - a.y) * tt));
                }
                None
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

/// Vertical attachment point where a leader connects to a (single- or multi-line) Text Note.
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

fn default_media_opacity() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnotationKind {
    Line {
        pts: Vec<Vec2>,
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
        /// Vertical leader attachment point for multiline text (Top / Middle / Bottom).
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
    Media {
        name: String,
        png_base64: SharedStr,
        px_w: u32,
        px_h: u32,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        #[serde(default = "default_media_opacity")]
        opacity: f64,
        #[serde(default)]
        behind_rooms: bool,
    },
}

/// Backwards-compatible deserializer for `AnnotationKind`: accepts both the new multi-vertex
/// `Line { pts }` schema and legacy two-point `Line { start, end }` project files.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AnnotationKindDe {
    Line {
        #[serde(default)]
        pts: Vec<Vec2>,
        #[serde(default)]
        start: Option<Vec2>,
        #[serde(default)]
        end: Option<Vec2>,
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
        #[serde(default = "default_leader_gap")]
        leader_gap: f64,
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
    Media {
        name: String,
        png_base64: SharedStr,
        px_w: u32,
        px_h: u32,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        #[serde(default = "default_media_opacity")]
        opacity: f64,
        #[serde(default)]
        behind_rooms: bool,
    },
}

impl<'de> Deserialize<'de> for AnnotationKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = AnnotationKindDe::deserialize(deserializer)?;
        Ok(match raw {
            AnnotationKindDe::Line {
                pts,
                start,
                end,
                start_arrow,
                end_arrow,
                dashed,
            } => {
                let resolved_pts = if pts.len() >= 2 {
                    pts
                } else if let (Some(a), Some(b)) = (start, end) {
                    vec![a, b]
                } else {
                    pts
                };
                AnnotationKind::Line {
                    pts: resolved_pts,
                    start_arrow,
                    end_arrow,
                    dashed,
                }
            }
            AnnotationKindDe::Text {
                pos,
                content,
                font_size,
                bold,
                has_leader,
                leader_tip,
                leader_arrow,
                leader_attach,
                leader_gap,
                leader_text_attach,
            } => AnnotationKind::Text {
                pos,
                content,
                font_size,
                bold,
                has_leader,
                leader_tip,
                leader_arrow,
                leader_attach,
                leader_gap,
                leader_text_attach,
            },
            AnnotationKindDe::Scribble { pts, highlighter } => {
                AnnotationKind::Scribble { pts, highlighter }
            }
            AnnotationKindDe::Symbol {
                symbol,
                cx,
                cy,
                w,
                h,
                rotation,
                filled,
            } => AnnotationKind::Symbol {
                symbol,
                cx,
                cy,
                w,
                h,
                rotation,
                filled,
            },
            AnnotationKindDe::Media {
                name,
                png_base64,
                px_w,
                px_h,
                x,
                y,
                w,
                h,
                opacity,
                behind_rooms,
            } => AnnotationKind::Media {
                name,
                png_base64,
                px_w,
                px_h,
                x,
                y,
                w,
                h,
                opacity: opacity.clamp(0.05, 1.0),
                behind_rooms,
            },
        })
    }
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
            AnnotationKind::Media { .. } => "Imported Media",
        }
    }

    pub fn is_background_media(&self) -> bool {
        matches!(self.kind, AnnotationKind::Media { behind_rooms: true, .. })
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
            AnnotationKind::Line { pts, .. } => {
                pts.len() >= 2 && pts.iter().all(|p| p.is_finite())
            }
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
            AnnotationKind::Media {
                png_base64,
                px_w,
                px_h,
                x,
                y,
                w,
                h,
                opacity,
                ..
            } => {
                !png_base64.is_empty()
                    && *px_w > 0
                    && *px_h > 0
                    && x.is_finite()
                    && y.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && *w > 0.05
                    && *h > 0.05
                    && opacity.is_finite()
                    && (0.05..=1.0).contains(opacity)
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
            AnnotationKind::Line { pts, .. } => {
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
                        w: (x1 - x0).max(0.05),
                        h: (y1 - y0).max(0.05),
                    }
                } else {
                    BBox { x: 0.0, y: 0.0, w: 0.1, h: 0.1 }
                }
            }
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
            AnnotationKind::Media { x, y, w, h, .. } => BBox {
                x: *x,
                y: *y,
                w: *w,
                h: *h,
            },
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
            AnnotationKind::Line { pts, .. } => {
                for p in pts {
                    p.x += dx;
                    p.y += dy;
                }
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
            AnnotationKind::Media { x, y, .. } => {
                *x += dx;
                *y += dy;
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
                bold,
                has_leader,
                leader_gap,
                leader_text_attach,
                ..
            } => {
                let eff_fs = (*font_size * text_scale).clamp(6.0, 144.0);
                let m = crate::geometry::multiline_text_metrics(
                    content,
                    eff_fs,
                    *bold,
                    *leader_text_attach,
                );
                let half_w = (m.block_half_w / z).max(tol_world * 2.0);
                let half_h = (m.half_h / z).max(tol_world * 1.4);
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
                        m.attach_half_w / z,
                        m.half_h / z,
                        m.attach_dy / z,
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
            AnnotationKind::Line { pts, .. } => {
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
            AnnotationKind::Text {
                pos,
                content,
                font_size,
                bold,
                leader_text_attach,
                ..
            } => {
                let m = crate::geometry::multiline_text_metrics(
                    content,
                    *font_size,
                    *bold,
                    *leader_text_attach,
                );
                let half_w = (m.block_half_w / z).max(tol_world * 2.0);
                let half_h = (m.half_h / z).max(tol_world * 1.4);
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
            // Edge-only hit testing: imported media can ONLY be selected near its 4 outer edges!
            AnnotationKind::Media { x, y, w, h, .. } => {
                let edge_tol = tol_world.max(10.0 / z);
                let tl = Vec2::new(*x, *y);
                let tr = Vec2::new(*x + *w, *y);
                let br = Vec2::new(*x + *w, *y + *h);
                let bl = Vec2::new(*x, *y + *h);
                crate::geometry::dist_to_segment(pt, tl, tr) <= edge_tol
                    || crate::geometry::dist_to_segment(pt, tr, br) <= edge_tol
                    || crate::geometry::dist_to_segment(pt, br, bl) <= edge_tol
                    || crate::geometry::dist_to_segment(pt, bl, tl) <= edge_tol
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

/// Solver constraint on an individual vertex of a Free-Draw (`Poly`) or Triangle (`Tri`) room
/// when Area Lock is enabled. Restricts ONLY automatic displacement by the area-lock solver —
/// never prevents moving the whole room or directly dragging a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VertexLock {
    /// Solver may displace this vertex freely in any 2D direction (`d_i = g_i`).
    #[default]
    Unlocked,
    /// "Free lock": solver cannot displace this vertex (`d_i = (0, 0)`).
    Fixed,
    /// Axis lock along horizontal X-axis (`u = (1, 0)`).
    AxisX,
    /// Axis lock along vertical Y-axis (`u = (0, 1)`).
    AxisY,
    /// Axis lock along a snapshotted unit direction angle (radians, in `[0, PI)`).
    AxisCustom { angle_rad: f64 },
}

impl VertexLock {
    pub fn is_valid(self) -> bool {
        match self {
            VertexLock::AxisCustom { angle_rad } => angle_rad.is_finite(),
            _ => true,
        }
    }

    pub fn is_locked(self) -> bool {
        !matches!(self, VertexLock::Unlocked)
    }

    /// Unit axis direction vector for axis-locked vertices (`None` for `Unlocked` or `Fixed`).
    pub fn axis_unit(self) -> Option<Vec2> {
        match self {
            VertexLock::AxisX => Some(Vec2::new(1.0, 0.0)),
            VertexLock::AxisY => Some(Vec2::new(0.0, 1.0)),
            VertexLock::AxisCustom { angle_rad } => Some(Vec2::new(angle_rad.cos(), angle_rad.sin())),
            VertexLock::Unlocked | VertexLock::Fixed => None,
        }
    }

    /// Orthogonal projection `P_i g_i` onto this vertex's permitted solver displacement space
    /// (Section 3 of `Polygon-Area-Lock-Derivation.md`).
    pub fn project_gradient(self, g: Vec2) -> Vec2 {
        match self {
            VertexLock::Unlocked => g,
            VertexLock::Fixed => Vec2::ZERO,
            VertexLock::AxisX => Vec2::new(g.x, 0.0),
            VertexLock::AxisY => Vec2::new(0.0, g.y),
            VertexLock::AxisCustom { angle_rad } => {
                let u = Vec2::new(angle_rad.cos(), angle_rad.sin());
                let dot = u.x * g.x + u.y * g.y;
                Vec2::new(u.x * dot, u.y * dot)
            }
        }
    }

    /// Build a canonical axis lock from a straight edge `(a, b)`:
    /// snaps exact horizontal edges to `AxisX`, exact vertical edges to `AxisY`,
    /// and arbitrary sloped edges to `AxisCustom { angle_rad }` normalized into `[0, PI)`.
    pub fn from_edge_auto(a: Vec2, b: Vec2) -> Option<Self> {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = dx.hypot(dy);
        if len <= 1e-6 {
            return None;
        }
        let ux = dx / len;
        let uy = dy / len;
        if uy.abs() <= 1e-4 {
            return Some(VertexLock::AxisX);
        }
        if ux.abs() <= 1e-4 {
            return Some(VertexLock::AxisY);
        }
        Self::custom_from_edge(a, b)
    }

    /// Build an explicit `AxisCustom` snapshot from a straight reference wall `(a, b)`,
    /// normalized into `[0, PI)` so reversed edges give the identical projection.
    pub fn custom_from_edge(a: Vec2, b: Vec2) -> Option<Self> {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        if dx.hypot(dy) <= 1e-6 {
            return None;
        }
        let mut ang = dy.atan2(dx).rem_euclid(std::f64::consts::PI);
        if (std::f64::consts::PI - ang).abs() < 1e-9 {
            ang = 0.0;
        }
        Some(VertexLock::AxisCustom { angle_rad: ang })
    }

    pub fn label(self) -> String {
        match self {
            VertexLock::Unlocked => "Unlocked".into(),
            VertexLock::Fixed => "Free lock".into(),
            VertexLock::AxisX => "X-axis".into(),
            VertexLock::AxisY => "Y-axis".into(),
            VertexLock::AxisCustom { angle_rad } => {
                let deg = angle_rad.to_degrees().rem_euclid(180.0);
                format!("Custom ({deg:.0}°)")
            }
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
    /// Per-vertex area-lock solver constraints for `Poly` (Free-Draw) and `Tri` (Triangle) rooms.
    /// Missing entries default to `VertexLock::Unlocked`.
    #[serde(default)]
    pub vertex_locks: Vec<VertexLock>,
    /// Tracks which per-vertex locks were explicitly set by the user (`true` = manual, NEVER
    /// overwritten when moving/nudging/rotating/pasting the room; `false` = auto-inferred).
    #[serde(default)]
    pub vertex_locks_manual: Vec<bool>,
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
            vertex_locks: Vec::new(),
            vertex_locks_manual: Vec::new(),
        }
    }

    /// Number of editable vertices for vertex-locked polygon shapes (`Tri` = 3, `Poly` = `pts.len()`).
    pub fn vertex_count(&self) -> usize {
        match &self.geometry {
            ShapeGeometry::Tri { .. } => 3,
            ShapeGeometry::Poly { pts } => pts.len(),
            _ => 0,
        }
    }

    pub fn vertex_lock(&self, idx: usize) -> VertexLock {
        self.vertex_locks.get(idx).copied().unwrap_or(VertexLock::Unlocked)
    }

    pub fn is_vertex_lock_manual(&self, idx: usize) -> bool {
        self.vertex_locks_manual.get(idx).copied().unwrap_or(false)
    }

    pub fn ensure_vertex_locks_len(&mut self) {
        let n = self.vertex_count();
        if self.vertex_locks_manual.is_empty()
            && self.vertex_locks.iter().any(|l| *l != VertexLock::Unlocked)
        {
            // Legacy projects saved before `vertex_locks_manual` existed keep their
            // pre-existing non-Unlocked constraints as manual so auto-inference never wipes them.
            self.vertex_locks_manual = self
                .vertex_locks
                .iter()
                .map(|l| *l != VertexLock::Unlocked)
                .collect();
        }
        self.vertex_locks.resize(n, VertexLock::Unlocked);
        self.vertex_locks_manual.resize(n, false);
    }

    /// Explicitly set a vertex lock on behalf of the user (marks it as manual so auto-inference
    /// will never overwrite it when the room is moved).
    pub fn set_vertex_lock(&mut self, idx: usize, lock: VertexLock) {
        let n = self.vertex_count();
        if idx >= n {
            return;
        }
        self.ensure_vertex_locks_len();
        self.vertex_locks[idx] = lock;
        self.vertex_locks_manual[idx] = true;
    }

    /// Apply an auto-inferred vertex lock ONLY if this vertex has not been manually set by the user.
    pub fn set_vertex_lock_auto(&mut self, idx: usize, lock: VertexLock) {
        let n = self.vertex_count();
        if idx >= n {
            return;
        }
        self.ensure_vertex_locks_len();
        if !self.vertex_locks_manual[idx] {
            self.vertex_locks[idx] = lock;
        }
    }

    /// Return a vertex's lock back to Automatic mode (`vertex_locks_manual[idx] = false`)
    /// and apply its newly auto-detected lock.
    pub fn reset_vertex_lock_to_auto(&mut self, idx: usize, detected: VertexLock) {
        let n = self.vertex_count();
        if idx >= n {
            return;
        }
        self.ensure_vertex_locks_len();
        self.vertex_locks_manual[idx] = false;
        self.vertex_locks[idx] = detected;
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

/// Locked shared wall constraint binding two collinear straight room edges together.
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
            if fp.vertex_locks.iter().any(|l| !l.is_valid()) {
                return Err(format!("Invalid vertex lock angle on footprint '{}'", fp.label));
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnapOptionKind {
    Vertex,
    Midpoint,
    Center,
    Intersection,
    Edge,
    Extension,
    Perpendicular,
    Parallel,
    Grid,
}

impl SnapOptionKind {
    pub const ALL: &'static [SnapOptionKind] = &[
        SnapOptionKind::Vertex,
        SnapOptionKind::Midpoint,
        SnapOptionKind::Center,
        SnapOptionKind::Intersection,
        SnapOptionKind::Edge,
        SnapOptionKind::Extension,
        SnapOptionKind::Perpendicular,
        SnapOptionKind::Parallel,
        SnapOptionKind::Grid,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SnapOptionKind::Vertex => "Vertex",
            SnapOptionKind::Midpoint => "Midpoint",
            SnapOptionKind::Center => "Center",
            SnapOptionKind::Intersection => "Intersection",
            SnapOptionKind::Edge => "Nearest Edge",
            SnapOptionKind::Extension => "Extension",
            SnapOptionKind::Perpendicular => "Perpendicular",
            SnapOptionKind::Parallel => "Parallel",
            SnapOptionKind::Grid => "Grid",
        }
    }
}

/// Individual OSNAP toggles persisted in `AppSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapOptions {
    #[serde(default = "default_true")]
    pub vertex: bool,
    #[serde(default = "default_true")]
    pub midpoint: bool,
    #[serde(default = "default_true")]
    pub center: bool,
    #[serde(default = "default_true")]
    pub intersection: bool,
    #[serde(default = "default_true")]
    pub edge: bool,
    #[serde(default = "default_true")]
    pub extension: bool,
    #[serde(default = "default_true")]
    pub perpendicular: bool,
    #[serde(default = "default_true")]
    pub parallel: bool,
    #[serde(default = "default_true")]
    pub grid: bool,
}

impl Default for SnapOptions {
    fn default() -> Self {
        Self::all()
    }
}

impl SnapOptions {
    pub const fn all() -> Self {
        Self {
            vertex: true,
            midpoint: true,
            center: true,
            intersection: true,
            edge: true,
            extension: true,
            perpendicular: true,
            parallel: true,
            grid: true,
        }
    }

    pub const fn none() -> Self {
        Self {
            vertex: false,
            midpoint: false,
            center: false,
            intersection: false,
            edge: false,
            extension: false,
            perpendicular: false,
            parallel: false,
            grid: false,
        }
    }

    pub fn get(self, kind: SnapOptionKind) -> bool {
        match kind {
            SnapOptionKind::Vertex => self.vertex,
            SnapOptionKind::Midpoint => self.midpoint,
            SnapOptionKind::Center => self.center,
            SnapOptionKind::Intersection => self.intersection,
            SnapOptionKind::Edge => self.edge,
            SnapOptionKind::Extension => self.extension,
            SnapOptionKind::Perpendicular => self.perpendicular,
            SnapOptionKind::Parallel => self.parallel,
            SnapOptionKind::Grid => self.grid,
        }
    }

    pub fn toggle(&mut self, kind: SnapOptionKind) {
        match kind {
            SnapOptionKind::Vertex => self.vertex = !self.vertex,
            SnapOptionKind::Midpoint => self.midpoint = !self.midpoint,
            SnapOptionKind::Center => self.center = !self.center,
            SnapOptionKind::Intersection => self.intersection = !self.intersection,
            SnapOptionKind::Edge => self.edge = !self.edge,
            SnapOptionKind::Extension => self.extension = !self.extension,
            SnapOptionKind::Perpendicular => self.perpendicular = !self.perpendicular,
            SnapOptionKind::Parallel => self.parallel = !self.parallel,
            SnapOptionKind::Grid => self.grid = !self.grid,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AutosaveInterval {
    #[default]
    Instant,
    Seconds10,
    Seconds30,
    Minute1,
    Minutes5,
    Custom {
        seconds: u64,
    },
}

impl AutosaveInterval {
    pub fn delay_ms(self) -> u64 {
        match self {
            AutosaveInterval::Instant => 600,
            AutosaveInterval::Seconds10 => 10_000,
            AutosaveInterval::Seconds30 => 30_000,
            AutosaveInterval::Minute1 => 60_000,
            AutosaveInterval::Minutes5 => 300_000,
            AutosaveInterval::Custom { seconds } => seconds.clamp(1, 3600) * 1000,
        }
    }

    pub fn is_instant(self) -> bool {
        matches!(self, AutosaveInterval::Instant)
    }

    pub fn label(self) -> String {
        match self {
            AutosaveInterval::Instant => "Instant".into(),
            AutosaveInterval::Seconds10 => "Every 10s".into(),
            AutosaveInterval::Seconds30 => "Every 30s".into(),
            AutosaveInterval::Minute1 => "Every 1 min".into(),
            AutosaveInterval::Minutes5 => "Every 5 min".into(),
            AutosaveInterval::Custom { seconds } => {
                let s = seconds.clamp(1, 3600);
                if s % 60 == 0 && s >= 60 {
                    format!("Every {} min", s / 60)
                } else {
                    format!("Every {s}s")
                }
            }
        }
    }

    pub fn sanitize(&mut self) {
        if let AutosaveInterval::Custom { seconds } = self {
            *seconds = (*seconds).clamp(1, 3600);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTheme {
    #[default]
    Dark,
    Light,
    Midnight,
    WarmSand,
}

impl UiTheme {
    pub const ALL: &'static [UiTheme] = &[
        UiTheme::Dark,
        UiTheme::Light,
        UiTheme::Midnight,
        UiTheme::WarmSand,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UiTheme::Dark => "Graphite Dark",
            UiTheme::Light => "Studio Light",
            UiTheme::Midnight => "Midnight Slate",
            UiTheme::WarmSand => "Warm Linen",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            UiTheme::Dark => "Classic architectural charcoal desk chrome",
            UiTheme::Light => "Crisp daylight toolbar and high-contrast panels",
            UiTheme::Midnight => "Deep obsidian-navy high-contrast dark studio",
            UiTheme::WarmSand => "Soft stone and parchment light workspace",
        }
    }

    pub fn is_light(self) -> bool {
        matches!(self, UiTheme::Light | UiTheme::WarmSand)
    }

    pub const fn to_u8(self) -> u8 {
        match self {
            UiTheme::Dark => 0,
            UiTheme::Light => 1,
            UiTheme::Midnight => 2,
            UiTheme::WarmSand => 3,
        }
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => UiTheme::Light,
            2 => UiTheme::Midnight,
            3 => UiTheme::WarmSand,
            _ => UiTheme::Dark,
        }
    }
}

/// Curated canvas paper & dark blueprint colour presets.
pub const CANVAS_BG_PRESETS: &[(&str, &str)] = &[
    ("Warm Paper", "#F7F6F1"),
    ("Pure White", "#FFFFFF"),
    ("Cool Drafting", "#EEF3F8"),
    ("Soft Cream", "#FBF5E6"),
    ("Blueprint Navy", "#16324F"),
    ("Charcoal", "#1E222A"),
    ("Drafting Slate", "#252B36"),
    ("Obsidian", "#12161E"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutCategory {
    Tools,
    Annotations,
    Edit,
    File,
    View,
}

impl ShortcutCategory {
    pub const ALL: &'static [ShortcutCategory] = &[
        ShortcutCategory::Tools,
        ShortcutCategory::Annotations,
        ShortcutCategory::Edit,
        ShortcutCategory::File,
        ShortcutCategory::View,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShortcutCategory::Tools => "Tools",
            ShortcutCategory::Annotations => "Annotations",
            ShortcutCategory::Edit => "Edit & Selection",
            ShortcutCategory::File => "File & Project",
            ShortcutCategory::View => "View & Drafting",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutAction {
    ToolSelect,
    ToolRect,
    ToolCircle,
    ToolTri,
    ToolL,
    ToolFreeDraw,
    ToolGlue,
    ToolRotate,
    ToolAnnotLine,
    ToolAnnotText,
    ToolAnnotScribble,
    ToolAnnotHighlighter,
    ToolAnnotSymbol,
    ToggleAnnotations,
    Undo,
    Redo,
    Copy,
    Paste,
    Duplicate,
    SelectAll,
    Delete,
    Save,
    Export,
    ImportMedia,
    OpenSettings,
    ZoomFit,
    ZoomIn,
    ZoomOut,
    ToggleSnap,
    ToggleGrid,
    ToggleTraceBelow,
    IncreaseTextSize,
    DecreaseTextSize,
    ToggleHelp,
}

impl ShortcutAction {
    pub const ALL: &'static [ShortcutAction] = &[
        ShortcutAction::ToolSelect,
        ShortcutAction::ToolRect,
        ShortcutAction::ToolCircle,
        ShortcutAction::ToolTri,
        ShortcutAction::ToolL,
        ShortcutAction::ToolFreeDraw,
        ShortcutAction::ToolGlue,
        ShortcutAction::ToolRotate,
        ShortcutAction::ToolAnnotLine,
        ShortcutAction::ToolAnnotText,
        ShortcutAction::ToolAnnotScribble,
        ShortcutAction::ToolAnnotHighlighter,
        ShortcutAction::ToolAnnotSymbol,
        ShortcutAction::ToggleAnnotations,
        ShortcutAction::Undo,
        ShortcutAction::Redo,
        ShortcutAction::Copy,
        ShortcutAction::Paste,
        ShortcutAction::Duplicate,
        ShortcutAction::SelectAll,
        ShortcutAction::Delete,
        ShortcutAction::Save,
        ShortcutAction::Export,
        ShortcutAction::ImportMedia,
        ShortcutAction::OpenSettings,
        ShortcutAction::ZoomFit,
        ShortcutAction::ZoomIn,
        ShortcutAction::ZoomOut,
        ShortcutAction::ToggleSnap,
        ShortcutAction::ToggleGrid,
        ShortcutAction::ToggleTraceBelow,
        ShortcutAction::IncreaseTextSize,
        ShortcutAction::DecreaseTextSize,
        ShortcutAction::ToggleHelp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShortcutAction::ToolSelect => "Select / Modify",
            ShortcutAction::ToolRect => "Draw Rectangle Room",
            ShortcutAction::ToolCircle => "Draw Circle Room",
            ShortcutAction::ToolTri => "Draw Triangle Room",
            ShortcutAction::ToolL => "Draw L-Shaped Room",
            ShortcutAction::ToolFreeDraw => "Free-Draw Room",
            ShortcutAction::ToolGlue => "Glue / Unglue Walls",
            ShortcutAction::ToolRotate => "Rotate Room (3-Click)",
            ShortcutAction::ToolAnnotLine => "Annotate: Line / Arrow",
            ShortcutAction::ToolAnnotText => "Annotate: Text Note",
            ShortcutAction::ToolAnnotScribble => "Annotate: Scribble",
            ShortcutAction::ToolAnnotHighlighter => "Annotate: Highlighter",
            ShortcutAction::ToolAnnotSymbol => "Annotate: Symbol",
            ShortcutAction::ToggleAnnotations => "Toggle Annotations Layer",
            ShortcutAction::Undo => "Undo",
            ShortcutAction::Redo => "Redo",
            ShortcutAction::Copy => "Copy Selection",
            ShortcutAction::Paste => "Paste Selection",
            ShortcutAction::Duplicate => "Duplicate Room",
            ShortcutAction::SelectAll => "Select All Rooms",
            ShortcutAction::Delete => "Delete Selected",
            ShortcutAction::Save => "Save Project",
            ShortcutAction::Export => "Export Floor Plan",
            ShortcutAction::ImportMedia => "Import PDF / Image",
            ShortcutAction::OpenSettings => "Open Settings",
            ShortcutAction::ZoomFit => "Zoom to Fit",
            ShortcutAction::ZoomIn => "Zoom In",
            ShortcutAction::ZoomOut => "Zoom Out",
            ShortcutAction::ToggleSnap => "Toggle Snap",
            ShortcutAction::ToggleGrid => "Toggle Grid",
            ShortcutAction::ToggleTraceBelow => "Toggle Trace Below",
            ShortcutAction::IncreaseTextSize => "Increase Text Size",
            ShortcutAction::DecreaseTextSize => "Decrease Text Size",
            ShortcutAction::ToggleHelp => "Help & Shortcuts",
        }
    }

    pub fn category(self) -> ShortcutCategory {
        match self {
            ShortcutAction::ToolSelect
            | ShortcutAction::ToolRect
            | ShortcutAction::ToolCircle
            | ShortcutAction::ToolTri
            | ShortcutAction::ToolL
            | ShortcutAction::ToolFreeDraw
            | ShortcutAction::ToolGlue
            | ShortcutAction::ToolRotate => ShortcutCategory::Tools,
            ShortcutAction::ToolAnnotLine
            | ShortcutAction::ToolAnnotText
            | ShortcutAction::ToolAnnotScribble
            | ShortcutAction::ToolAnnotHighlighter
            | ShortcutAction::ToolAnnotSymbol
            | ShortcutAction::ToggleAnnotations => ShortcutCategory::Annotations,
            ShortcutAction::Undo
            | ShortcutAction::Redo
            | ShortcutAction::Copy
            | ShortcutAction::Paste
            | ShortcutAction::Duplicate
            | ShortcutAction::SelectAll
            | ShortcutAction::Delete => ShortcutCategory::Edit,
            ShortcutAction::Save
            | ShortcutAction::Export
            | ShortcutAction::ImportMedia
            | ShortcutAction::OpenSettings => ShortcutCategory::File,
            ShortcutAction::ZoomFit
            | ShortcutAction::ZoomIn
            | ShortcutAction::ZoomOut
            | ShortcutAction::ToggleSnap
            | ShortcutAction::ToggleGrid
            | ShortcutAction::ToggleTraceBelow
            | ShortcutAction::IncreaseTextSize
            | ShortcutAction::DecreaseTextSize
            | ShortcutAction::ToggleHelp => ShortcutCategory::View,
        }
    }

    pub fn default_keybinds(self) -> Vec<Keybind> {
        match self {
            ShortcutAction::ToolSelect => vec![Keybind::single("V")],
            ShortcutAction::ToolRect => vec![Keybind::single("R")],
            ShortcutAction::ToolCircle => vec![Keybind::single("C")],
            ShortcutAction::ToolTri => vec![Keybind::single("T")],
            ShortcutAction::ToolL => vec![Keybind::single("L")],
            ShortcutAction::ToolFreeDraw => vec![Keybind::single("P")],
            ShortcutAction::ToolGlue => vec![Keybind::single("G")],
            ShortcutAction::ToolRotate => vec![Keybind::single("O")],
            ShortcutAction::ToolAnnotLine => vec![Keybind::single("A")],
            ShortcutAction::ToolAnnotText => vec![Keybind::single("X")],
            ShortcutAction::ToolAnnotScribble => vec![Keybind::single("B")],
            ShortcutAction::ToolAnnotHighlighter => vec![Keybind::single("H")],
            ShortcutAction::ToolAnnotSymbol => vec![Keybind::single("S")],
            ShortcutAction::ToggleAnnotations => Vec::new(),
            ShortcutAction::Undo => vec![Keybind::ctrl("Z")],
            ShortcutAction::Redo => vec![Keybind::ctrl("Y"), Keybind::ctrl_shift("Z")],
            ShortcutAction::Copy => vec![Keybind::ctrl("C")],
            ShortcutAction::Paste => vec![Keybind::ctrl("V")],
            ShortcutAction::Duplicate => vec![Keybind::ctrl("D")],
            ShortcutAction::SelectAll => vec![Keybind::ctrl("A")],
            ShortcutAction::Delete => {
                vec![Keybind::single("DELETE"), Keybind::single("BACKSPACE")]
            }
            ShortcutAction::Save => vec![Keybind::ctrl("S")],
            ShortcutAction::Export => vec![Keybind::ctrl("E")],
            ShortcutAction::ImportMedia => Vec::new(),
            ShortcutAction::OpenSettings => vec![Keybind::ctrl(",")],
            ShortcutAction::ZoomFit => vec![Keybind::single("F")],
            ShortcutAction::ZoomIn => Vec::new(),
            ShortcutAction::ZoomOut => Vec::new(),
            ShortcutAction::ToggleSnap => Vec::new(),
            ShortcutAction::ToggleGrid => Vec::new(),
            ShortcutAction::ToggleTraceBelow => Vec::new(),
            ShortcutAction::IncreaseTextSize => Vec::new(),
            ShortcutAction::DecreaseTextSize => Vec::new(),
            ShortcutAction::ToggleHelp => vec![Keybind::single("?")],
        }
    }
}

/// A keyboard shortcut: either a modifier + key combination (e.g. `Ctrl+S`, `Ctrl+Shift+Z`, `V`,
/// `Delete`, `F2`) or a 2-character drafting sequence (e.g. `RO`, `DR`, `WA`) with no modifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Keybind {
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
    pub key: String,
}

impl Keybind {
    pub fn new(ctrl: bool, shift: bool, alt: bool, key: impl Into<String>) -> Self {
        let mut kb = Self {
            ctrl,
            shift,
            alt,
            key: key.into(),
        };
        kb.canonicalize();
        kb
    }

    pub fn single(key: impl Into<String>) -> Self {
        Self::new(false, false, false, key)
    }

    pub fn ctrl(key: impl Into<String>) -> Self {
        Self::new(true, false, false, key)
    }

    pub fn ctrl_shift(key: impl Into<String>) -> Self {
        Self::new(true, true, false, key)
    }

    pub fn canonicalize(&mut self) {
        let trimmed = self.key.trim();
        let up = trimmed.to_ascii_uppercase();
        self.key = match up.as_str() {
            "DEL" | "DELETE" => "DELETE".into(),
            "BS" | "BKSP" | "BACKSPACE" => "BACKSPACE".into(),
            "RET" | "RETURN" | "ENTER" => "ENTER".into(),
            "TAB" => "TAB".into(),
            "HOME" => "HOME".into(),
            "END" => "END".into(),
            "PGUP" | "PAGEUP" => "PAGEUP".into(),
            "PGDN" | "PAGEDOWN" => "PAGEDOWN".into(),
            "INS" | "INSERT" => "INSERT".into(),
            "PLUS" => "+".into(),
            "MINUS" => "-".into(),
            "COMMA" => ",".into(),
            "PERIOD" => ".".into(),
            _ => up,
        };
        // Two-letter drafting sequences never carry Ctrl/Alt/Shift modifiers.
        if self.is_two_key_sequence() {
            self.ctrl = false;
            self.shift = false;
            self.alt = false;
        }
        // Symbols like `?` naturally imply Shift on standard keyboards; don't double-require Shift.
        if !self.ctrl && !self.alt && matches!(self.key.as_str(), "?" | "+" | "!" | "@" | "#") {
            self.shift = false;
        }
    }

    pub fn is_valid(&self) -> bool {
        if self.key.is_empty() {
            return false;
        }
        if self.is_two_key_sequence() {
            return !self.ctrl && !self.alt && !self.shift;
        }
        if self.key.chars().count() == 1 {
            let ch = self.key.chars().next().unwrap_or(' ');
            return ch.is_ascii_graphic();
        }
        matches!(
            self.key.as_str(),
            "DELETE"
                | "BACKSPACE"
                | "ENTER"
                | "TAB"
                | "HOME"
                | "END"
                | "PAGEUP"
                | "PAGEDOWN"
                | "INSERT"
                | "F1"
                | "F2"
                | "F3"
                | "F4"
                | "F5"
                | "F6"
                | "F7"
                | "F8"
                | "F9"
                | "F10"
                | "F11"
                | "F12"
        )
    }

    pub fn is_two_key_sequence(&self) -> bool {
        !self.ctrl
            && !self.alt
            && !self.shift
            && self.key.len() == 2
            && self.key.bytes().all(|b| b.is_ascii_alphanumeric())
    }

    pub fn sequence_chars(&self) -> Option<(char, char)> {
        if !self.is_two_key_sequence() {
            return None;
        }
        let mut chars = self.key.chars();
        Some((chars.next()?, chars.next()?))
    }

    pub fn display(&self) -> String {
        let key_pretty = match self.key.as_str() {
            "DELETE" => "Delete".to_string(),
            "BACKSPACE" => "Backspace".to_string(),
            "ENTER" => "Enter".to_string(),
            "TAB" => "Tab".to_string(),
            "HOME" => "Home".to_string(),
            "END" => "End".to_string(),
            "PAGEUP" => "PageUp".to_string(),
            "PAGEDOWN" => "PageDown".to_string(),
            "INSERT" => "Insert".to_string(),
            other => other.to_string(),
        };
        let mut parts: Vec<&str> = Vec::with_capacity(4);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if parts.is_empty() {
            key_pretty
        } else {
            format!("{}+{key_pretty}", parts.join("+"))
        }
    }

    /// Parse human-readable strings like `"Ctrl+S"`, `"Ctrl+Shift+Z"`, `"RO"`, `"V"`, `"Delete"`.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if !trimmed.contains('+') {
            let kb = Self::single(trimmed);
            return kb.is_valid().then_some(kb);
        }
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut key_part: Option<String> = None;
        for seg in trimmed.split('+') {
            let s = seg.trim();
            if s.is_empty() {
                // Handle trailing `+` (e.g. `Ctrl++`)
                key_part = Some("+".into());
                continue;
            }
            match s.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" | "CMD" | "META" => ctrl = true,
                "SHIFT" => shift = true,
                "ALT" | "OPT" | "OPTION" => alt = true,
                _ => key_part = Some(s.to_string()),
            }
        }
        let kb = Self::new(ctrl, shift, alt, key_part?);
        kb.is_valid().then_some(kb)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeybindMap {
    #[serde(default)]
    pub bindings: BTreeMap<ShortcutAction, Vec<Keybind>>,
}

impl Default for KeybindMap {
    fn default() -> Self {
        let mut bindings = BTreeMap::new();
        for &action in ShortcutAction::ALL {
            bindings.insert(action, action.default_keybinds());
        }
        Self { bindings }
    }
}

impl KeybindMap {
    pub fn ensure_all_actions(&mut self) {
        for &action in ShortcutAction::ALL {
            let entry = self
                .bindings
                .entry(action)
                .or_insert_with(|| action.default_keybinds());
            for kb in entry.iter_mut() {
                kb.canonicalize();
            }
            entry.retain(|kb| kb.is_valid());
            // Deduplicate preserving order
            let mut seen = HashSet::new();
            entry.retain(|kb| seen.insert(kb.clone()));
        }
    }

    pub fn bindings_for(&self, action: ShortcutAction) -> &[Keybind] {
        self.bindings
            .get(&action)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn primary_label(&self, action: ShortcutAction) -> String {
        self.bindings_for(action)
            .first()
            .map(Keybind::display)
            .unwrap_or_default()
    }

    pub fn joined_labels(&self, action: ShortcutAction) -> String {
        self.bindings_for(action)
            .iter()
            .map(Keybind::display)
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn conflicts_for(
        &self,
        candidate: &Keybind,
        exclude: ShortcutAction,
    ) -> Vec<ShortcutAction> {
        let mut out = Vec::new();
        for &action in ShortcutAction::ALL {
            if action == exclude {
                continue;
            }
            if self.bindings_for(action).iter().any(|kb| kb == candidate) {
                out.push(action);
            }
        }
        out
    }

    /// Assign `kb` to `action`, removing any identical binding from other commands to keep
    /// shortcuts unambiguous. Returns the list of actions from which `kb` was moved.
    pub fn assign(&mut self, action: ShortcutAction, mut kb: Keybind) -> Vec<ShortcutAction> {
        kb.canonicalize();
        if !kb.is_valid() {
            return Vec::new();
        }
        let mut moved_from = Vec::new();
        for (&other, list) in self.bindings.iter_mut() {
            if other != action && list.iter().any(|b| b == &kb) {
                list.retain(|b| b != &kb);
                moved_from.push(other);
            }
        }
        let target = self.bindings.entry(action).or_default();
        if !target.iter().any(|b| b == &kb) {
            target.push(kb);
        }
        moved_from
    }

    pub fn remove(&mut self, action: ShortcutAction, kb: &Keybind) -> bool {
        if let Some(list) = self.bindings.get_mut(&action) {
            let prev = list.len();
            list.retain(|b| b != kb);
            return list.len() != prev;
        }
        false
    }

    pub fn reset_action(&mut self, action: ShortcutAction) {
        let defaults = action.default_keybinds();
        // Remove conflicting defaults from other commands before restoring.
        for kb in &defaults {
            for (&other, list) in self.bindings.iter_mut() {
                if other != action {
                    list.retain(|b| b != kb);
                }
            }
        }
        self.bindings.insert(action, defaults);
    }

    pub fn reset_all(&mut self) {
        *self = Self::default();
    }

    /// Match a single key press (with modifiers) against all non-sequence shortcuts.
    pub fn match_key(&self, ctrl: bool, shift: bool, alt: bool, key: &str) -> Option<ShortcutAction> {
        let mut probe = Keybind::new(ctrl, shift, alt, key);
        if probe.is_two_key_sequence() {
            return None;
        }
        // Match exact first; for non-modified symbols like `?`, `canonicalize` clears shift.
        probe.canonicalize();
        ShortcutAction::ALL
            .iter()
            .find(|&&action| {
                self.bindings_for(action)
                    .iter()
                    .any(|kb| !kb.is_two_key_sequence() && kb == &probe)
            })
            .copied()
    }

    /// Match a 2-character unmodified drafting sequence (e.g. `('R', 'O')` -> `"RO"`).
    pub fn match_sequence(&self, first: char, second: char) -> Option<ShortcutAction> {
        let mut seq = String::with_capacity(2);
        seq.push(first.to_ascii_uppercase());
        seq.push(second.to_ascii_uppercase());
        let probe = Keybind::single(seq);
        ShortcutAction::ALL
            .iter()
            .find(|&&action| {
                self.bindings_for(action)
                    .iter()
                    .any(|kb| kb.is_two_key_sequence() && kb == &probe)
            })
            .copied()
    }

    /// Returns `true` if ANY assigned 2-key sequence begins with `first`.
    pub fn has_sequence_prefix(&self, first: char) -> bool {
        let up = first.to_ascii_uppercase();
        self.bindings.values().flatten().any(|kb| {
            kb.sequence_chars()
                .is_some_and(|(a, _)| a == up)
        })
    }
}

fn default_canvas_bg() -> String {
    PAPER_HEX.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub unit: UnitSystem,
    #[serde(default = "default_true")]
    pub snap: bool,
    #[serde(default)]
    pub snap_options: SnapOptions,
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
    #[serde(default = "default_true")]
    pub autosave_enabled: bool,
    #[serde(default)]
    pub autosave_interval: AutosaveInterval,
    #[serde(default)]
    pub ui_theme: UiTheme,
    #[serde(default = "default_canvas_bg")]
    pub canvas_bg_hex: String,
    #[serde(default)]
    pub keybinds: KeybindMap,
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
            snap_options: SnapOptions::default(),
            grid: true,
            grid_step_m: 0.5,
            show_labels: true,
            show_dims: true,
            show_area: true,
            show_annotations: true,
            text_size_step: DEFAULT_TEXT_SIZE_STEP,
            autosave_enabled: true,
            autosave_interval: AutosaveInterval::Instant,
            ui_theme: UiTheme::Dark,
            canvas_bg_hex: default_canvas_bg(),
            keybinds: KeybindMap::default(),
        }
    }
}

impl AppSettings {
    pub fn sanitize(&mut self) {
        if !self.grid_step_m.is_finite() || self.grid_step_m <= 0.0 {
            self.grid_step_m = 0.5;
        }
        self.text_size_step = self.text_size_step.clamp(1, TEXT_SIZE_STEPS as u8);
        self.autosave_interval.sanitize();
        self.canvas_bg_hex = normalize_hex(&self.canvas_bg_hex).unwrap_or_else(default_canvas_bg);
        self.keybinds.ensure_all_actions();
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

/// Interactive showcase projects illustrating the 3 geometric edge-case design decisions
/// plus a hands-on playground for Single-Vertex Fallback, Manual vs Auto Vertex Locks,
/// 3-click Rotate, and Perpendicular/Parallel OSNAPs.
pub fn edge_case_showcase_projects() -> Vec<Project> {
    let now = now_ms();

    let note = |pos: Vec2, content: &str, color: &str, bold: bool, tip: Option<(Vec2, Option<LeaderAttachment>)>| {
        let (has_leader, leader_tip, leader_attach) = match tip {
            Some((t, att)) => (true, Some(t), att),
            None => (false, None, None),
        };
        Annotation::new(
            color,
            2.0,
            AnnotationKind::Text {
                pos,
                content: content.into(),
                font_size: 12.0,
                bold,
                has_leader,
                leader_tip,
                leader_arrow: ArrowEnd::FilledArrow,
                leader_attach,
                leader_gap: 4.0,
                leader_text_attach: LeaderTextAttachment::Middle,
            },
        )
    };

    // =========================================================================
    // Project 1: Edge Case 1 — Removing a Vertex from an Area-Locked Free-Draw Room
    // =========================================================================
    let mut atrium = Footprint::new(
        "Pentagon Atrium",
        ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(0.0, 4.0),  // v0 bottom-left (manual Fixed)
                Vec2::new(6.0, 4.0),  // v1 bottom-right (manual Fixed)
                Vec2::new(6.0, 1.0),  // v2 right eave (manual AxisY)
                Vec2::new(3.0, -1.0), // v3 top peak (Unlocked -> remove this!)
                Vec2::new(0.0, 1.0),  // v4 left eave (manual AxisY)
            ],
        },
    );
    atrium.fill = Some("#C9D6BF".into());
    atrium.area_lock = true;
    atrium.area_target = Some(24.0);
    atrium.vertex_locks = vec![
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::Unlocked,
        VertexLock::AxisY,
    ];
    atrium.vertex_locks_manual = vec![true, true, true, false, true];
    let atrium_id = atrium.id.clone();

    // Side-by-side miniature visual previews of Option A vs Option C!
    let mut opt_a = Footprint::new(
        "Option A Preview\n(Auto-Solved)",
        ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(11.0, 4.0),
                Vec2::new(17.0, 4.0),
                Vec2::new(17.0, 0.0),
                Vec2::new(11.0, 0.0),
            ],
        },
    );
    opt_a.fill = Some("#D1FAE5".into());
    opt_a.area_lock = true;
    opt_a.area_target = Some(24.0);

    let mut opt_c = Footprint::new(
        "Option C Preview\n(New Target)",
        ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(19.0, 4.0),
                Vec2::new(25.0, 4.0),
                Vec2::new(25.0, 1.0),
                Vec2::new(19.0, 1.0),
            ],
        },
    );
    opt_c.fill = Some("#FEF3C7".into());
    opt_c.area_lock = true;
    opt_c.area_target = Some(18.0);

    let fl1_ec1 = Floor {
        id: new_id("fl"),
        name: "1. Locked Poly Vertex Removal".into(),
        rooms: vec![
            Presence::new(&atrium_id, PresenceRole::Occupied),
            Presence::new(&opt_a.id, PresenceRole::Occupied),
            Presence::new(&opt_c.id, PresenceRole::Occupied),
        ],
        annotations: vec![
            note(
                Vec2::new(3.0, -3.5),
                "TRY THIS (OPTION A IMPLEMENTED):\n1. Double-click 'Pentagon Atrium'\n2. Right-click this peak vertex -> Remove Vertex\n3. Eaves auto-rise to keep exact 24.00m² (Ctrl+Z restores)!",
                "#16A34A",
                true,
                Some((
                    Vec2::new(3.0, -1.0),
                    Some(LeaderAttachment {
                        fp_id: atrium_id.clone(),
                        mode: LeaderAnchorMode::Vertex { index: 3 },
                    }),
                )),
            ),
            note(
                Vec2::new(3.0, 6.2),
                "ACTIVE RULE (OPTION A):\nRemoving a vertex from an area-locked polygon auto-solves the remaining vertices\nto preserve exact 24.00m² (rejecting removal if remaining locks forbid a solution).",
                "#1B2530",
                false,
                None,
            ),
            note(
                Vec2::new(14.0, -1.6),
                "OPTION A:\nEaves rise to keep 24.00m²",
                "#16A34A",
                true,
                None,
            ),
            note(
                Vec2::new(22.0, -1.6),
                "OPTION C:\nShape stays cut, target -> 18.00m²",
                "#D97706",
                true,
                None,
            ),
        ],
    };

    let ec1 = Project {
        id: "edge_case_1_poly_vertex_removal".into(),
        name: "Edge Case 1 — Locked Poly Vertex Removal".into(),
        created_at_ms: now.saturating_sub(30_000),
        updated_at_ms: now.saturating_sub(3_000),
        categories: default_categories(),
        palette: Vec::new(),
        recents: Vec::new(),
        footprints: vec![atrium, opt_a, opt_c],
        floors: vec![fl1_ec1],
        glues: Vec::new(),
    };

    // =========================================================================
    // Project 2: Edge Case 2 — Pushing a Glued Wall into a 1-Ortho-Glued Locked Rect
    // =========================================================================
    let mut living_w = Footprint::new(
        "Living West",
        ShapeGeometry::Rect {
            x: 0.0,
            y: 3.0,
            w: 5.0,
            h: 3.0,
            rotation: 0.0,
        },
    );
    living_w.fill = Some("#BCCFDD".into());

    let mut kitchen_core = Footprint::new(
        "Locked Kitchen",
        ShapeGeometry::Rect {
            x: 5.0,
            y: 3.0,
            w: 5.0,
            h: 3.0,
            rotation: 0.0,
        },
    );
    kitchen_core.fill = Some("#C9D6BF".into());
    kitchen_core.area_lock = true;
    kitchen_core.area_target = Some(15.0);

    let mut pantry_n = Footprint::new(
        "Pantry North",
        ShapeGeometry::Rect {
            x: 5.0,
            y: 0.0,
            w: 5.0,
            h: 3.0,
            rotation: 0.0,
        },
    );
    pantry_n.fill = Some("#E6D3A3".into());

    let lw_id = living_w.id.clone();
    let kc_id = kitchen_core.id.clone();
    let pn_id = pantry_n.id.clone();

    // Floor 2 comparison: 3 walls glued (West + North + South glued; only East free -> MUST block)
    let mut living_w2 = Footprint::new(
        "Living West (3-Glued)",
        ShapeGeometry::Rect {
            x: 0.0,
            y: 3.0,
            w: 5.0,
            h: 3.0,
            rotation: 0.0,
        },
    );
    living_w2.fill = Some("#BCCFDD".into());
    let mut kitchen2 = Footprint::new(
        "Boxed Kitchen",
        ShapeGeometry::Rect {
            x: 5.0,
            y: 3.0,
            w: 5.0,
            h: 3.0,
            rotation: 0.0,
        },
    );
    kitchen2.fill = Some("#C9D6BF".into());
    kitchen2.area_lock = true;
    kitchen2.area_target = Some(15.0);
    let mut pantry2 = Footprint::new(
        "Pantry North (3-Glued)",
        ShapeGeometry::Rect {
            x: 5.0,
            y: 0.0,
            w: 5.0,
            h: 3.0,
            rotation: 0.0,
        },
    );
    pantry2.fill = Some("#E6D3A3".into());
    let mut patio2 = Footprint::new(
        "Patio South",
        ShapeGeometry::Rect {
            x: 5.0,
            y: 6.0,
            w: 5.0,
            h: 2.5,
            rotation: 0.0,
        },
    );
    patio2.fill = Some("#E3BFB3".into());
    let lw2_id = living_w2.id.clone();
    let k2_id = kitchen2.id.clone();
    let p2_id = pantry2.id.clone();
    let pt2_id = patio2.id.clone();

    let fl1_ec2 = Floor {
        id: new_id("fl"),
        name: "1. One Ortho Wall Glued".into(),
        rooms: vec![
            Presence::new(&lw_id, PresenceRole::Occupied),
            Presence::new(&kc_id, PresenceRole::Occupied),
            Presence::new(&pn_id, PresenceRole::Occupied),
        ],
        annotations: vec![
            note(
                Vec2::new(14.5, 4.5),
                "STEP 1 (WORKS TODAY):\nSelect 'Locked Kitchen' & drag this FREE East handle.\nSouth moves down to keep 15.00m² while North & West stay glued!",
                "#16A34A",
                true,
                Some((
                    Vec2::new(10.0, 4.5),
                    Some(LeaderAttachment {
                        fp_id: kc_id.clone(),
                        mode: LeaderAnchorMode::Edge { index: 1, t: 0.5 },
                    }),
                )),
            ),
            note(
                Vec2::new(2.2, 8.3),
                "STEP 2 (SOUTH COMPENSATES!):\nDrag THIS purple West seam (or Living West's East handle).\nFree South wall moves automatically to keep 15.00m² while North stays glued!\n(Switch to Floor 2 to see 3-walls-glued blocking.)",
                "#16A34A",
                true,
                Some((
                    Vec2::new(5.0, 4.5),
                    Some(LeaderAttachment {
                        fp_id: kc_id.clone(),
                        mode: LeaderAnchorMode::Edge { index: 3, t: 0.5 },
                    }),
                )),
            ),
        ],
    };

    let fl2_ec2 = Floor {
        id: new_id("fl"),
        name: "2. Three Walls Glued (Control)".into(),
        rooms: vec![
            Presence::new(&lw2_id, PresenceRole::Occupied),
            Presence::new(&k2_id, PresenceRole::Occupied),
            Presence::new(&p2_id, PresenceRole::Occupied),
            Presence::new(&pt2_id, PresenceRole::Occupied),
        ],
        annotations: vec![note(
            Vec2::new(7.5, -1.5),
            "CONTROL CASE: West, North, AND South are all glued.\nHere blocking IS strictly necessary because no free orthogonal wall exists!",
            "#2563EB",
            true,
            None,
        )],
    };

    let ec2 = Project {
        id: "edge_case_2_glued_rect_ortho_push".into(),
        name: "Edge Case 2 — Glued Locked Rect Push".into(),
        created_at_ms: now.saturating_sub(20_000),
        updated_at_ms: now.saturating_sub(2_000),
        categories: default_categories(),
        palette: Vec::new(),
        recents: Vec::new(),
        footprints: vec![
            living_w,
            kitchen_core,
            pantry_n,
            living_w2,
            kitchen2,
            pantry2,
            patio2,
        ],
        floors: vec![fl1_ec2, fl2_ec2],
        glues: vec![
            WallGlue::new(
                WallRef { fp_id: lw_id.clone(), edge_index: 1 },
                WallRef { fp_id: kc_id.clone(), edge_index: 3 },
            ),
            WallGlue::new(
                WallRef { fp_id: pn_id.clone(), edge_index: 2 },
                WallRef { fp_id: kc_id.clone(), edge_index: 0 },
            ),
            WallGlue::new(
                WallRef { fp_id: lw2_id, edge_index: 1 },
                WallRef { fp_id: k2_id.clone(), edge_index: 3 },
            ),
            WallGlue::new(
                WallRef { fp_id: p2_id, edge_index: 2 },
                WallRef { fp_id: k2_id.clone(), edge_index: 0 },
            ),
            WallGlue::new(
                WallRef { fp_id: pt2_id, edge_index: 0 },
                WallRef { fp_id: k2_id, edge_index: 2 },
            ),
        ],
    };

    // =========================================================================
    // Project 3: Edge Case 3 — Poly/Tri Target-Area Fallback + New Features Playground!
    // =========================================================================
    // Floor 1 Left Bay: 6-wall fully glued L-room where Pass 2 pushes East Flexible!
    let mut gal_l = Footprint::new(
        "Locked Gallery (L)",
        ShapeGeometry::L {
            x: 2.0,
            y: 2.0,
            w: 6.0,
            h: 4.0,
            leg_w: 2.0,
            leg_h: 2.0,
            rotation: 0.0,
        },
    );
    gal_l.fill = Some("#C9D6BF".into());
    gal_l.area_lock = true;
    gal_l.area_target = Some(16.0);

    let mut north_cap = Footprint::new(
        "North Studio",
        ShapeGeometry::Rect { x: 2.0, y: 0.0, w: 2.0, h: 2.0, rotation: 0.0 },
    );
    north_cap.fill = Some("#E6D3A3".into());
    north_cap.area_lock = true;
    north_cap.area_target = Some(4.0);

    let mut notch_cap = Footprint::new(
        "Notch Court",
        ShapeGeometry::Rect { x: 4.0, y: 2.0, w: 4.0, h: 2.0, rotation: 0.0 },
    );
    notch_cap.fill = Some("#CFC0D9".into());
    notch_cap.area_lock = true;
    notch_cap.area_target = Some(8.0);

    let mut south_cap = Footprint::new(
        "South Hall",
        ShapeGeometry::Rect { x: 2.0, y: 6.0, w: 6.0, h: 2.0, rotation: 0.0 },
    );
    south_cap.fill = Some("#BCCFDD".into());
    south_cap.area_lock = true;
    south_cap.area_target = Some(12.0);

    let mut west_cap = Footprint::new(
        "West Alcove",
        ShapeGeometry::Rect { x: 0.0, y: 2.0, w: 2.0, h: 4.0, rotation: 0.0 },
    );
    west_cap.fill = Some("#E3BFB3".into());
    west_cap.area_lock = true;
    west_cap.area_target = Some(8.0);

    let mut east_flex = Footprint::new(
        "East Flexible",
        ShapeGeometry::Rect { x: 8.0, y: 4.0, w: 3.0, h: 2.0, rotation: 0.0 },
    );
    east_flex.fill = Some("#D1FAE5".into());

    // Floor 1 Right Bay: Glued Poly & Glued Tri with Fixed vertices touching unlocked neighbor rooms!
    let mut vault_poly = Footprint::new(
        "Locked Vault (Poly)",
        ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(15.0, 2.0),
                Vec2::new(19.0, 2.0),
                Vec2::new(19.0, 6.0),
                Vec2::new(15.0, 6.0),
                Vec2::new(14.0, 4.0),
            ],
        },
    );
    vault_poly.fill = Some("#C9D6BF".into());
    vault_poly.area_lock = true;
    vault_poly.area_target = Some(18.0);
    vault_poly.vertex_locks = vec![VertexLock::Fixed; 5];
    vault_poly.vertex_locks_manual = vec![true; 5];

    let mut flex_buf = Footprint::new(
        "Flexible Buffer",
        ShapeGeometry::Rect { x: 19.0, y: 2.0, w: 3.0, h: 4.0, rotation: 0.0 },
    );
    flex_buf.fill = Some("#D1FAE5".into());

    let mut sun_tri = Footprint::new(
        "Sunroom (Tri · Auto Locks)",
        ShapeGeometry::Tri {
            v: [
                Vec2::new(15.0, 10.0),
                Vec2::new(19.0, 10.0),
                Vec2::new(17.0, 7.0),
            ],
        },
    );
    sun_tri.fill = Some("#E6D3A3".into());
    sun_tri.area_lock = true;
    sun_tri.area_target = Some(6.0);
    // Auto-inferred locks (`manual = false`): Pass 2 may overwrite these to push Terrace!
    sun_tri.vertex_locks = vec![VertexLock::Fixed; 3];
    sun_tri.vertex_locks_manual = vec![false; 3];

    let mut terrace = Footprint::new(
        "Terrace",
        ShapeGeometry::Rect { x: 15.0, y: 10.0, w: 4.0, h: 2.5, rotation: 0.0 },
    );
    terrace.fill = Some("#BCCFDD".into());

    let gal_id = gal_l.id.clone();
    let nc_id = north_cap.id.clone();
    let notch_id = notch_cap.id.clone();
    let sc_id = south_cap.id.clone();
    let wc_id = west_cap.id.clone();
    let ef_id = east_flex.id.clone();
    let vp_id = vault_poly.id.clone();
    let fb_id = flex_buf.id.clone();
    let st_id = sun_tri.id.clone();
    let ter_id = terrace.id.clone();

    // Floor 2: Hands-On Playground for TODAY'S New Features!
    // 1) Exact Single-Vertex-Area-Fallback.md L-polygon (Case 1: drag A=(0,0) -> (0,1), C=AxisY, D=AxisX!)
    let mut svf_poly = Footprint::new(
        "Fallback Demo (34m²)",
        ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(0.0, 0.0), // A: Unlocked (drag down to (0,1)!)
                Vec2::new(8.0, 0.0), // B: manual Fixed
                Vec2::new(8.0, 3.0), // C: manual AxisY
                Vec2::new(5.0, 3.0), // D: manual AxisX
                Vec2::new(5.0, 5.0), // E: manual Fixed
                Vec2::new(0.0, 5.0), // F: manual Fixed
            ],
        },
    );
    svf_poly.fill = Some("#C9D6BF".into());
    svf_poly.area_lock = true;
    svf_poly.area_target = Some(34.0);
    svf_poly.vertex_locks = vec![
        VertexLock::Unlocked,
        VertexLock::Fixed,
        VertexLock::AxisY,
        VertexLock::AxisX,
        VertexLock::Fixed,
        VertexLock::Fixed,
    ];
    svf_poly.vertex_locks_manual = vec![false, true, true, true, true, true];
    let svf_id = svf_poly.id.clone();

    // 2) 35°-rotated architectural wing for testing Perpendicular (⊥), Parallel (//), and 3-click Rotate!
    let mut guide_wing = Footprint::new(
        "35° Guide Wing",
        ShapeGeometry::Rect {
            x: 13.0,
            y: 1.0,
            w: 6.0,
            h: 2.5,
            rotation: 35.0_f64.to_radians(),
        },
    );
    guide_wing.fill = Some("#BCCFDD".into());
    let gw_id = guide_wing.id.clone();

    // 3) Movable studio beside the 35° wing for dragging parallel/perpendicular & 3-click Rotate!
    let mut movable_studio = Footprint::new(
        "Rotate / Snap Studio",
        ShapeGeometry::Rect {
            x: 12.0,
            y: 6.5,
            w: 4.0,
            h: 2.5,
            rotation: 0.0,
        },
    );
    movable_studio.fill = Some("#E6D3A3".into());
    let ms_id = movable_studio.id.clone();

    // 4) Manual vs Auto vertex lock triangle: v0 manually Fixed, v1/v2 auto!
    let mut lock_tri = Footprint::new(
        "Manual Lock Tri",
        ShapeGeometry::Tri {
            v: [
                Vec2::new(2.0, 9.0),
                Vec2::new(6.0, 9.0),
                Vec2::new(4.0, 6.5),
            ],
        },
    );
    lock_tri.fill = Some("#CFC0D9".into());
    lock_tri.vertex_locks = vec![VertexLock::Fixed, VertexLock::Unlocked, VertexLock::Unlocked];
    lock_tri.vertex_locks_manual = vec![true, false, false];
    let lt_id = lock_tri.id.clone();

    let fl1_ec3 = Floor {
        id: new_id("fl"),
        name: "1. L vs Poly/Tri Fallback".into(),
        rooms: vec![
            Presence::new(&gal_id, PresenceRole::Occupied),
            Presence::new(&nc_id, PresenceRole::Occupied),
            Presence::new(&notch_id, PresenceRole::Occupied),
            Presence::new(&sc_id, PresenceRole::Occupied),
            Presence::new(&wc_id, PresenceRole::Occupied),
            Presence::new(&ef_id, PresenceRole::Occupied),
            Presence::new(&vp_id, PresenceRole::Occupied),
            Presence::new(&fb_id, PresenceRole::Occupied),
            Presence::new(&st_id, PresenceRole::Occupied),
            Presence::new(&ter_id, PresenceRole::Occupied),
        ],
        annotations: vec![
            note(
                Vec2::new(5.5, -2.0),
                "LEFT BAY — L-ROOM PASS 2 (WORKS):\nSelect 'Locked Gallery (L)' -> set Target Area = 18 m².\nAll 6 walls are glued, so Pass 2 pushes UNLOCKED 'East Flexible'!",
                "#16A34A",
                true,
                Some((
                    Vec2::new(4.0, 4.0),
                    Some(LeaderAttachment {
                        fp_id: gal_id.clone(),
                        mode: LeaderAnchorMode::Center,
                    }),
                )),
            ),
            note(
                Vec2::new(18.0, -1.6),
                "RIGHT BAY — MANUAL vs AUTO LOCKS ON POLY & TRI:\n• 'Locked Vault (Poly)' has MANUAL Fixed locks -> target 22m² is 100% BLOCKED!\n• 'Sunroom (Tri)' has AUTO locks -> target 9m² overwrites auto locks & pushes Terrace!",
                "#2563EB",
                true,
                Some((
                    Vec2::new(19.0, 4.0),
                    Some(LeaderAttachment {
                        fp_id: vp_id.clone(),
                        mode: LeaderAnchorMode::Edge { index: 1, t: 0.5 },
                    }),
                )),
            ),
        ],
    };

    let fl2_ec3 = Floor {
        id: new_id("fl"),
        name: "2. New Features Playground".into(),
        rooms: vec![
            Presence::new(&svf_id, PresenceRole::Occupied),
            Presence::new(&gw_id, PresenceRole::Occupied),
            Presence::new(&ms_id, PresenceRole::Occupied),
            Presence::new(&lt_id, PresenceRole::Occupied),
        ],
        annotations: vec![
            note(
                Vec2::new(4.0, -2.2),
                "1. SINGLE-VERTEX FALLBACK (from spec):\nDouble-click 'Fallback Demo' -> drag top-left corner A down to (0,1).\nSimultaneous quadratic has negative discriminant (-1.44),\nso fallback smoothly moves C up to (8, 5.67) keeping exact 34.00m²!",
                "#16A34A",
                true,
                Some((
                    Vec2::new(0.0, 0.0),
                    Some(LeaderAttachment {
                        fp_id: svf_id.clone(),
                        mode: LeaderAnchorMode::Vertex { index: 0 },
                    }),
                )),
            ),
            note(
                Vec2::new(16.0, -2.2),
                "2. PERPENDICULAR (⊥), PARALLEL (//), INTERSECTION (×) & ROTATION SNAP:\n• Click ▲ beside 'Snap' at bottom to toggle Intersection (×) & every OSNAP\n• Drag or Rotate 'Rotate / Snap Studio' (handle OR press O) near this 35° wing:\n  walls snap Parallel/Perp to the 35° wing, and cursor snaps to vertices & intersections!",
                "#2563EB",
                true,
                Some((
                    Vec2::new(16.0, 2.25),
                    Some(LeaderAttachment {
                        fp_id: gw_id.clone(),
                        mode: LeaderAnchorMode::Center,
                    }),
                )),
            ),
            note(
                Vec2::new(4.0, 11.0),
                "3. MANUAL VS AUTO LOCKS:\nVertex 1 (left) is MANUALLY locked (Fixed).\nMove this triangle anywhere -> V1 stays Fixed forever, while auto locks update!",
                "#7C3AED",
                true,
                Some((
                    Vec2::new(2.0, 9.0),
                    Some(LeaderAttachment {
                        fp_id: lt_id.clone(),
                        mode: LeaderAnchorMode::Vertex { index: 0 },
                    }),
                )),
            ),
        ],
    };

    let ec3 = Project {
        id: "edge_case_3_poly_tri_fallback_and_lab".into(),
        name: "Edge Case 3 — Poly/Tri Fallback & New Tools Lab".into(),
        created_at_ms: now.saturating_sub(10_000),
        updated_at_ms: now.saturating_sub(1_000),
        categories: default_categories(),
        palette: Vec::new(),
        recents: Vec::new(),
        footprints: vec![
            gal_l,
            north_cap,
            notch_cap,
            south_cap,
            west_cap,
            east_flex,
            vault_poly,
            flex_buf,
            sun_tri,
            terrace,
            svf_poly,
            guide_wing,
            movable_studio,
            lock_tri,
        ],
        floors: vec![fl1_ec3, fl2_ec3],
        glues: vec![
            WallGlue::new(
                WallRef { fp_id: gal_id.clone(), edge_index: 0 },
                WallRef { fp_id: nc_id, edge_index: 2 },
            ),
            WallGlue::new(
                WallRef { fp_id: gal_id.clone(), edge_index: 1 },
                WallRef { fp_id: notch_id.clone(), edge_index: 3 },
            ),
            WallGlue::new(
                WallRef { fp_id: gal_id.clone(), edge_index: 2 },
                WallRef { fp_id: notch_id, edge_index: 2 },
            ),
            WallGlue::new(
                WallRef { fp_id: gal_id.clone(), edge_index: 3 },
                WallRef { fp_id: ef_id, edge_index: 3 },
            ),
            WallGlue::new(
                WallRef { fp_id: gal_id.clone(), edge_index: 4 },
                WallRef { fp_id: sc_id, edge_index: 0 },
            ),
            WallGlue::new(
                WallRef { fp_id: gal_id, edge_index: 5 },
                WallRef { fp_id: wc_id, edge_index: 1 },
            ),
            WallGlue::new(
                WallRef { fp_id: vp_id, edge_index: 1 },
                WallRef { fp_id: fb_id, edge_index: 3 },
            ),
            WallGlue::new(
                WallRef { fp_id: st_id, edge_index: 0 },
                WallRef { fp_id: ter_id, edge_index: 0 },
            ),
        ],
    };

    // =========================================================================
    // Project 4: Edge Case 18 — Shared Multi-Floor Footprint with Incompatible Contacts (Option B)
    // =========================================================================
    let mut shared_atrium = Footprint::new(
        "Shared Atrium (Poly)",
        ShapeGeometry::Poly {
            pts: vec![
                Vec2::new(4.0, 2.0), // v0 = Corner P (auto: touches Horizontal wall on F1 AND Vertical wall on F2 -> Option B intersects to Fixed!)
                Vec2::new(8.0, 2.0), // v1: manual Fixed
                Vec2::new(8.0, 6.0), // v2: manual Fixed
                Vec2::new(4.0, 6.0), // v3: manual Unlocked (control!)
                Vec2::new(2.0, 4.0), // v4: manual Fixed
            ],
        },
    );
    shared_atrium.fill = Some("#C9D6BF".into());
    shared_atrium.area_lock = true;
    shared_atrium.area_target = Some(20.0);
    shared_atrium.vertex_locks = vec![
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::Fixed,
        VertexLock::Unlocked,
        VertexLock::Fixed,
    ];
    shared_atrium.vertex_locks_manual = vec![false, true, true, true, true];

    // Floor 1 only: Horizontal wall passing through Corner P = (4, 2) from (0, 2) to (6, 2)
    let mut f1_hall = Footprint::new(
        "Ground Hall (F1 Only)",
        ShapeGeometry::Rect {
            x: 0.0,
            y: 0.0,
            w: 6.0,
            h: 2.0,
            rotation: 0.0,
        },
    );
    f1_hall.fill = Some("#BCCFDD".into());

    // Floor 2 only: Vertical wall passing through Corner P = (4, 2) from (4, -0.5) to (4, 3.5)
    let mut f2_wing = Footprint::new(
        "Upper Wing (F2 Only)",
        ShapeGeometry::Rect {
            x: 1.5,
            y: -0.5,
            w: 2.5,
            h: 4.0,
            rotation: 0.0,
        },
    );
    f2_wing.fill = Some("#E6D3A3".into());

    let sa_id = shared_atrium.id.clone();
    let f1h_id = f1_hall.id.clone();
    let f2w_id = f2_wing.id.clone();

    let fl1_ec18 = Floor {
        id: new_id("fl"),
        name: "1. Floor 1 (Horizontal Wall)".into(),
        rooms: vec![
            Presence::new(&f1h_id, PresenceRole::Occupied),
            Presence::new(&sa_id, PresenceRole::Occupied),
        ],
        annotations: vec![
            note(
                Vec2::new(6.5, -1.8),
                "EDGE CASE 18 — SHARED FOOTPRINT ACROSS FLOORS (OPTION B ACTIVE):\nCorner P (4, 2) of 'Shared Atrium' touches a HORIZONTAL wall on Floor 1\nAND a VERTICAL wall upstairs on Floor 2.\n\nCross-Floor Intersection (Option B) combines contacts across ALL floors where\nthis shared footprint appears, automatically inferring Corner P = Fixed so\nmoving or editing on Floor 1 cannot accidentally break alignment on Floor 2!",
                "#2563EB",
                true,
                Some((
                    Vec2::new(4.0, 2.0),
                    Some(LeaderAttachment {
                        fp_id: sa_id.clone(),
                        mode: LeaderAnchorMode::Vertex { index: 0 },
                    }),
                )),
            ),
            note(
                Vec2::new(6.0, 7.6),
                "DRAG THIS MANUAL UNLOCKED VERTEX (control):\nCorner P stays Fixed across both floors while this vertex glides along its iso-area rail.",
                "#16A34A",
                true,
                Some((
                    Vec2::new(4.0, 6.0),
                    Some(LeaderAttachment {
                        fp_id: sa_id.clone(),
                        mode: LeaderAnchorMode::Vertex { index: 3 },
                    }),
                )),
            ),
        ],
    };

    let fl2_ec18 = Floor {
        id: new_id("fl"),
        name: "2. Floor 2 (Vertical Wall)".into(),
        rooms: vec![
            Presence::new(&f2w_id, PresenceRole::Occupied),
            Presence::new(&sa_id, PresenceRole::Occupied),
        ],
        annotations: vec![note(
            Vec2::new(8.2, -1.2),
            "FLOOR 2 VIEW OF THE EXACT SAME SHARED FOOTPRINT:\nCorner P (4, 2) touches Upper Wing's VERTICAL East wall here AND Ground Hall's\nHORIZONTAL South wall downstairs, so Option B locks Corner P to Fixed on both floors.\nDeleting either neighbor relaxes Corner P back to the single remaining floor's axis!",
            "#7C3AED",
            true,
            Some((
                Vec2::new(4.0, 2.0),
                Some(LeaderAttachment {
                    fp_id: sa_id.clone(),
                    mode: LeaderAnchorMode::Vertex { index: 0 },
                }),
            )),
        )],
    };

    let ec18 = Project {
        id: "edge_case_18_multifloor_shared_locks".into(),
        name: "Edge Case 18 — Shared Multi-Floor Auto Locks".into(),
        created_at_ms: now.saturating_sub(5_000),
        updated_at_ms: now.saturating_sub(500),
        categories: default_categories(),
        palette: Vec::new(),
        recents: Vec::new(),
        footprints: vec![shared_atrium, f1_hall, f2_wing],
        floors: vec![fl1_ec18, fl2_ec18],
        glues: Vec::new(),
    };

    vec![ec1, ec2, ec3, ec18]
}
