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
}

impl ShapeKind {
    pub fn display_name(self) -> &'static str {
        match self {
            ShapeKind::Rect => "Rectangle",
            ShapeKind::Circle => "Circle",
            ShapeKind::Tri => "Triangle",
            ShapeKind::L => "L-Room",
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
    },
    Circle {
        cx: f64,
        cy: f64,
        r: f64,
    },
    Tri {
        v: [Vec2; 3],
    },
    /// Axis-aligned L-shaped room: vertical arm on the left, horizontal arm on the bottom,
    /// notch at upper right. Every arm and both notch spans >= MIN_DIM.
    L {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        leg_w: f64,
        leg_h: f64,
    },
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
        }
    }
}

/// Floor containing a back-to-front ordered list of room Presences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Floor {
    pub id: String,
    pub name: String,
    pub rooms: Vec<Presence>,
}

impl Floor {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: new_id("fl"),
            name: name.into(),
            rooms: Vec::new(),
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
        }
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
        }
    }
}

impl AppSettings {
    pub fn sanitize(&mut self) {
        if !self.grid_step_m.is_finite() || self.grid_step_m <= 0.0 {
            self.grid_step_m = 0.5;
        }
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
    };

    let roof_floor = Floor {
        id: new_id("fl"),
        name: "Roof terrace".into(),
        rooms: vec![Presence::new(&roof_garden.id, PresenceRole::Occupied)],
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
    };

    // 2. Studio Annex
    let workshop = Footprint::new(
        "Workshop",
        ShapeGeometry::Rect {
            x: 1.5,
            y: 1.5,
            w: 6.0,
            h: 4.0,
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
        },
    );
    boathall.category_id = Some(storage_cat.id.clone());
    let boathouse_floor = Floor {
        id: new_id("fl"),
        name: "Ground floor".into(),
        rooms: vec![Presence::new(&boathall.id, PresenceRole::Occupied)],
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
    };

    vec![hillside, annex, boathouse]
}
