//! Unified application messages for Architect.io.

use architect_core::editor::{FreeDrawSnapOverride, LayerAction, MediaOrderAction, Tool};
use architect_core::export::{
    ExportFormat, ExportScope, PageOrientation, PageSizePreset, PaperUnit, PngScale,
};
use architect_core::model::{
    ArrowEnd, AutosaveInterval, Keybind, LeaderTextAttachment, PresenceRole, Project,
    ShortcutAction, ShortcutCategory, SnapOptionKind, SymbolKind, UiTheme, VertexLock,
};
use architect_core::units::{format_grid_step, UnitSystem};
use iced::widget::text_editor;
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
pub enum ExportScaleChoice {
    Auto(String),
    Preset(u32),
    Custom,
}

impl fmt::Display for ExportScaleChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportScaleChoice::Auto(lbl) => write!(f, "Auto (Fit — {lbl})"),
            ExportScaleChoice::Preset(n) => write!(f, "1:{n}"),
            ExportScaleChoice::Custom => f.write_str("Custom…"),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Appearance,
    Keybinds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeybindFilter {
    #[default]
    All,
    Assigned,
    NotDefined,
    Category(ShortcutCategory),
}

impl KeybindFilter {
    pub const ALL: &'static [KeybindFilter] = &[
        KeybindFilter::All,
        KeybindFilter::Assigned,
        KeybindFilter::NotDefined,
        KeybindFilter::Category(ShortcutCategory::Tools),
        KeybindFilter::Category(ShortcutCategory::Annotations),
        KeybindFilter::Category(ShortcutCategory::Edit),
        KeybindFilter::Category(ShortcutCategory::File),
        KeybindFilter::Category(ShortcutCategory::View),
    ];
}

impl fmt::Display for KeybindFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            KeybindFilter::All => f.write_str("All"),
            KeybindFilter::Assigned => f.write_str("All Defined"),
            KeybindFilter::NotDefined => f.write_str("All Not Defined"),
            KeybindFilter::Category(cat) => f.write_str(cat.label()),
        }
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
    RotationDeg,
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
    ManualSave,
    ToggleHelp(bool),
    ToggleSettingsModal(bool),
    SelectSettingsTab(SettingsTab),
    ToggleAutosave(bool),
    SetAutosaveInterval(AutosaveInterval),
    CustomAutosaveSecsChanged(String),
    CommitCustomAutosaveSecs,
    SetUiTheme(UiTheme),
    SetCanvasBgPreset(String),
    CanvasBgHexChanged(String),
    ResetCanvasBg,
    KeybindSearchChanged(String),
    KeybindFilterChanged(KeybindFilter),
    SelectKeybindAction(ShortcutAction),
    SelectKeybindChip(Keybind),
    ToggleKeybindCapture,
    ClearCapturedKeybind,
    AssignCapturedKeybind,
    RemoveSelectedKeybind,
    ResetSelectedKeybind,
    ResetAllKeybinds,
    RetrySave,
    SaveCopyDialog,
    ProjectCopySaved(Result<Option<String>, String>),

    // --- Export (PDF / PNG / SVG) ---
    ToggleExportModal(bool),
    SetExportFormat(ExportFormat),
    SetExportScope(ExportScope),
    SetExportPngScale(PngScale),
    SetExportPagePreset(PageSizePreset),
    SetExportPageOrientation(PageOrientation),
    SetExportCustomPaperUnit(PaperUnit),
    ExportCustomPageWidthChanged(String),
    ExportCustomPageHeightChanged(String),
    SetExportScaleChoice(ExportScaleChoice),
    ExportCustomScaleChanged(String),
    ToggleExportGrid(bool),
    ToggleExportTitleBlock(bool),
    ToggleExportTrace(bool),
    ToggleExportLockBadges(bool),
    ToggleExportAnnotations(bool),
    OpenExportPreview,
    CloseExportPreview,
    ExportPreviewPage(usize),
    ExportPreviewPan {
        dx: f64,
        dy: f64,
    },
    ExportPreviewWheelZoom {
        factor: f64,
        cursor_x: f64,
        cursor_y: f64,
        canvas_w: f64,
        canvas_h: f64,
        sheet_w: f64,
        sheet_h: f64,
    },
    ExportPreviewZoomIn,
    ExportPreviewZoomOut,
    ExportPreviewFit,
    RunExportDialog,
    ExportFinished(Result<Option<String>, String>),

    // --- Tool Rail & Status Bar ---
    SelectTool(Tool),
    ToggleSnap(bool),
    ToggleSnapMenu,
    CloseSnapMenu,
    ToggleSnapOption(SnapOptionKind),
    SetAllSnapOptions(bool),
    NoOp,
    ToggleGrid(bool),
    ToggleLabels(bool),
    ToggleDims(bool),
    ToggleArea(bool),
    ToggleAnnotations(bool),
    ToggleTraceBelow(bool),
    IncreaseTextSize,
    DecreaseTextSize,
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
    CanvasRightClick {
        x: f32,
        y: f32,
        shift: bool,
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
    InlineAnnotTextAction(text_editor::Action),
    CommitInlineAnnotText,
    CancelInlineAnnotText,

    // --- Copy & Paste (ghost outline placement) ---
    CopySelection,
    StartPaste,

    // --- Single-Vertex Free-Draw Snap Overrides (Shift + Right-Click & Mid Between 2 Points) ---
    SelectFreeDrawSnapOverride(Option<FreeDrawSnapOverride>),
    CloseFreeDrawSnapMenu,

    // --- Imported Media (PDF / PNG / JPG Annotations) ---
    OpenImportMedia,
    ImportMediaPrevPage,
    ImportMediaNextPage,
    ImportMediaConfirm,
    ImportMediaCancel,
    SetMediaTransparency(f64),
    ReorderMedia(MediaOrderAction),
    BeginMediaScale,
    MediaScaleDistChanged(String),
    SubmitMediaScaleDist,
    CancelMediaScale,

    // --- Save-Failure Leave Prompt (Edge Case 2) & Floor-Orphan Confirm (Edge Case 19) ---
    UnsavedRetrySave,
    UnsavedSaveCopyAs,
    UnsavedDiscardAndLeave,
    UnsavedCancelLeave,
    ConfirmDeleteFloorOrphan,
    CancelDeleteFloorOrphan,

    // --- Properties Panel Apply / Hover Exit ---
    ApplyInspectorChanges,
    InspectorPointerExited,

    // --- Free-Draw Polygon Vertex Editing ---
    EnterPolyVertexEdit,
    ExitPolyVertexEdit,
    PolyMenuInsertVertex {
        fp_id: String,
        after_idx: usize,
        world_x: f64,
        world_y: f64,
    },
    PolyMenuRemoveVertex {
        fp_id: String,
        vertex_idx: usize,
    },
    SetVertexLock {
        fp_id: String,
        vertex_idx: usize,
        lock: VertexLock,
    },
    SetVertexLockAutomatic {
        fp_id: String,
        vertex_idx: usize,
    },
    StartCustomAxisPick {
        fp_id: String,
        vertex_idx: usize,
    },
    CancelCustomAxisPick,
    LineMenuInsertVertex {
        annot_id: String,
        after_idx: usize,
        world_x: f64,
        world_y: f64,
    },
    LineMenuRemoveVertex {
        annot_id: String,
        vertex_idx: usize,
    },
    ClosePolyContextMenu,

    // --- Per-Floor Annotations ---
    SetAnnotColor(String),
    AnnotHexChanged(String),
    SetAnnotStrokeWidth(f64),
    SetAnnotLineStartArrow(ArrowEnd),
    SetAnnotLineEndArrow(ArrowEnd),
    ToggleAnnotLineDashed(bool),
    AnnotTextEditorAction(text_editor::Action),
    SetAnnotTextSize(f64),
    ToggleAnnotTextBold(bool),
    ToggleAnnotTextLeader(bool),
    SetAnnotTextLeaderArrow(ArrowEnd),
    AnnotLeaderGapChanged(String),
    SetAnnotLeaderTextAttach(LeaderTextAttachment),
    DetachAnnotTextLeader,
    SetAnnotSymbolKind(SymbolKind),
    ToggleAnnotSymbolFilled(bool),
    AnnotSymbolRotChanged(String),
    DeleteSelectedAnnotation,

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
    AssignCategory(CategoryChoice),
    GeomFieldChanged(GeomFieldKey, String),
    ToggleAreaLock(bool),
    AreaTargetChanged(String),
    UnglueWall(String),
    UnglueAllForRoom(String),
    ToggleRoomShowLabel(bool),
    ToggleRoomShowDims(bool),
    ToggleRoomShowArea(bool),
    ResetRoomLabelPosition,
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
