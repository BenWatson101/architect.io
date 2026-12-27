//! Unified application messages for Architect.io.

use architect_core::editor::{LayerAction, Tool};
use architect_core::export::{ExportFormat, ExportScope, PngScale};
use architect_core::model::{PresenceRole, Project};
use architect_core::units::{format_grid_step, UnitSystem};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum GridChoice {
    Preset(f64, UnitSystem),
    CurrentCustom(f64, UnitSystem),
    CustomOption,
}

impl Eq for GridChoice {}

impl fmt::Display for GridChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            GridChoice::Preset(m, unit) => f.write_str(&format_grid_step(m, unit)),
            GridChoice::CurrentCustom(m, unit) => {
                write!(f, "{} (custom)", format_grid_step(m, unit))
            }
            GridChoice::CustomOption => f.write_str("Custom…"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryChoice {
    pub id: Option<String>,
    pub name: String,
}

impl fmt::Display for CategoryChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GeomFieldKey {
    RectX,
    RectY,
    RectW,
    RectH,
    CircleCx,
    CircleCy,
    CircleR,
    TriX(usize),
    TriY(usize),
    LX,
    LY,
    LW,
    LH,
    LLegW,
    LLegH,
}

#[derive(Debug, Clone)]
pub enum Message {
    // --- Register (Home) ---
    ToggleCreateForm(bool),
    CreateNameChanged(String),
    SubmitCreateProject,
    OpenProject(String),
    StartRenameProjectRow(String),
    RenameProjectRowChanged(String),
    CommitRenameProjectRow,
    CancelRenameProjectRow,
    AskDeleteProject(String),
    ConfirmDeleteProject(String),
    CancelDeleteProject,
    ResetDemoProjects,
    ImportProjectDialog,
    ProjectImported(Result<Option<Project>, String>),

    // --- Editor Header & Floors ---
    BackToRegister,
    StartRenameActiveProject,
    ActiveProjectNameChanged(String),
    CommitRenameActiveProject,
    CancelRenameActiveProject,
    SwitchFloor(String),
    AddFloor,
    StartRenameFloor(String),
    RenameFloorChanged(String),
    CommitRenameFloor,
    CancelRenameFloor,
    AskDeleteFloor,
    ConfirmDeleteFloor,
    CancelDeleteFloor,
    ChangeUnit(UnitSystem),
    Undo,
    Redo,
    ToggleHelp(bool),
    RetrySave,
    SaveCopyDialog,
    ProjectCopySaved(Result<Option<String>, String>),

    // --- Export (PDF / PNG / SVG) ---
    ToggleExportModal(bool),
    SetExportFormat(ExportFormat),
    SetExportScope(ExportScope),
    SetExportPngScale(PngScale),
    ToggleExportGrid(bool),
    ToggleExportTitleBlock(bool),
    ToggleExportTrace(bool),
    ToggleExportLockBadges(bool),
    RunExportDialog,
    ExportFinished(Result<Option<String>, String>),

    // --- Tool Rail & Status Bar ---
    SelectTool(Tool),
    ToggleSnap(bool),
    ToggleGrid(bool),
    ToggleLabels(bool),
    ToggleDims(bool),
    ToggleTraceBelow(bool),
    SelectGridChoice(GridChoice),
    CustomGridChanged(String),
    CommitCustomGrid,
    CancelCustomGrid,
    ZoomIn,
    ZoomOut,
    ZoomFit,

    // --- Canvas Interactions ---
    CanvasPointerDown {
        x: f32,
        y: f32,
        ctrl: bool,
        middle: bool,
        canvas_w: f32,
        canvas_h: f32,
    },
    CanvasPointerMove {
        x: f32,
        y: f32,
        canvas_w: f32,
        canvas_h: f32,
    },
    CanvasPointerUp,
    CanvasDoubleClick {
        x: f32,
        y: f32,
        canvas_w: f32,
        canvas_h: f32,
    },
    CanvasScroll {
        x: f32,
        y: f32,
        delta_y: f32,
        canvas_w: f32,
        canvas_h: f32,
    },
    CanvasCursorLeft,
    CanvasBoundsObserved {
        w: f32,
        h: f32,
    },
    InlineCanvasLabelChanged(String),
    CommitInlineCanvasLabel,
    CancelInlineCanvasLabel,

    // --- Inspector: Floor / Rooms / Categories ---
    InspectorRoomClick {
        presence_id: String,
    },
    InspectorRoomHover(Option<String>),
    NewCategoryNameChanged(String),
    AddCategory,
    StartRenameCategory(String),
    RenameCategoryChanged(String),
    CommitRenameCategory,
    CancelRenameCategory,
    ToggleCategoryColorPopover(String),
    SetCategoryColor(String, Option<String>),
    CategoryHexChanged(String),
    CommitCategoryHex(String),
    DeleteCategory(String),

    // --- Inspector: Selected Room ---
    RoomLabelChanged(String),
    CommitRoomLabel,
    AssignCategory(CategoryChoice),
    GeomFieldChanged(GeomFieldKey, String),
    CommitGeomField(GeomFieldKey),
    ToggleAreaLock(bool),
    AreaTargetChanged(String),
    CommitAreaTarget,
    ToggleRoomShowLabel(bool),
    ToggleRoomShowDims(bool),
    DuplicateRoom,
    ReorderLayer(LayerAction),

    // --- Inspector: Fill Palette & Custom HSV Picker ---
    ToggleFillPopover,
    ApplyFillSwatch(Option<String>),
    RemoveSavedPaletteColor(String),
    OpenCustomColorPicker,
    PickerSvChanged(f32, f32),
    PickerHueChanged(f32),
    PickerHexChanged(String),
    PickerRgbChanged(u8, String),
    SavePickerColorToPalette,
    ApplyCustomColorPicker,
    CancelCustomColorPicker,

    // --- Inspector: Multi-Floor Presences (Option B) ---
    ChangePresenceRole {
        floor_id: String,
        presence_id: String,
        role: PresenceRole,
    },
    ToggleShowOtherFloorsPicker,
    ToggleOtherFloorCheck(String, bool),
    ChangeOtherFloorRole(String, PresenceRole),
    ApplyShowOtherFloors,
    AskRemoveFromCurrentFloor,
    ConfirmRemoveFromCurrentFloor,
    CancelRemoveFromCurrentFloor,
    DeleteSelectedFromFloor,
    DeleteRoomEverywhere,

    // --- System / Global ---
    KeyboardEvent {
        event: iced::keyboard::Event,
        captured: bool,
    },
    Tick,
    WindowCloseRequested(iced::window::Id),
    DismissToast,
    Noop,
}
