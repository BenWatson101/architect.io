//! Architect.io — Standalone Native Rust Floor-Plan Editor (Iced 0.14).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod canvas_view;
mod chrome_views;
mod color_picker;
mod export_preview;
mod icons;
mod inspector_view;
mod messages;
mod register_view;
mod theme;
mod thumbnail;

use architect_core::color::{
    hex_to_rgb, hsv_to_rgb, is_low_contrast_against_ink, is_low_contrast_hysteresis,
    normalize_hex, rgb_to_hex, rgb_to_hsv,
};
use architect_core::editor::{EditorState, GeometryNumericEdit, Toast, Tool};
use architect_core::export::{
    analyze_export_layout, export_separate_files_to_dir, export_to_file, parse_scale_denominator,
    ExportOptions, ExportScale, ExportScope, PageSizePreset,
};
use architect_core::model::{
    AnnotationKind, AppSettings, PresenceRole, Project, ShapeGeometry, Vec2, TEXT_SIZE_STEPS,
};
use architect_core::storage::LocalStore;
use architect_core::units::{format_length_input, parse_area, parse_length};
use canvas_view::DraftingCanvas;
use chrome_views::{
    view_custom_axis_banner, view_empty_floor_card, view_export_modal, view_header,
    view_help_modal, view_inline_annot_text, view_inline_canvas_rename, view_poly_context_menu,
    view_poly_edit_banner, view_snap_menu_dropup, view_status_bar, view_toast, view_tool_rail,
    ExportUiState, HeaderUiState, PolyContextAction, SavePillState,
};
use export_preview::{view_export_preview_modal, ExportPreviewState};
use iced::keyboard::{self, key::Named, Key};
use iced::widget::{canvas, column, container, operation, row, space, stack, text_editor, Id};
use iced::{event, time, window, Element, Length, Size, Subscription, Task, Theme};
use inspector_view::{view_inspector, InspectorUiState};
use messages::{ExportScaleChoice, GeomFieldKey, GridChoice, Message};
use register_view::{view_register, RegisterUiState};
use std::time::{Duration, Instant};

const AUTOSAVE_DEBOUNCE_MS: u64 = 600;
const TOAST_TTL_SECS: u64 = 4;

pub fn main() -> iced::Result {
    iced::application(ArchitectApp::boot, ArchitectApp::update, ArchitectApp::view)
        .title(ArchitectApp::title)
        .theme(ArchitectApp::theme)
        .subscription(ArchitectApp::subscription)
        .window(window::Settings {
            size: Size::new(1280.0, 800.0),
            min_size: Some(Size::new(900.0, 600.0)),
            icon: load_window_icon(),
            exit_on_close_request: false,
            ..Default::default()
        })
        .run()
}

fn load_window_icon() -> Option<window::Icon> {
    const ICON_PNG: &[u8] = include_bytes!("../assets/icon-64.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(ICON_PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    window::icon::from_rgba(buf, info.width, info.height).ok()
}

enum Screen {
    Register,
    Editor(Box<EditorState>),
}

struct InlineCanvasRename {
    fp_id: String,
    screen_x: f32,
    screen_y: f32,
    buf: String,
}

struct InlineAnnotText {
    target_id: Option<String>,
    world: Vec2,
    screen_x: f32,
    screen_y: f32,
    content: text_editor::Content,
}

struct PolyContextMenu {
    screen_x: f32,
    screen_y: f32,
    action: PolyContextAction,
}

struct ArchitectApp {
    store: LocalStore,
    storage_dir_display: String,
    projects: Vec<Project>,
    settings: AppSettings,
    screen: Screen,

    register_ui: RegisterUiState,
    header_ui: HeaderUiState,
    inspector_ui: InspectorUiState,
    inline_rename: Option<InlineCanvasRename>,
    inline_annot_text: Option<InlineAnnotText>,
    poly_context_menu: Option<PolyContextMenu>,
    snap_menu_open: bool,
    help_open: bool,
    export_open: bool,
    export_busy: bool,
    export_opts: ExportOptions,
    export_ui: ExportUiState,
    export_preview: ExportPreviewState,

    canvas_size: (f64, f64),
    ctrl_held: bool,
    shift_held: bool,

    // Debounced autosave tracking
    last_saved_revision: u64,
    last_saved_label: String,
    pending_save_since: Option<Instant>,

    // Active toast notification
    toast: Option<(Toast, Instant)>,
}

impl ArchitectApp {
    fn boot() -> (Self, Task<Message>) {
        let store = LocalStore::default_location();
        let storage_dir_display = store.root_dir().display().to_string();
        let (projects, settings, warnings) = store.load_or_seed();

        let toast = warnings
            .first()
            .map(|w| (Toast::warning(w.clone()), Instant::now()));

        (
            Self {
                store,
                storage_dir_display,
                projects,
                settings,
                screen: Screen::Register,
                register_ui: RegisterUiState::default(),
                header_ui: HeaderUiState::default(),
                inspector_ui: InspectorUiState::default(),
                inline_rename: None,
                inline_annot_text: None,
                poly_context_menu: None,
                snap_menu_open: false,
                help_open: false,
                export_open: false,
                export_busy: false,
                export_opts: ExportOptions::default(),
                export_ui: ExportUiState::default(),
                export_preview: ExportPreviewState::default(),
                canvas_size: (920.0, 720.0),
                ctrl_held: false,
                shift_held: false,
                last_saved_revision: 0,
                last_saved_label: "ready".into(),
                pending_save_since: None,
                toast,
            },
            Task::none(),
        )
    }

    fn title(&self) -> String {
        match &self.screen {
            Screen::Register => "Architect.io — Projects".into(),
            Screen::Editor(ed) => format!("{} — Architect.io", ed.project.name),
        }
    }

    fn theme(&self) -> Theme {
        theme::drafting_desk_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        let keys = event::listen_with(|ev, status, _win| match ev {
            iced::Event::Keyboard(ke) => Some(Message::KeyboardEvent {
                event: ke,
                captured: status == event::Status::Captured,
            }),
            _ => None,
        });

        let close_req = window::close_requests().map(Message::WindowCloseRequested);

        let needs_tick = self.pending_save_since.is_some() || self.toast.is_some();
        let ticker = if needs_tick {
            time::every(Duration::from_millis(150)).map(|_| Message::Tick)
        } else {
            Subscription::none()
        };

        Subscription::batch([keys, close_req, ticker])
    }

    fn show_toast(&mut self, toast: Toast) {
        self.toast = Some((toast, Instant::now()));
    }

    fn maybe_toast(&mut self, toast: Option<Toast>) {
        if let Some(t) = toast {
            self.show_toast(t);
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.store.save_settings(&self.settings) {
            self.show_toast(Toast::error(format!("Could not save settings: {e}")));
        }
    }

    fn sync_editor_after_mutation(&mut self, resync_inspector: bool) {
        let Screen::Editor(ed) = &self.screen else {
            return;
        };
        if ed.is_mutating_drag() {
            self.header_ui.save_pill = SavePillState::Editing;
        } else if ed.revision != self.last_saved_revision {
            self.pending_save_since = Some(Instant::now());
            self.header_ui.save_pill = SavePillState::Saving;
        } else if matches!(self.header_ui.save_pill, SavePillState::Editing) {
            self.header_ui.save_pill = SavePillState::Saved(self.last_saved_label.clone());
        }
        if resync_inspector {
            self.inspector_ui.sync_from_anchor(ed, &self.settings);
        }
    }

    fn flush_active_project_save(&mut self) -> bool {
        let Screen::Editor(ed) = &mut self.screen else {
            return true;
        };
        if ed.revision == self.last_saved_revision && !ed.dirty {
            self.pending_save_since = None;
            return true;
        }

        match self.store.save_project(&ed.project) {
            Ok(()) => {
                ed.dirty = false;
                self.last_saved_revision = ed.revision;
                self.pending_save_since = None;
                self.last_saved_label = current_hhmm();
                self.header_ui.save_pill = SavePillState::Saved(self.last_saved_label.clone());
                upsert_project(&mut self.projects, ed.project.clone());
                true
            }
            Err(e) => {
                self.pending_save_since = None;
                self.header_ui.save_pill = SavePillState::Error(e.clone());
                self.show_toast(Toast::error(format!("Save failed: {e}")));
                false
            }
        }
    }

    fn open_project_into_editor(&mut self, project: Project) {
        let mut ed = EditorState::open(project);
        ed.set_canvas_size(self.canvas_size.0, self.canvas_size.1);
        ed.fit_view(self.canvas_size.0, self.canvas_size.1);
        self.last_saved_revision = ed.revision;
        self.last_saved_label = current_hhmm();
        self.pending_save_since = None;
        self.header_ui = HeaderUiState {
            save_pill: SavePillState::Saved(self.last_saved_label.clone()),
            ..Default::default()
        };
        self.inspector_ui = InspectorUiState::default();
        self.inspector_ui.sync_from_anchor(&ed, &self.settings);
        self.inline_rename = None;
        self.inline_annot_text = None;
        self.poly_context_menu = None;
        self.help_open = false;
        self.export_open = false;
        self.export_busy = false;
        self.screen = Screen::Editor(Box::new(ed));
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Noop => Task::none(),
            Message::DismissToast => {
                self.toast = None;
                Task::none()
            }

            // =================================================================
            // REGISTER (HOME)
            // =================================================================
            Message::ToggleCreateForm(open) => {
                self.register_ui.creating = open;
                self.register_ui.create_name.clear();
                self.register_ui.create_error = None;
                if open {
                    operation::focus(Id::new("register-new-name"))
                } else {
                    Task::none()
                }
            }
            Message::CreateNameChanged(s) => {
                self.register_ui.create_name = s;
                self.register_ui.create_error = None;
                Task::none()
            }
            Message::SubmitCreateProject => {
                let trimmed = self.register_ui.create_name.trim().to_string();
                if trimmed.is_empty() {
                    self.register_ui.create_error =
                        Some("Enter a project name to continue.".into());
                    return operation::focus(Id::new("register-new-name"));
                }
                let proj = Project::new_empty(trimmed);
                if let Err(e) = self.store.save_project(&proj) {
                    self.register_ui.create_error = Some(format!("Could not save project: {e}"));
                    return Task::none();
                }
                upsert_project(&mut self.projects, proj.clone());
                self.register_ui.creating = false;
                self.register_ui.create_name.clear();
                self.register_ui.create_error = None;
                self.open_project_into_editor(proj);
                self.show_toast(Toast::success("Project created"));
                Task::none()
            }
            Message::OpenProject(id) => {
                if let Some(proj) = self.projects.iter().find(|p| p.id == id).cloned() {
                    self.register_ui = RegisterUiState::default();
                    self.open_project_into_editor(proj);
                } else {
                    self.show_toast(Toast::error("Project could not be found"));
                }
                Task::none()
            }
            Message::StartRenameProjectRow(id) => {
                if let Some(proj) = self.projects.iter().find(|p| p.id == id) {
                    self.register_ui.renaming_id = Some(id);
                    self.register_ui.rename_buf = proj.name.clone();
                    self.register_ui.rename_error = None;
                    self.register_ui.confirming_delete_id = None;
                    return operation::focus(Id::new("register-row-rename"));
                }
                Task::none()
            }
            Message::RenameProjectRowChanged(s) => {
                self.register_ui.rename_buf = s;
                self.register_ui.rename_error = None;
                Task::none()
            }
            Message::CommitRenameProjectRow => {
                let Some(id) = self.register_ui.renaming_id.clone() else {
                    return Task::none();
                };
                let trimmed = self.register_ui.rename_buf.trim().to_string();
                if trimmed.is_empty() {
                    self.register_ui.rename_error = Some("Project name cannot be empty.".into());
                    return operation::focus(Id::new("register-row-rename"));
                }
                if let Some(proj) = self.projects.iter_mut().find(|p| p.id == id) {
                    proj.name = trimmed;
                    proj.updated_at_ms = architect_core::model::now_ms();
                    let snapshot = proj.clone();
                    if let Err(e) = self.store.save_project(&snapshot) {
                        self.show_toast(Toast::error(format!("Rename failed: {e}")));
                    } else {
                        self.projects
                            .sort_by_key(|p| std::cmp::Reverse(p.updated_at_ms));
                    }
                }
                self.register_ui.renaming_id = None;
                self.register_ui.rename_error = None;
                Task::none()
            }
            Message::CancelRenameProjectRow => {
                self.register_ui.renaming_id = None;
                self.register_ui.rename_error = None;
                Task::none()
            }
            Message::AskDeleteProject(id) => {
                self.register_ui.confirming_delete_id = Some(id);
                self.register_ui.renaming_id = None;
                Task::none()
            }
            Message::ConfirmDeleteProject(id) => {
                self.register_ui.confirming_delete_id = None;
                if let Err(e) = self.store.delete_project(&id) {
                    self.show_toast(Toast::error(format!("Could not delete project: {e}")));
                } else {
                    self.projects.retain(|p| p.id != id);
                    self.show_toast(Toast::info("Project deleted"));
                }
                Task::none()
            }
            Message::CancelDeleteProject => {
                self.register_ui.confirming_delete_id = None;
                Task::none()
            }
            Message::ResetDemoProjects => {
                match self.store.reset_demos() {
                    Ok(all) => {
                        self.projects = all;
                        self.register_ui = RegisterUiState::default();
                        self.show_toast(Toast::success("Demo projects restored"));
                    }
                    Err(e) => self.show_toast(Toast::error(format!("Reset failed: {e}"))),
                }
                Task::none()
            }
            Message::ImportProjectDialog => {
                let store = self.store.clone();
                let existing_ids: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
                Task::perform(
                    async move {
                        let picked = rfd::AsyncFileDialog::new()
                            .set_title("Import Architect.io project")
                            .add_filter("Architect.io project", &["json", "arch.json"])
                            .pick_file()
                            .await;
                        match picked {
                            Some(handle) => store
                                .import_project_from_file(handle.path(), &existing_ids)
                                .map(Some),
                            None => Ok(None),
                        }
                    },
                    Message::ProjectImported,
                )
            }
            Message::ProjectImported(res) => {
                match res {
                    Ok(Some(proj)) => {
                        let name = proj.name.clone();
                        upsert_project(&mut self.projects, proj);
                        self.show_toast(Toast::success(format!("Imported \"{name}\"")));
                    }
                    Ok(None) => {}
                    Err(e) => self.show_toast(Toast::error(format!("Import failed: {e}"))),
                }
                Task::none()
            }

            // =================================================================
            // EDITOR HEADER & FLOORS
            // =================================================================
            Message::BackToRegister => {
                self.apply_inspector_changes(false);
                self.flush_active_project_save();
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.snap_menu_open = false;
                self.help_open = false;
                self.export_open = false;
                self.screen = Screen::Register;
                Task::none()
            }
            Message::RetrySave => {
                if self.flush_active_project_save() {
                    self.show_toast(Toast::success("Project saved"));
                }
                Task::none()
            }
            Message::SaveCopyDialog => {
                let Screen::Editor(ed) = &self.screen else {
                    return Task::none();
                };
                let proj = ed.project.clone();
                let suggested = format!(
                    "{}.arch.json",
                    proj.name
                        .chars()
                        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                        .collect::<String>()
                );
                Task::perform(
                    async move {
                        let picked = rfd::AsyncFileDialog::new()
                            .set_title("Save portable project copy")
                            .set_file_name(&suggested)
                            .add_filter("Architect.io project", &["json"])
                            .save_file()
                            .await;
                        match picked {
                            Some(handle) => {
                                LocalStore::save_project_copy_to_file(handle.path(), &proj)
                                    .map(|()| Some(handle.path().display().to_string()))
                            }
                            None => Ok(None),
                        }
                    },
                    Message::ProjectCopySaved,
                )
            }
            Message::ProjectCopySaved(res) => {
                match res {
                    Ok(Some(path)) => {
                        self.show_toast(Toast::success(format!("Saved copy to {path}")));
                    }
                    Ok(None) => {}
                    Err(e) => self.show_toast(Toast::error(format!("Save copy failed: {e}"))),
                }
                Task::none()
            }
            Message::StartRenameActiveProject => {
                let Screen::Editor(ed) = &self.screen else {
                    return Task::none();
                };
                self.header_ui.renaming_project = true;
                self.header_ui.project_name_buf = ed.project.name.clone();
                operation::focus(Id::new("editor-project-name"))
            }
            Message::ActiveProjectNameChanged(s) => {
                self.header_ui.project_name_buf = s;
                Task::none()
            }
            Message::CommitRenameActiveProject => {
                let name = self.header_ui.project_name_buf.clone();
                if let Screen::Editor(ed) = &mut self.screen
                    && let Err(e) = ed.rename_project(&name) {
                        self.show_toast(Toast::error(e));
                        return operation::focus(Id::new("editor-project-name"));
                    }
                self.header_ui.renaming_project = false;
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::CancelRenameActiveProject => {
                self.header_ui.renaming_project = false;
                Task::none()
            }
            Message::SwitchFloor(floor_id) => {
                self.apply_inspector_changes(false);
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.header_ui.renaming_floor_id = None;
                self.inspector_ui.close_transient_popovers();
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.switch_floor(&floor_id);
                    ed.ensure_floor_fitted(self.canvas_size.0, self.canvas_size.1);
                    self.inspector_ui.sync_from_anchor(ed, &self.settings);
                }
                Task::none()
            }
            Message::AddFloor => {
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.inspector_ui.close_transient_popovers();
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    let t = ed.add_floor();
                    ed.fit_view(self.canvas_size.0, self.canvas_size.1);
                    Some(t)
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::StartRenameFloor(floor_id) => {
                let Screen::Editor(ed) = &self.screen else {
                    return Task::none();
                };
                if let Some(f) = ed.project.floor(&floor_id) {
                    self.header_ui.renaming_floor_id = Some(floor_id);
                    self.header_ui.floor_name_buf = f.name.clone();
                    return operation::focus(Id::new("editor-floor-rename"));
                }
                Task::none()
            }
            Message::RenameFloorChanged(s) => {
                self.header_ui.floor_name_buf = s;
                Task::none()
            }
            Message::CommitRenameFloor => {
                let Some(fl_id) = self.header_ui.renaming_floor_id.clone() else {
                    return Task::none();
                };
                let name = self.header_ui.floor_name_buf.clone();
                if let Screen::Editor(ed) = &mut self.screen
                    && let Err(e) = ed.rename_floor(&fl_id, &name) {
                        self.show_toast(Toast::error(e));
                        return operation::focus(Id::new("editor-floor-rename"));
                    }
                self.header_ui.renaming_floor_id = None;
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::CancelRenameFloor => {
                self.header_ui.renaming_floor_id = None;
                Task::none()
            }
            Message::AskDeleteFloor => {
                self.inspector_ui.confirming_delete_floor = true;
                Task::none()
            }
            Message::ConfirmDeleteFloor => {
                self.inspector_ui.confirming_delete_floor = false;
                let res = if let Screen::Editor(ed) = &mut self.screen {
                    let fl = ed.active_floor_id.clone();
                    Some(ed.delete_floor(&fl))
                } else {
                    None
                };
                if let Some(r) = res {
                    match r {
                        Ok(t) => {
                            self.show_toast(t);
                            self.sync_editor_after_mutation(true);
                        }
                        Err(e) => self.show_toast(Toast::error(e)),
                    }
                }
                Task::none()
            }
            Message::CancelDeleteFloor => {
                self.inspector_ui.confirming_delete_floor = false;
                Task::none()
            }
            Message::ChangeUnit(unit) => {
                if self.settings.unit != unit {
                    self.settings.unit = unit;
                    self.save_settings();
                    if let Screen::Editor(ed) = &self.screen {
                        self.inspector_ui.sync_from_anchor(ed, &self.settings);
                    }
                    self.show_toast(Toast::info(format!(
                        "Display units set to {} — stored geometry remains canonical meters",
                        unit.label()
                    )));
                }
                Task::none()
            }
            Message::Undo => {
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.inspector_ui.close_transient_popovers();
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    let t = ed.undo();
                    ed.ensure_floor_fitted(self.canvas_size.0, self.canvas_size.1);
                    t
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::Redo => {
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.inspector_ui.close_transient_popovers();
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    let t = ed.redo();
                    ed.ensure_floor_fitted(self.canvas_size.0, self.canvas_size.1);
                    t
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::ToggleHelp(open) => {
                self.help_open = open;
                if open {
                    self.export_open = false;
                }
                Task::none()
            }
            Message::ToggleExportModal(open) => {
                if open {
                    if let Screen::Editor(ed) = &self.screen {
                        self.export_opts.include_grid = self.settings.grid;
                        self.export_opts.include_trace_below = ed.trace_below;
                        self.export_opts.include_annotations = self.settings.show_annotations;
                        if ed.project.floors.len() <= 1 {
                            self.export_opts.scope = ExportScope::CurrentFloor;
                        }
                    }
                    let u = self.export_opts.page_size.custom_unit;
                    self.export_ui.custom_page_w_buf =
                        u.format_dimension(self.export_opts.page_size.custom_w);
                    self.export_ui.custom_page_h_buf =
                        u.format_dimension(self.export_opts.page_size.custom_h);
                    self.export_ui.custom_page_w_invalid = false;
                    self.export_ui.custom_page_h_invalid = false;
                    if let ExportScale::Custom(n) = self.export_opts.scale {
                        self.export_ui.custom_scale_buf = format_scale_input(n);
                        self.export_ui.custom_scale_error = None;
                    }
                    self.help_open = false;
                }
                if !open {
                    self.export_preview.open = false;
                }
                self.export_open = open;
                Task::none()
            }
            Message::SetExportFormat(fmt) => {
                self.export_opts.format = fmt;
                Task::none()
            }
            Message::SetExportScope(scope) => {
                self.export_opts.scope = scope;
                Task::none()
            }
            Message::SetExportPngScale(sc) => {
                self.export_opts.png_scale = sc;
                Task::none()
            }
            Message::SetExportPagePreset(preset) => {
                if preset == PageSizePreset::Custom
                    && self.export_opts.page_size.preset != PageSizePreset::Custom
                    && let Ok((w_pt, h_pt)) = self.export_opts.page_size.dimensions_pt()
                {
                    let u = self.export_opts.page_size.custom_unit;
                    let w = u.from_points(w_pt);
                    let h = u.from_points(h_pt);
                    self.export_opts.page_size.custom_w = w;
                    self.export_opts.page_size.custom_h = h;
                    self.export_ui.custom_page_w_buf = u.format_dimension(w);
                    self.export_ui.custom_page_h_buf = u.format_dimension(h);
                    self.export_ui.custom_page_w_invalid = false;
                    self.export_ui.custom_page_h_invalid = false;
                }
                self.export_opts.page_size.preset = preset;
                Task::none()
            }
            Message::SetExportPageOrientation(orient) => {
                self.export_opts.page_size.orientation = orient;
                Task::none()
            }
            Message::SetExportCustomPaperUnit(new_unit) => {
                let old_unit = self.export_opts.page_size.custom_unit;
                if old_unit != new_unit {
                    let w_pt = old_unit.to_points(self.export_opts.page_size.custom_w);
                    let h_pt = old_unit.to_points(self.export_opts.page_size.custom_h);
                    let new_w = new_unit.from_points(w_pt);
                    let new_h = new_unit.from_points(h_pt);
                    self.export_opts.page_size.custom_unit = new_unit;
                    self.export_opts.page_size.custom_w = new_w;
                    self.export_opts.page_size.custom_h = new_h;
                    self.export_ui.custom_page_w_buf = new_unit.format_dimension(new_w);
                    self.export_ui.custom_page_h_buf = new_unit.format_dimension(new_h);
                    self.export_ui.custom_page_w_invalid = false;
                    self.export_ui.custom_page_h_invalid = false;
                }
                Task::none()
            }
            Message::ExportCustomPageWidthChanged(s) => {
                self.export_ui.custom_page_w_buf = s.clone();
                match s.trim().parse::<f64>() {
                    Ok(v) if v.is_finite() && v > 0.0 => {
                        self.export_opts.page_size.custom_w = v;
                        self.export_ui.custom_page_w_invalid = false;
                    }
                    _ => {
                        self.export_ui.custom_page_w_invalid = true;
                    }
                }
                Task::none()
            }
            Message::ExportCustomPageHeightChanged(s) => {
                self.export_ui.custom_page_h_buf = s.clone();
                match s.trim().parse::<f64>() {
                    Ok(v) if v.is_finite() && v > 0.0 => {
                        self.export_opts.page_size.custom_h = v;
                        self.export_ui.custom_page_h_invalid = false;
                    }
                    _ => {
                        self.export_ui.custom_page_h_invalid = true;
                    }
                }
                Task::none()
            }
            Message::SetExportScaleChoice(choice) => {
                match choice {
                    ExportScaleChoice::Auto(_) => {
                        self.export_opts.scale = ExportScale::Auto;
                        self.export_ui.custom_scale_error = None;
                    }
                    ExportScaleChoice::Preset(n) => {
                        self.export_opts.scale = ExportScale::Preset(n);
                        self.export_ui.custom_scale_error = None;
                    }
                    ExportScaleChoice::Custom => {
                        let init_denom = match self.export_opts.scale {
                            ExportScale::Custom(n) => n,
                            ExportScale::Preset(n) => f64::from(n),
                            ExportScale::Auto => {
                                if let Screen::Editor(ed) = &self.screen {
                                    analyze_export_layout(
                                        &ed.project,
                                        &ed.active_floor_id,
                                        &self.export_opts,
                                    )
                                    .auto_fit_scale_denom
                                } else {
                                    50.0
                                }
                            }
                        };
                        self.export_opts.scale = ExportScale::Custom(init_denom);
                        self.export_ui.custom_scale_buf = format_scale_input(init_denom);
                        self.export_ui.custom_scale_error = None;
                    }
                }
                Task::none()
            }
            Message::ExportCustomScaleChanged(s) => {
                self.export_ui.custom_scale_buf = s.clone();
                match parse_scale_denominator(&s) {
                    Ok(denom) => {
                        self.export_opts.scale = ExportScale::Custom(denom);
                        self.export_ui.custom_scale_error = None;
                    }
                    Err(msg) => {
                        self.export_ui.custom_scale_error = Some(msg);
                    }
                }
                Task::none()
            }
            Message::ToggleExportGrid(v) => {
                self.export_opts.include_grid = v;
                Task::none()
            }
            Message::ToggleExportTitleBlock(v) => {
                self.export_opts.include_title_block = v;
                Task::none()
            }
            Message::ToggleExportTrace(v) => {
                self.export_opts.include_trace_below = v;
                Task::none()
            }
            Message::ToggleExportLockBadges(v) => {
                self.export_opts.include_lock_badges = v;
                Task::none()
            }
            Message::ToggleExportAnnotations(v) => {
                self.export_opts.include_annotations = v;
                Task::none()
            }
            Message::OpenExportPreview => {
                let start_idx = if let Screen::Editor(ed) = &self.screen {
                    let is_multi_page = match (self.export_opts.format, self.export_opts.scope) {
                        (
                            architect_core::export::ExportFormat::Pdf,
                            ExportScope::AllFloorsCombined | ExportScope::AllFloorsSeparate,
                        ) => ed.project.floors.len() > 1,
                        (_, ExportScope::AllFloorsSeparate) => ed.project.floors.len() > 1,
                        _ => false,
                    };
                    if is_multi_page {
                        ed.project.floor_index(&ed.active_floor_id).unwrap_or(0)
                    } else {
                        0
                    }
                } else {
                    0
                };
                self.export_preview.open = true;
                self.export_preview.page_idx = start_idx;
                self.export_preview.reset_view();
                Task::none()
            }
            Message::CloseExportPreview => {
                self.export_preview.open = false;
                Task::none()
            }
            Message::ExportPreviewPage(idx) => {
                self.export_preview.page_idx = idx;
                Task::none()
            }
            Message::ExportPreviewPan { dx, dy } => {
                self.export_preview.pan_by(dx, dy);
                Task::none()
            }
            Message::ExportPreviewWheelZoom {
                factor,
                cursor_x,
                cursor_y,
                canvas_w,
                canvas_h,
                sheet_w,
                sheet_h,
            } => {
                self.export_preview.zoom_at_cursor(
                    factor, cursor_x, cursor_y, canvas_w, canvas_h, sheet_w, sheet_h,
                );
                Task::none()
            }
            Message::ExportPreviewZoomIn => {
                self.export_preview.zoom_centered(1.25);
                Task::none()
            }
            Message::ExportPreviewZoomOut => {
                self.export_preview.zoom_centered(1.0 / 1.25);
                Task::none()
            }
            Message::ExportPreviewFit => {
                self.export_preview.reset_view();
                Task::none()
            }
            Message::RunExportDialog => {
                let Screen::Editor(ed) = &self.screen else {
                    return Task::none();
                };
                self.export_busy = true;
                let project = ed.project.clone();
                let active_floor_id = ed.active_floor_id.clone();
                let settings = self.settings.clone();
                let opts = self.export_opts.clone();

                if opts.scope == ExportScope::AllFloorsSeparate && project.floors.len() > 1 {
                    return Task::perform(
                        async move {
                            let picked = rfd::AsyncFileDialog::new()
                                .set_title("Choose folder for exported floor sheets")
                                .pick_folder()
                                .await;
                            match picked {
                                Some(handle) => {
                                    let dir = handle.path().to_path_buf();
                                    export_separate_files_to_dir(&dir, &project, &settings, &opts)
                                        .map(|files| {
                                            Some(format!(
                                                "{} files saved to {}",
                                                files.len(),
                                                dir.display()
                                            ))
                                        })
                                }
                                None => Ok(None),
                            }
                        },
                        Message::ExportFinished,
                    );
                }

                let floor_slug = ed
                    .active_floor()
                    .map(|f| sanitize_filename(&f.name))
                    .unwrap_or_else(|| "floor".into());
                let proj_slug = sanitize_filename(&project.name);
                let ext = opts.format.extension();
                let suggested = if opts.scope == ExportScope::AllFloorsCombined
                    && project.floors.len() > 1
                {
                    format!("{proj_slug}-all-floors.{ext}")
                } else {
                    format!("{proj_slug}-{floor_slug}.{ext}")
                };
                let filter_name = opts.format.label();

                Task::perform(
                    async move {
                        let picked = rfd::AsyncFileDialog::new()
                            .set_title("Export floor plan")
                            .set_file_name(&suggested)
                            .add_filter(filter_name, &[ext])
                            .save_file()
                            .await;
                        match picked {
                            Some(handle) => {
                                let path = handle.path().to_path_buf();
                                export_to_file(&path, &project, &active_floor_id, &settings, &opts)
                                    .map(|()| Some(path.display().to_string()))
                            }
                            None => Ok(None),
                        }
                    },
                    Message::ExportFinished,
                )
            }
            Message::ExportFinished(res) => {
                self.export_busy = false;
                match res {
                    Ok(Some(path)) => {
                        self.export_preview.open = false;
                        self.export_open = false;
                        self.show_toast(Toast::success(format!("Exported to {path}")));
                    }
                    Ok(None) => {}
                    Err(e) => self.show_toast(Toast::error(format!("Export failed: {e}"))),
                }
                Task::none()
            }

            // =================================================================
            // TOOLS & STATUS BAR
            // =================================================================
            Message::SelectTool(tool) => {
                self.apply_inspector_changes(false);
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.inspector_ui.close_transient_popovers();
                if tool.is_annotation() && !self.settings.show_annotations {
                    self.settings.show_annotations = true;
                    self.save_settings();
                    self.show_toast(Toast::info("Annotations turned on"));
                }
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_tool(tool);
                    self.inspector_ui.sync_from_anchor(ed, &self.settings);
                }
                Task::none()
            }
            Message::ToggleSnap(on) => {
                self.settings.snap = on;
                self.save_settings();
                if on {
                    self.show_toast(Toast::info("Snapping on (hold Alt during drag to bypass)"));
                } else {
                    self.show_toast(Toast::info("Snapping off"));
                }
                Task::none()
            }
            Message::ToggleSnapMenu => {
                self.snap_menu_open = !self.snap_menu_open;
                Task::none()
            }
            Message::CloseSnapMenu => {
                self.snap_menu_open = false;
                Task::none()
            }
            Message::ToggleSnapOption(kind) => {
                self.settings.snap_options.toggle(kind);
                self.save_settings();
                Task::none()
            }
            Message::SetAllSnapOptions(on) => {
                self.settings.snap_options = if on {
                    architect_core::model::SnapOptions::all()
                } else {
                    architect_core::model::SnapOptions::none()
                };
                self.save_settings();
                Task::none()
            }
            Message::NoOp => Task::none(),
            Message::ToggleGrid(on) => {
                self.settings.grid = on;
                if !on {
                    self.header_ui.custom_grid_editing = false;
                }
                self.save_settings();
                Task::none()
            }
            Message::ToggleLabels(on) => {
                self.settings.show_labels = on;
                self.save_settings();
                Task::none()
            }
            Message::ToggleDims(on) => {
                self.settings.show_dims = on;
                self.save_settings();
                Task::none()
            }
            Message::ToggleArea(on) => {
                self.settings.show_area = on;
                self.save_settings();
                Task::none()
            }
            Message::IncreaseTextSize => {
                let max_step = TEXT_SIZE_STEPS as u8;
                if self.settings.text_size_step < max_step {
                    self.settings.text_size_step += 1;
                    self.save_settings();
                }
                Task::none()
            }
            Message::DecreaseTextSize => {
                if self.settings.text_size_step > 1 {
                    self.settings.text_size_step -= 1;
                    self.save_settings();
                }
                Task::none()
            }
            Message::ToggleAnnotations(on) => {
                self.settings.show_annotations = on;
                self.save_settings();
                if !on
                    && let Screen::Editor(ed) = &mut self.screen
                    && !ed.selected_annotations.is_empty()
                {
                    ed.selected_annotations.clear();
                    self.inspector_ui.sync_from_anchor(ed, &self.settings);
                }
                Task::none()
            }
            Message::ToggleTraceBelow(on) => {
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.trace_below = on;
                }
                Task::none()
            }
            Message::SelectGridChoice(choice) => {
                match choice {
                    GridChoice::Preset(m, _) | GridChoice::CurrentCustom(m, _) => {
                        self.settings.grid_step_m = m;
                        self.header_ui.custom_grid_editing = false;
                        self.save_settings();
                        self.show_toast(Toast::info(format!(
                            "Grid spacing set to {}",
                            architect_core::units::format_grid_step(m, self.settings.unit)
                        )));
                        Task::none()
                    }
                    GridChoice::CustomOption => {
                        self.header_ui.custom_grid_editing = true;
                        self.header_ui.custom_grid_buf =
                            format_length_input(self.settings.grid_step_m, self.settings.unit);
                        self.header_ui.custom_grid_invalid = false;
                        operation::focus(Id::new("status-custom-grid"))
                    }
                }
            }
            Message::CustomGridChanged(s) => {
                self.header_ui.custom_grid_buf = s;
                self.header_ui.custom_grid_invalid = false;
                Task::none()
            }
            Message::CommitCustomGrid => {
                match parse_length(&self.header_ui.custom_grid_buf, self.settings.unit) {
                    Some(m) if AppSettings::is_valid_ui_grid_step(m) => {
                        self.settings.grid_step_m = m;
                        self.header_ui.custom_grid_editing = false;
                        self.header_ui.custom_grid_invalid = false;
                        self.save_settings();
                        self.show_toast(Toast::info(format!(
                            "Custom grid set to {}",
                            architect_core::units::format_grid_step(m, self.settings.unit)
                        )));
                    }
                    _ => {
                        self.header_ui.custom_grid_invalid = true;
                        self.show_toast(Toast::error(
                            "Grid spacing must be between 1 mm and 100 m",
                        ));
                    }
                }
                Task::none()
            }
            Message::CancelCustomGrid => {
                self.header_ui.custom_grid_editing = false;
                self.header_ui.custom_grid_invalid = false;
                Task::none()
            }
            Message::ZoomIn => {
                if let Screen::Editor(ed) = &mut self.screen {
                    let (cw, ch) = self.canvas_size;
                    ed.viewport_mut().zoom_at(cw * 0.5, ch * 0.5, 1.25);
                }
                Task::none()
            }
            Message::ZoomOut => {
                if let Screen::Editor(ed) = &mut self.screen {
                    let (cw, ch) = self.canvas_size;
                    ed.viewport_mut().zoom_at(cw * 0.5, ch * 0.5, 0.8);
                }
                Task::none()
            }
            Message::ZoomFit => {
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.fit_view(self.canvas_size.0, self.canvas_size.1);
                }
                Task::none()
            }

            // =================================================================
            // CANVAS INTERACTIONS
            // =================================================================
            Message::CanvasBoundsObserved { w, h } => {
                self.canvas_size = (f64::from(w), f64::from(h));
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_canvas_size(self.canvas_size.0, self.canvas_size.1);
                    ed.ensure_floor_fitted(self.canvas_size.0, self.canvas_size.1);
                }
                Task::none()
            }
            Message::CanvasPointerDown {
                x,
                y,
                ctrl,
                middle,
                canvas_w,
                canvas_h,
            } => {
                self.apply_inspector_changes(false);
                self.canvas_size = (f64::from(canvas_w), f64::from(canvas_h));
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.inspector_ui.close_transient_popovers();
                let mut open_text_at: Option<Vec2> = None;
                let mut open_lock_menu: Option<PolyContextAction> = None;
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_canvas_size(self.canvas_size.0, self.canvas_size.1);
                    if !middle && !ed.space_held && ed.pending_custom_axis_lock.is_some() {
                        ed.handle_custom_axis_pick_click(f64::from(x), f64::from(y))
                    } else if !middle
                        && !ed.space_held
                        && let Some(badge) =
                            ed.hit_test_vertex_lock_badge(f64::from(x), f64::from(y))
                    {
                        open_lock_menu = Some(PolyContextAction::VertexLockMenu {
                            fp_id: badge.fp_id,
                            vertex_idx: badge.vertex_idx,
                            current_lock: badge.lock,
                            can_remove_vertex: None,
                        });
                        None
                    } else {
                        let t = ed.pointer_down(
                            f64::from(x),
                            f64::from(y),
                            ctrl || self.ctrl_held,
                            middle,
                            &self.settings,
                        );
                        open_text_at = ed.pending_text_placement.take();
                        t
                    }
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                if let Some(action) = open_lock_menu {
                    self.poly_context_menu = Some(PolyContextMenu {
                        screen_x: x,
                        screen_y: y,
                        action,
                    });
                }
                if let Some(world) = open_text_at {
                    self.inline_annot_text = Some(InlineAnnotText {
                        target_id: None,
                        world,
                        screen_x: x,
                        screen_y: y,
                        content: text_editor::Content::new(),
                    });
                }
                Task::none()
            }
            Message::CanvasPointerMove {
                x,
                y,
                canvas_w,
                canvas_h,
            } => {
                self.canvas_size = (f64::from(canvas_w), f64::from(canvas_h));
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_canvas_size(self.canvas_size.0, self.canvas_size.1);
                    ed.pointer_move(f64::from(x), f64::from(y), &self.settings);
                    if ed.is_mutating_drag() {
                        self.header_ui.save_pill = SavePillState::Editing;
                        self.inspector_ui.sync_from_anchor(ed, &self.settings);
                    }
                }
                Task::none()
            }
            Message::CanvasPointerUp => {
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.pointer_up()
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::CanvasDoubleClick {
                x,
                y,
                canvas_w,
                canvas_h,
            } => {
                self.canvas_size = (f64::from(canvas_w), f64::from(canvas_h));
                self.poly_context_menu = None;
                if let Screen::Editor(ed) = &mut self.screen {
                    if ed.tool != Tool::Select {
                        return Task::none();
                    }
                    ed.set_canvas_size(self.canvas_size.0, self.canvas_size.1);
                    let world = ed.viewport().s2w(f64::from(x), f64::from(y));

                    // 1. Double-click existing Text annotation -> inline edit text
                    if let Some(annot_id) =
                        ed.hit_test_annotation(world, self.settings.show_annotations)
                    {
                        ed.select_annotation(&annot_id);
                        if let Some(an) = ed.selected_annotation()
                            && let AnnotationKind::Text { pos, content, .. } = &an.kind
                        {
                            let (sx, sy) = ed.viewport().w2s(*pos);
                            self.inline_annot_text = Some(InlineAnnotText {
                                target_id: Some(an.id.clone()),
                                world: *pos,
                                screen_x: sx,
                                screen_y: sy,
                                content: text_editor::Content::with_text(content),
                            });
                            self.inspector_ui.sync_from_anchor(ed, &self.settings);
                            return Task::none();
                        }
                    }

                    // 2. Double-click room presence -> vertex edit for Free-Draw Poly, inline rename for others
                    if let Some(pr_id) = ed.hit_test_presence(world) {
                        ed.select_presence(&pr_id, false);
                        if let Some(fp) = ed.anchor_footprint().cloned() {
                            if matches!(fp.geometry, ShapeGeometry::Poly { .. }) {
                                ed.enter_poly_vertex_edit(&fp.id);
                                self.inspector_ui.sync_from_anchor(ed, &self.settings);
                                self.show_toast(Toast::info(
                                    "Vertex edit mode: drag vertices, right-click edge to add, right-click vertex to remove",
                                ));
                                return Task::none();
                            }
                            let (cx, cy) = ed.viewport().w2s(fp.label_anchor());
                            self.inline_rename = Some(InlineCanvasRename {
                                fp_id: fp.id.clone(),
                                screen_x: cx,
                                screen_y: cy,
                                buf: fp.label.clone(),
                            });
                            self.inspector_ui.sync_from_anchor(ed, &self.settings);
                            return operation::focus(Id::new("canvas-inline-label"));
                        }
                    }
                }
                Task::none()
            }
            Message::CanvasRightClick {
                x,
                y,
                canvas_w,
                canvas_h,
            } => {
                self.canvas_size = (f64::from(canvas_w), f64::from(canvas_h));
                self.poly_context_menu = None;
                if let Screen::Editor(ed) = &self.screen
                    && let Some(fp_id) = ed.editing_poly_fp_id.clone()
                {
                    if let Some(vi) = ed.hit_test_poly_vertex(f64::from(x), f64::from(y)) {
                        let (can_remove, current_lock) = ed
                            .project
                            .footprint(&fp_id)
                            .map(|fp| {
                                (
                                    matches!(&fp.geometry, ShapeGeometry::Poly { pts } if pts.len() > 3),
                                    fp.vertex_lock(vi),
                                )
                            })
                            .unwrap_or((false, architect_core::model::VertexLock::Unlocked));
                        self.poly_context_menu = Some(PolyContextMenu {
                            screen_x: x,
                            screen_y: y,
                            action: PolyContextAction::VertexLockMenu {
                                fp_id,
                                vertex_idx: vi,
                                current_lock,
                                can_remove_vertex: Some(can_remove),
                            },
                        });
                    } else if let Some((edge_i, proj_world)) =
                        ed.hit_test_poly_edge(f64::from(x), f64::from(y))
                    {
                        self.poly_context_menu = Some(PolyContextMenu {
                            screen_x: x,
                            screen_y: y,
                            action: PolyContextAction::InsertOnEdge {
                                fp_id,
                                after_idx: edge_i,
                                world_x: proj_world.x,
                                world_y: proj_world.y,
                            },
                        });
                    }
                } else if let Screen::Editor(ed) = &self.screen {
                    if let Some((fp_id, vi)) = ed.hit_test_tri_vertex(f64::from(x), f64::from(y)) {
                        let current_lock = ed
                            .project
                            .footprint(&fp_id)
                            .map(|fp| fp.vertex_lock(vi))
                            .unwrap_or_default();
                        self.poly_context_menu = Some(PolyContextMenu {
                            screen_x: x,
                            screen_y: y,
                            action: PolyContextAction::VertexLockMenu {
                                fp_id,
                                vertex_idx: vi,
                                current_lock,
                                can_remove_vertex: None,
                            },
                        });
                    } else if let Some((annot_id, vi, can_remove)) =
                        ed.hit_test_selected_line_vertex(f64::from(x), f64::from(y))
                    {
                        self.poly_context_menu = Some(PolyContextMenu {
                            screen_x: x,
                            screen_y: y,
                            action: PolyContextAction::RemoveLineVertex {
                                annot_id,
                                vertex_idx: vi,
                                can_remove,
                            },
                        });
                    } else if let Some((annot_id, edge_i, proj_world)) =
                        ed.hit_test_selected_line_edge(f64::from(x), f64::from(y))
                    {
                        self.poly_context_menu = Some(PolyContextMenu {
                            screen_x: x,
                            screen_y: y,
                            action: PolyContextAction::InsertOnLineEdge {
                                annot_id,
                                after_idx: edge_i,
                                world_x: proj_world.x,
                                world_y: proj_world.y,
                            },
                        });
                    }
                }
                Task::none()
            }
            Message::CanvasScroll {
                x,
                y,
                delta_y,
                canvas_w,
                canvas_h,
            } => {
                self.canvas_size = (f64::from(canvas_w), f64::from(canvas_h));
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_canvas_size(self.canvas_size.0, self.canvas_size.1);
                    let factor = if delta_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
                    ed.viewport_mut().zoom_at(f64::from(x), f64::from(y), factor);
                }
                Task::none()
            }
            Message::CanvasCursorLeft => {
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.cursor_world = None;
                    ed.cursor_screen = None;
                    ed.hovered_presence_id = None;
                    ed.hovered_handle = None;
                }
                Task::none()
            }
            Message::InlineCanvasLabelChanged(s) => {
                if let Some(ir) = &mut self.inline_rename {
                    ir.buf = s;
                }
                Task::none()
            }
            Message::CommitInlineCanvasLabel => {
                if let Some(ir) = self.inline_rename.take() {
                    if let Screen::Editor(ed) = &mut self.screen {
                        ed.rename_footprint(&ir.fp_id, &ir.buf);
                    }
                    self.sync_editor_after_mutation(true);
                }
                Task::none()
            }
            Message::CancelInlineCanvasLabel => {
                self.inline_rename = None;
                Task::none()
            }
            Message::InlineAnnotTextAction(action) => {
                if let Some(it) = &mut self.inline_annot_text {
                    it.content.perform(action);
                }
                Task::none()
            }
            Message::CommitInlineAnnotText => {
                if let Some(it) = self.inline_annot_text.take() {
                    let text_val = it.content.text();
                    if let Screen::Editor(ed) = &mut self.screen {
                        if let Some(id) = it.target_id {
                            ed.update_annotation_text(&id, &text_val);
                        } else {
                            ed.add_text_annotation(it.world, &text_val);
                        }
                    }
                    self.sync_editor_after_mutation(true);
                }
                Task::none()
            }
            Message::CancelInlineAnnotText => {
                self.inline_annot_text = None;
                Task::none()
            }

            // =================================================================
            // COPY & PASTE (REVIT-STYLE GHOST OUTLINE PLACEMENT)
            // =================================================================
            Message::CopySelection => {
                self.apply_inspector_changes(false);
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.copy_selection()
                } else {
                    None
                };
                self.maybe_toast(toast);
                Task::none()
            }
            Message::StartPaste => {
                self.apply_inspector_changes(false);
                self.inline_rename = None;
                self.inline_annot_text = None;
                self.poly_context_menu = None;
                self.inspector_ui.close_transient_popovers();
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_canvas_size(self.canvas_size.0, self.canvas_size.1);
                    ed.begin_paste(&self.settings)
                } else {
                    None
                };
                self.maybe_toast(toast);
                Task::none()
            }

            // =================================================================
            // PROPERTIES PANEL APPLY / MOUSE-EXIT AUTO-APPLY
            // =================================================================
            Message::ApplyInspectorChanges => {
                self.apply_inspector_changes(true);
                Task::none()
            }
            Message::InspectorPointerExited => {
                self.apply_inspector_changes(false);
                Task::none()
            }

            // =================================================================
            // FREE-DRAW POLYGON VERTEX EDITING
            // =================================================================
            Message::EnterPolyVertexEdit => {
                self.apply_inspector_changes(false);
                if let Screen::Editor(ed) = &mut self.screen
                    && let Some(fp_id) = ed.anchor_footprint().map(|f| f.id.clone())
                {
                    ed.enter_poly_vertex_edit(&fp_id);
                    self.inspector_ui.sync_from_anchor(ed, &self.settings);
                }
                Task::none()
            }
            Message::ExitPolyVertexEdit => {
                self.poly_context_menu = None;
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.exit_poly_vertex_edit();
                    self.inspector_ui.sync_from_anchor(ed, &self.settings);
                }
                Task::none()
            }
            Message::PolyMenuInsertVertex {
                fp_id,
                after_idx,
                world_x,
                world_y,
            } => {
                self.poly_context_menu = None;
                let res = if let Screen::Editor(ed) = &mut self.screen {
                    Some(ed.insert_poly_vertex(&fp_id, after_idx, Vec2::new(world_x, world_y)))
                } else {
                    None
                };
                if let Some(r) = res {
                    match r {
                        Ok(t) => {
                            self.show_toast(t);
                            self.sync_editor_after_mutation(true);
                        }
                        Err(e) => self.show_toast(Toast::error(e)),
                    }
                }
                Task::none()
            }
            Message::PolyMenuRemoveVertex { fp_id, vertex_idx } => {
                self.poly_context_menu = None;
                let res = if let Screen::Editor(ed) = &mut self.screen {
                    Some(ed.remove_poly_vertex(&fp_id, vertex_idx))
                } else {
                    None
                };
                if let Some(r) = res {
                    match r {
                        Ok(t) => {
                            self.show_toast(t);
                            self.sync_editor_after_mutation(true);
                        }
                        Err(e) => self.show_toast(Toast::error(e)),
                    }
                }
                Task::none()
            }
            Message::SetVertexLock {
                fp_id,
                vertex_idx,
                lock,
            } => {
                self.poly_context_menu = None;
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_vertex_lock(&fp_id, vertex_idx, lock)
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::StartCustomAxisPick { fp_id, vertex_idx } => {
                self.poly_context_menu = None;
                if let Screen::Editor(ed) = &mut self.screen {
                    let t = ed.start_custom_axis_pick(&fp_id, vertex_idx);
                    self.show_toast(t);
                }
                Task::none()
            }
            Message::CancelCustomAxisPick => {
                if let Screen::Editor(ed) = &mut self.screen
                    && ed.cancel_custom_axis_pick()
                {
                    self.show_toast(Toast::info("Custom axis selection cancelled"));
                }
                Task::none()
            }
            Message::LineMenuInsertVertex {
                annot_id,
                after_idx,
                world_x,
                world_y,
            } => {
                self.poly_context_menu = None;
                let res = if let Screen::Editor(ed) = &mut self.screen {
                    Some(ed.insert_annot_line_vertex(
                        &annot_id,
                        after_idx,
                        Vec2::new(world_x, world_y),
                    ))
                } else {
                    None
                };
                if let Some(r) = res {
                    match r {
                        Ok(t) => {
                            self.show_toast(t);
                            self.sync_editor_after_mutation(true);
                        }
                        Err(e) => self.show_toast(Toast::error(e)),
                    }
                }
                Task::none()
            }
            Message::LineMenuRemoveVertex {
                annot_id,
                vertex_idx,
            } => {
                self.poly_context_menu = None;
                let res = if let Screen::Editor(ed) = &mut self.screen {
                    Some(ed.remove_annot_line_vertex(&annot_id, vertex_idx))
                } else {
                    None
                };
                if let Some(r) = res {
                    match r {
                        Ok(t) => {
                            self.show_toast(t);
                            self.sync_editor_after_mutation(true);
                        }
                        Err(e) => self.show_toast(Toast::error(e)),
                    }
                }
                Task::none()
            }
            Message::ClosePolyContextMenu => {
                self.poly_context_menu = None;
                Task::none()
            }

            // =================================================================
            // PER-FLOOR ANNOTATIONS INSPECTOR & TOOL OPTIONS (STAGED UNTIL APPLY / EXIT)
            // =================================================================
            Message::SetAnnotColor(hex) => {
                if let Some(norm) = normalize_hex(&hex) {
                    self.inspector_ui.pending_annot_color = Some(norm.clone());
                    self.inspector_ui.annot_hex_buf = norm;
                    self.inspector_ui.annot_hex_dirty = false;
                    self.inspector_ui.annot_hex_invalid = false;
                }
                Task::none()
            }
            Message::AnnotHexChanged(s) => {
                self.inspector_ui.annot_hex_buf = s;
                self.inspector_ui.annot_hex_dirty = true;
                self.inspector_ui.annot_hex_invalid = false;
                Task::none()
            }
            Message::SetAnnotStrokeWidth(w) => {
                self.inspector_ui.pending_annot_stroke_width = Some(w);
                Task::none()
            }
            Message::SetAnnotLineStartArrow(arrow) => {
                self.inspector_ui.pending_annot_start_arrow = Some(arrow);
                Task::none()
            }
            Message::SetAnnotLineEndArrow(arrow) => {
                self.inspector_ui.pending_annot_end_arrow = Some(arrow);
                Task::none()
            }
            Message::ToggleAnnotLineDashed(v) => {
                self.inspector_ui.pending_annot_dashed = Some(v);
                Task::none()
            }
            Message::AnnotTextEditorAction(action) => {
                let is_edit = action.is_edit();
                self.inspector_ui.annot_text_editor.perform(action);
                if is_edit {
                    self.inspector_ui.annot_text_dirty = true;
                }
                Task::none()
            }
            Message::SetAnnotTextSize(sz) => {
                self.inspector_ui.pending_annot_text_size = Some(sz);
                Task::none()
            }
            Message::ToggleAnnotTextBold(b) => {
                self.inspector_ui.pending_annot_text_bold = Some(b);
                Task::none()
            }
            Message::ToggleAnnotTextLeader(v) => {
                self.inspector_ui.pending_annot_text_leader = Some(v);
                Task::none()
            }
            Message::SetAnnotTextLeaderArrow(arrow) => {
                self.inspector_ui.pending_annot_leader_arrow = Some(arrow);
                Task::none()
            }
            Message::AnnotLeaderGapChanged(s) => {
                self.inspector_ui.annot_leader_gap_buf = s;
                self.inspector_ui.annot_leader_gap_dirty = true;
                self.inspector_ui.annot_leader_gap_invalid = false;
                Task::none()
            }
            Message::SetAnnotLeaderTextAttach(attach) => {
                self.inspector_ui.pending_annot_leader_attach = Some(attach);
                Task::none()
            }
            Message::DetachAnnotTextLeader => {
                self.apply_inspector_changes(false);
                if let Screen::Editor(ed) = &mut self.screen
                    && let Some(id) = ed.anchor_annotation_id().map(str::to_string)
                {
                    ed.detach_text_leader(&id);
                }
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::SetAnnotSymbolKind(sym) => {
                self.inspector_ui.pending_annot_symbol = Some(sym);
                if !sym.is_enclosed() {
                    self.inspector_ui.pending_annot_symbol_filled = Some(false);
                }
                Task::none()
            }
            Message::ToggleAnnotSymbolFilled(filled) => {
                self.inspector_ui.pending_annot_symbol_filled = Some(filled);
                Task::none()
            }
            Message::AnnotSymbolRotChanged(s) => {
                self.inspector_ui.annot_sym_rot_buf = s;
                self.inspector_ui.annot_sym_rot_dirty = true;
                self.inspector_ui.annot_sym_rot_invalid = false;
                Task::none()
            }
            Message::DeleteSelectedAnnotation => {
                self.inspector_ui.clear_pending_flags();
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.delete_selected_annotation()
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }

            // =================================================================
            // INSPECTOR: FLOOR, ROOM LIST, CATEGORIES
            // =================================================================
            Message::InspectorRoomClick { presence_id } => {
                self.inspector_ui.close_transient_popovers();
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.select_presence(&presence_id, self.ctrl_held);
                    self.inspector_ui.sync_from_anchor(ed, &self.settings);
                }
                Task::none()
            }
            Message::InspectorRoomHover(opt) => {
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.hovered_presence_id = opt;
                }
                Task::none()
            }
            Message::NewCategoryNameChanged(s) => {
                self.inspector_ui.new_cat_name = s;
                Task::none()
            }
            Message::AddCategory => {
                let name = self.inspector_ui.new_cat_name.clone();
                if let Screen::Editor(ed) = &mut self.screen {
                    match ed.add_category(&name) {
                        Ok(t) => {
                            self.inspector_ui.new_cat_name.clear();
                            self.show_toast(t);
                            self.sync_editor_after_mutation(false);
                        }
                        Err(e) => self.show_toast(Toast::error(e)),
                    }
                }
                Task::none()
            }
            Message::StartRenameCategory(cat_id) => {
                if let Screen::Editor(ed) = &self.screen
                    && let Some(c) = ed.project.category(&cat_id) {
                        self.inspector_ui.renaming_cat_id = Some(cat_id);
                        self.inspector_ui.rename_cat_buf = c.name.clone();
                        return operation::focus(Id::new("cat-rename-input"));
                    }
                Task::none()
            }
            Message::RenameCategoryChanged(s) => {
                self.inspector_ui.rename_cat_buf = s;
                Task::none()
            }
            Message::CommitRenameCategory => {
                let Some(cat_id) = self.inspector_ui.renaming_cat_id.clone() else {
                    return Task::none();
                };
                let name = self.inspector_ui.rename_cat_buf.clone();
                if let Screen::Editor(ed) = &mut self.screen
                    && let Err(e) = ed.rename_category(&cat_id, &name) {
                        self.show_toast(Toast::error(e));
                        return Task::none();
                    }
                self.inspector_ui.renaming_cat_id = None;
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::CancelRenameCategory => {
                self.inspector_ui.renaming_cat_id = None;
                Task::none()
            }
            Message::ToggleCategoryColorPopover(cat_id) => {
                if self.inspector_ui.color_popover_cat_id.as_deref() == Some(cat_id.as_str()) {
                    self.inspector_ui.color_popover_cat_id = None;
                } else {
                    self.inspector_ui.color_popover_cat_id = Some(cat_id.clone());
                    self.inspector_ui.cat_hex_invalid = false;
                    if let Screen::Editor(ed) = &self.screen {
                        self.inspector_ui.cat_hex_buf = ed
                            .project
                            .category(&cat_id)
                            .and_then(|c| c.hex.clone())
                            .unwrap_or_default();
                    }
                }
                Task::none()
            }
            Message::SetCategoryColor(cat_id, hex) => {
                if let Screen::Editor(ed) = &mut self.screen {
                    if let Err(e) = ed.recolor_category(&cat_id, hex.as_deref()) {
                        self.show_toast(Toast::error(e));
                    } else {
                        self.inspector_ui.color_popover_cat_id = None;
                        self.sync_editor_after_mutation(false);
                    }
                }
                Task::none()
            }
            Message::CategoryHexChanged(s) => {
                self.inspector_ui.cat_hex_buf = s;
                self.inspector_ui.cat_hex_invalid = false;
                Task::none()
            }
            Message::CommitCategoryHex(cat_id) => {
                let raw = self.inspector_ui.cat_hex_buf.clone();
                if normalize_hex(&raw).is_none() {
                    self.inspector_ui.cat_hex_invalid = true;
                    self.show_toast(Toast::error("Enter a valid hex colour like #C9D6BF"));
                    return Task::none();
                }
                if let Screen::Editor(ed) = &mut self.screen {
                    if let Err(e) = ed.recolor_category(&cat_id, Some(&raw)) {
                        self.show_toast(Toast::error(e));
                    } else {
                        self.inspector_ui.color_popover_cat_id = None;
                        self.inspector_ui.cat_hex_invalid = false;
                        self.sync_editor_after_mutation(false);
                    }
                }
                Task::none()
            }
            Message::DeleteCategory(cat_id) => {
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.delete_category(&cat_id)
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }

            // =================================================================
            // INSPECTOR: SELECTED ROOM (STAGED UNTIL APPLY / MOUSE-EXIT)
            // =================================================================
            Message::RoomLabelChanged(s) => {
                self.inspector_ui.label_buf = s;
                self.inspector_ui.label_dirty = true;
                Task::none()
            }
            Message::AssignCategory(choice) => {
                self.inspector_ui.pending_category_id = Some(choice.id);
                Task::none()
            }
            Message::GeomFieldChanged(key, val) => {
                self.inspector_ui.geom_bufs.insert(key, val);
                self.inspector_ui.geom_dirty.insert(key);
                self.inspector_ui.geom_invalid.insert(key, false);
                Task::none()
            }
            Message::ToggleAreaLock(lock) => {
                self.inspector_ui.pending_area_lock = Some(lock);
                Task::none()
            }
            Message::UnglueWall(gid) => {
                self.apply_inspector_changes(false);
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.unglue(&gid)
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::UnglueAllForRoom(fp_id) => {
                self.apply_inspector_changes(false);
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.unglue_all_for_footprint(&fp_id)
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::AreaTargetChanged(s) => {
                self.inspector_ui.area_target_buf = s;
                self.inspector_ui.area_target_dirty = true;
                self.inspector_ui.area_target_invalid = false;
                Task::none()
            }
            Message::ToggleRoomShowLabel(v) => {
                self.inspector_ui.pending_show_label = Some(v);
                Task::none()
            }
            Message::ToggleRoomShowDims(v) => {
                self.inspector_ui.pending_show_dims = Some(v);
                Task::none()
            }
            Message::ToggleRoomShowArea(v) => {
                self.inspector_ui.pending_show_area = Some(v);
                Task::none()
            }
            Message::ResetRoomLabelPosition => {
                self.apply_inspector_changes(false);
                let changed = if let Screen::Editor(ed) = &mut self.screen {
                    ed.anchor_footprint()
                        .map(|f| f.id.clone())
                        .is_some_and(|id| ed.reset_room_label_position(&id))
                } else {
                    false
                };
                if changed {
                    self.show_toast(Toast::info("Label position reset to automatic"));
                    self.sync_editor_after_mutation(false);
                }
                Task::none()
            }
            Message::DuplicateRoom => {
                self.apply_inspector_changes(false);
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.duplicate_selection()
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::ReorderLayer(action) => {
                self.apply_inspector_changes(false);
                let changed = if let Screen::Editor(ed) = &mut self.screen {
                    ed.reorder_selection(action)
                } else {
                    false
                };
                if changed {
                    self.sync_editor_after_mutation(false);
                }
                Task::none()
            }

            // =================================================================
            // FILL PALETTE & CUSTOM HSV COLOUR PICKER
            // =================================================================
            Message::ToggleFillPopover => {
                if self.inspector_ui.fill_popover_open || self.inspector_ui.custom_picker_open {
                    self.inspector_ui.fill_popover_open = false;
                    self.inspector_ui.custom_picker_open = false;
                    if let Screen::Editor(ed) = &mut self.screen {
                        ed.preview_fill_hex = None;
                    }
                } else {
                    self.inspector_ui.fill_popover_open = true;
                    self.inspector_ui.custom_picker_open = false;
                }
                Task::none()
            }
            Message::ApplyFillSwatch(hex) => {
                self.inspector_ui.fill_popover_open = false;
                self.inspector_ui.custom_picker_open = false;
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.apply_fill_to_selection(hex.as_deref())
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::RemoveSavedPaletteColor(hex) => {
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.remove_palette_color(&hex)
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::OpenCustomColorPicker => {
                if let Screen::Editor(ed) = &mut self.screen {
                    let start_hex = ed
                        .anchor_footprint()
                        .map(|fp| ed.project.effective_fill(fp).hex().to_string())
                        .unwrap_or_else(|| "#BCCFDD".into());
                    let (r, g, b) = hex_to_rgb(&start_hex).unwrap_or((188, 207, 221));
                    let (h, s, v) = rgb_to_hsv(r, g, b);
                    self.inspector_ui.picker_h = h;
                    self.inspector_ui.picker_s = s;
                    self.inspector_ui.picker_v = v;
                    self.inspector_ui.picker_hex_buf = start_hex.clone();
                    self.inspector_ui.picker_hex_invalid = false;
                    self.inspector_ui.picker_r_buf = r.to_string();
                    self.inspector_ui.picker_g_buf = g.to_string();
                    self.inspector_ui.picker_b_buf = b.to_string();
                    self.inspector_ui.picker_rgb_invalid = [false; 3];
                    self.inspector_ui.picker_low_contrast = is_low_contrast_against_ink(&start_hex);
                    self.inspector_ui.custom_picker_open = true;
                    ed.preview_fill_hex = Some(start_hex);
                }
                Task::none()
            }
            Message::PickerSvChanged(s, v) => {
                self.inspector_ui.picker_s = s;
                self.inspector_ui.picker_v = v;
                self.sync_picker_from_hsv();
                Task::none()
            }
            Message::PickerHueChanged(h) => {
                self.inspector_ui.picker_h = h;
                self.sync_picker_from_hsv();
                Task::none()
            }
            Message::PickerHexChanged(s) => {
                self.inspector_ui.picker_hex_buf = s.clone();
                if let Some((r, g, b)) = hex_to_rgb(&s) {
                    let norm = rgb_to_hex(r, g, b);
                    let (h, sat, val) = rgb_to_hsv(r, g, b);
                    self.inspector_ui.picker_h = h;
                    self.inspector_ui.picker_s = sat;
                    self.inspector_ui.picker_v = val;
                    self.inspector_ui.picker_r_buf = r.to_string();
                    self.inspector_ui.picker_g_buf = g.to_string();
                    self.inspector_ui.picker_b_buf = b.to_string();
                    self.inspector_ui.picker_hex_invalid = false;
                    self.inspector_ui.picker_rgb_invalid = [false; 3];
                    self.inspector_ui.picker_low_contrast =
                        is_low_contrast_hysteresis(&norm, self.inspector_ui.picker_low_contrast);
                    if let Screen::Editor(ed) = &mut self.screen {
                        ed.preview_fill_hex = Some(norm);
                    }
                } else {
                    self.inspector_ui.picker_hex_invalid = true;
                }
                Task::none()
            }
            Message::PickerRgbChanged(ch, s) => {
                match ch {
                    0 => self.inspector_ui.picker_r_buf = s,
                    1 => self.inspector_ui.picker_g_buf = s,
                    _ => self.inspector_ui.picker_b_buf = s,
                }
                let pr = self.inspector_ui.picker_r_buf.trim().parse::<u8>();
                let pg = self.inspector_ui.picker_g_buf.trim().parse::<u8>();
                let pb = self.inspector_ui.picker_b_buf.trim().parse::<u8>();
                self.inspector_ui.picker_rgb_invalid = [pr.is_err(), pg.is_err(), pb.is_err()];
                if let (Ok(r), Ok(g), Ok(b)) = (pr, pg, pb) {
                    let hex = rgb_to_hex(r, g, b);
                    let (h, sat, val) = rgb_to_hsv(r, g, b);
                    self.inspector_ui.picker_h = h;
                    self.inspector_ui.picker_s = sat;
                    self.inspector_ui.picker_v = val;
                    self.inspector_ui.picker_hex_buf = hex.clone();
                    self.inspector_ui.picker_hex_invalid = false;
                    self.inspector_ui.picker_low_contrast =
                        is_low_contrast_hysteresis(&hex, self.inspector_ui.picker_low_contrast);
                    if let Screen::Editor(ed) = &mut self.screen {
                        ed.preview_fill_hex = Some(hex);
                    }
                }
                Task::none()
            }
            Message::SavePickerColorToPalette => {
                let (r, g, b) = hsv_to_rgb(
                    self.inspector_ui.picker_h,
                    self.inspector_ui.picker_s,
                    self.inspector_ui.picker_v,
                );
                let hex = rgb_to_hex(r, g, b);
                if let Screen::Editor(ed) = &mut self.screen {
                    let t = ed.save_palette_color(&hex);
                    self.show_toast(t);
                    self.sync_editor_after_mutation(false);
                }
                Task::none()
            }
            Message::ApplyCustomColorPicker => {
                let (r, g, b) = hsv_to_rgb(
                    self.inspector_ui.picker_h,
                    self.inspector_ui.picker_s,
                    self.inspector_ui.picker_v,
                );
                let hex = rgb_to_hex(r, g, b);
                self.inspector_ui.custom_picker_open = false;
                self.inspector_ui.fill_popover_open = false;
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.apply_fill_to_selection(Some(&hex))
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::CancelCustomColorPicker => {
                self.inspector_ui.custom_picker_open = false;
                self.inspector_ui.fill_popover_open = true;
                if let Screen::Editor(ed) = &mut self.screen {
                    ed.preview_fill_hex = None;
                }
                Task::none()
            }

            // =================================================================
            // MULTI-FLOOR PRESENCES (OPTION B)
            // =================================================================
            Message::ChangePresenceRole {
                floor_id,
                presence_id,
                role,
            } => {
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.set_presence_role(&floor_id, &presence_id, role)
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::ToggleShowOtherFloorsPicker => {
                if self.inspector_ui.other_floors_open {
                    self.inspector_ui.other_floors_open = false;
                } else if let Screen::Editor(ed) = &self.screen
                    && let Some(fp) = ed.anchor_footprint() {
                        self.inspector_ui.other_floor_checks.clear();
                        self.inspector_ui.other_floor_roles.clear();
                        for (fl_id, _) in ed.available_other_floors(&fp.id) {
                            self.inspector_ui.other_floor_checks.insert(fl_id.clone(), false);
                            self.inspector_ui
                                .other_floor_roles
                                .insert(fl_id, PresenceRole::OpenToBelow);
                        }
                        self.inspector_ui.other_floors_open = true;
                    }
                Task::none()
            }
            Message::ToggleOtherFloorCheck(fl_id, checked) => {
                self.inspector_ui.other_floor_checks.insert(fl_id, checked);
                Task::none()
            }
            Message::ChangeOtherFloorRole(fl_id, role) => {
                self.inspector_ui.other_floor_roles.insert(fl_id, role);
                Task::none()
            }
            Message::ApplyShowOtherFloors => {
                let additions: Vec<(String, PresenceRole)> = self
                    .inspector_ui
                    .other_floor_checks
                    .iter()
                    .filter(|&(_, &checked)| checked)
                    .map(|(fl_id, _)| {
                        let role = self
                            .inspector_ui
                            .other_floor_roles
                            .get(fl_id)
                            .copied()
                            .unwrap_or(PresenceRole::OpenToBelow);
                        (fl_id.clone(), role)
                    })
                    .collect();
                self.inspector_ui.other_floors_open = false;
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.anchor_footprint()
                        .map(|f| f.id.clone())
                        .and_then(|id| ed.show_on_other_floors(&id, &additions))
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::AskRemoveFromCurrentFloor => {
                let action = if let Screen::Editor(ed) = &self.screen {
                    ed.anchor_footprint().map(|fp| {
                        (
                            fp.id.clone(),
                            ed.removing_from_current_floor_orphans_openings(&fp.id),
                        )
                    })
                } else {
                    None
                };
                if let Some((fp_id, would_orphan)) = action {
                    if would_orphan {
                        self.inspector_ui.confirming_orphan_remove = true;
                    } else if let Screen::Editor(ed) = &mut self.screen {
                        let t = ed.remove_from_current_floor(&fp_id);
                        self.maybe_toast(t);
                        self.sync_editor_after_mutation(true);
                    }
                }
                Task::none()
            }
            Message::ConfirmRemoveFromCurrentFloor => {
                self.inspector_ui.confirming_orphan_remove = false;
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.anchor_footprint()
                        .map(|f| f.id.clone())
                        .and_then(|id| ed.remove_from_current_floor(&id))
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::CancelRemoveFromCurrentFloor => {
                self.inspector_ui.confirming_orphan_remove = false;
                Task::none()
            }
            Message::DeleteSelectedFromFloor => {
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.delete_selected()
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::DeleteRoomEverywhere => {
                self.inspector_ui.confirming_orphan_remove = false;
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.anchor_footprint()
                        .map(|f| f.id.clone())
                        .and_then(|id| ed.delete_room_everywhere(&id))
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }

            // =================================================================
            // GLOBAL KEYBOARD, AUTOSAVE TICK, WINDOW CLOSE FLUSH
            // =================================================================
            Message::KeyboardEvent { event, captured } => self.handle_keyboard(event, captured),
            Message::Tick => {
                if let Some(since) = self.pending_save_since
                    && since.elapsed() >= Duration::from_millis(AUTOSAVE_DEBOUNCE_MS) {
                        self.flush_active_project_save();
                    }
                if let Some((_, shown_at)) = &self.toast
                    && shown_at.elapsed() >= Duration::from_secs(TOAST_TTL_SECS) {
                        self.toast = None;
                    }
                Task::none()
            }
            Message::WindowCloseRequested(id) => {
                self.apply_inspector_changes(false);
                self.flush_active_project_save();
                window::close(id)
            }
        }
    }

    fn apply_inspector_changes(&mut self, explicit_apply: bool) {
        if !self.inspector_ui.has_pending_changes() {
            return;
        }
        let Screen::Editor(ed) = &mut self.screen else {
            return;
        };

        let before_project = ed.project.clone();
        let before_floor = ed.active_floor_id.clone();
        let prev_undo = ed.history.undo_len();
        let mut had_validation_error = false;
        let mut first_error_toast: Option<Toast> = None;
        let mut info_toast: Option<Toast> = None;

        let mut record_error = |msg: String, already_invalid: bool| {
            had_validation_error = true;
            if (explicit_apply || !already_invalid) && first_error_toast.is_none() {
                first_error_toast = Some(Toast::error(msg));
            }
        };

        // 1. Selected Room staged properties
        if let Some(fp_id) = ed.anchor_footprint().map(|f| f.id.clone()) {
            if self.inspector_ui.label_dirty {
                let label = self.inspector_ui.label_buf.clone();
                ed.rename_footprint(&fp_id, &label);
                self.inspector_ui.label_dirty = false;
            }
            if let Some(cat_opt) = self.inspector_ui.pending_category_id.take()
                && let Some(t) = ed.apply_category_to_selection(cat_opt.as_deref())
            {
                info_toast = Some(t);
            }
            // Unlock BEFORE applying geometry edits so unlocking + editing dims works in one Apply
            if self.inspector_ui.pending_area_lock == Some(false) {
                self.inspector_ui.pending_area_lock = None;
                if let Some(t) = ed.toggle_area_lock(&fp_id, false) {
                    info_toast = Some(t);
                }
            }

            const GEOM_ORDER: &[GeomFieldKey] = &[
                GeomFieldKey::RectX,
                GeomFieldKey::RectY,
                GeomFieldKey::RectW,
                GeomFieldKey::RectH,
                GeomFieldKey::CircleCx,
                GeomFieldKey::CircleCy,
                GeomFieldKey::CircleR,
                GeomFieldKey::TriX(0),
                GeomFieldKey::TriY(0),
                GeomFieldKey::TriX(1),
                GeomFieldKey::TriY(1),
                GeomFieldKey::TriX(2),
                GeomFieldKey::TriY(2),
                GeomFieldKey::LX,
                GeomFieldKey::LY,
                GeomFieldKey::LW,
                GeomFieldKey::LH,
                GeomFieldKey::LLegW,
                GeomFieldKey::LLegH,
                GeomFieldKey::RotationDeg,
            ];

            for &key in GEOM_ORDER {
                if !self.inspector_ui.geom_dirty.contains(&key) {
                    continue;
                }
                let raw = self
                    .inspector_ui
                    .geom_bufs
                    .get(&key)
                    .cloned()
                    .unwrap_or_default();
                let was_invalid = self
                    .inspector_ui
                    .geom_invalid
                    .get(&key)
                    .copied()
                    .unwrap_or(false);

                let parsed_edit = if key == GeomFieldKey::RotationDeg {
                    match raw.trim().trim_end_matches('°').parse::<f64>() {
                        Ok(deg) if deg.is_finite() => Ok(GeometryNumericEdit::RotationDeg(deg)),
                        _ => Err("Enter a valid rotation angle in degrees".to_string()),
                    }
                } else if let Some(meters) = parse_length(&raw, self.settings.unit) {
                    Ok(match key {
                        GeomFieldKey::RectX => GeometryNumericEdit::RectX(meters),
                        GeomFieldKey::RectY => GeometryNumericEdit::RectY(meters),
                        GeomFieldKey::RectW => GeometryNumericEdit::RectW(meters),
                        GeomFieldKey::RectH => GeometryNumericEdit::RectH(meters),
                        GeomFieldKey::CircleCx => GeometryNumericEdit::CircleCx(meters),
                        GeomFieldKey::CircleCy => GeometryNumericEdit::CircleCy(meters),
                        GeomFieldKey::CircleR => GeometryNumericEdit::CircleR(meters),
                        GeomFieldKey::TriX(i) => GeometryNumericEdit::TriVertex {
                            index: i,
                            x: Some(meters),
                            y: None,
                        },
                        GeomFieldKey::TriY(i) => GeometryNumericEdit::TriVertex {
                            index: i,
                            x: None,
                            y: Some(meters),
                        },
                        GeomFieldKey::LX => GeometryNumericEdit::LX(meters),
                        GeomFieldKey::LY => GeometryNumericEdit::LY(meters),
                        GeomFieldKey::LW => GeometryNumericEdit::LW(meters),
                        GeomFieldKey::LH => GeometryNumericEdit::LH(meters),
                        GeomFieldKey::LLegW => GeometryNumericEdit::LLegW(meters),
                        GeomFieldKey::LLegH => GeometryNumericEdit::LLegH(meters),
                        GeomFieldKey::RotationDeg => unreachable!(),
                    })
                } else {
                    Err("Enter a valid dimension".to_string())
                };

                match parsed_edit {
                    Ok(edit) => match ed.apply_geometry_numeric(&fp_id, edit) {
                        Ok(opt_t) => {
                            self.inspector_ui.geom_dirty.remove(&key);
                            self.inspector_ui.geom_invalid.insert(key, false);
                            if let Some(t) = opt_t {
                                info_toast = Some(t);
                            }
                        }
                        Err(e) => {
                            self.inspector_ui.geom_invalid.insert(key, true);
                            record_error(e, was_invalid);
                        }
                    },
                    Err(e) => {
                        self.inspector_ui.geom_invalid.insert(key, true);
                        record_error(e, was_invalid);
                    }
                }
            }

            // Lock AFTER geometry edits
            if self.inspector_ui.pending_area_lock == Some(true) {
                self.inspector_ui.pending_area_lock = None;
                if let Some(t) = ed.toggle_area_lock(&fp_id, true) {
                    info_toast = Some(t);
                }
            }

            if self.inspector_ui.area_target_dirty {
                let was_invalid = self.inspector_ui.area_target_invalid;
                if let Some(sqm) =
                    parse_area(&self.inspector_ui.area_target_buf, self.settings.unit)
                {
                    match ed.set_area_target(&fp_id, sqm) {
                        Ok(opt_t) => {
                            self.inspector_ui.area_target_dirty = false;
                            self.inspector_ui.area_target_invalid = false;
                            if let Some(t) = opt_t {
                                info_toast = Some(t);
                            }
                        }
                        Err(e) => {
                            self.inspector_ui.area_target_invalid = true;
                            record_error(e, was_invalid);
                        }
                    }
                } else {
                    self.inspector_ui.area_target_invalid = true;
                    record_error("Enter a positive area".into(), was_invalid);
                }
            }

            let show_l = self.inspector_ui.pending_show_label.take();
            let show_d = self.inspector_ui.pending_show_dims.take();
            let show_a = self.inspector_ui.pending_show_area.take();
            if show_l.is_some() || show_d.is_some() || show_a.is_some() {
                ed.set_footprint_annotations(&fp_id, show_l, show_d, show_a);
            }
        }

        // 2. Annotation (selected annotations &/or active annotation tool defaults) staged properties
        let has_annot_sel = !ed.selected_annotations.is_empty();
        let has_annot_tool = ed.tool.is_annotation();
        if has_annot_sel || has_annot_tool {
            // Colour (hex input takes priority over earlier swatch click if edited)
            if self.inspector_ui.annot_hex_dirty {
                let was_invalid = self.inspector_ui.annot_hex_invalid;
                let raw = self.inspector_ui.annot_hex_buf.clone();
                if let Some(norm) = normalize_hex(&raw) {
                    if has_annot_sel {
                        let _ = ed.set_selected_annotations_color(&norm);
                    }
                    if ed.tool == Tool::AnnotHighlighter {
                        ed.annot_config.highlighter_color = norm.clone();
                    } else if has_annot_tool {
                        ed.annot_config.color = norm.clone();
                    }
                    self.inspector_ui.annot_hex_buf = norm;
                    self.inspector_ui.annot_hex_dirty = false;
                    self.inspector_ui.annot_hex_invalid = false;
                    self.inspector_ui.pending_annot_color = None;
                } else {
                    self.inspector_ui.annot_hex_invalid = true;
                    record_error("Enter a valid hex colour like #DC2626".into(), was_invalid);
                }
            } else if let Some(norm) = self.inspector_ui.pending_annot_color.take() {
                if has_annot_sel {
                    let _ = ed.set_selected_annotations_color(&norm);
                }
                if ed.tool == Tool::AnnotHighlighter {
                    ed.annot_config.highlighter_color = norm;
                } else if has_annot_tool {
                    ed.annot_config.color = norm;
                }
            }

            // Stroke width
            if let Some(w) = self.inspector_ui.pending_annot_stroke_width.take() {
                if has_annot_sel {
                    ed.set_selected_annotations_stroke_width(w);
                }
                if ed.tool == Tool::AnnotHighlighter {
                    ed.annot_config.highlighter_width = w;
                } else if has_annot_tool {
                    ed.annot_config.stroke_width = w;
                }
            }

            // Line ends & dashed
            let sa = self.inspector_ui.pending_annot_start_arrow.take();
            let ea = self.inspector_ui.pending_annot_end_arrow.take();
            let dashed = self.inspector_ui.pending_annot_dashed.take();
            if sa.is_some() || ea.is_some() || dashed.is_some() {
                if has_annot_sel {
                    ed.set_selected_annotations_line_style(sa, ea, dashed);
                }
                if ed.tool == Tool::AnnotLine || !has_annot_sel {
                    if let Some(v) = sa {
                        ed.annot_config.start_arrow = v;
                    }
                    if let Some(v) = ea {
                        ed.annot_config.end_arrow = v;
                    }
                    if let Some(v) = dashed {
                        ed.annot_config.line_dashed = v;
                    }
                }
            }

            // Multiline text content
            if self.inspector_ui.annot_text_dirty {
                let txt = self.inspector_ui.annot_text_editor.text();
                if let Some(id) = ed.anchor_annotation_id().map(str::to_string) {
                    ed.update_annotation_text(&id, &txt);
                }
                self.inspector_ui.annot_text_dirty = false;
            }

            // Text font size / bold
            let sz = self.inspector_ui.pending_annot_text_size.take();
            let bold = self.inspector_ui.pending_annot_text_bold.take();
            if sz.is_some() || bold.is_some() {
                if has_annot_sel {
                    ed.set_selected_annotations_text_style(sz, bold);
                }
                if ed.tool == Tool::AnnotText || !has_annot_sel {
                    if let Some(v) = sz {
                        ed.annot_config.text_size = v;
                    }
                    if let Some(v) = bold {
                        ed.annot_config.text_bold = v;
                    }
                }
            }

            // Text leader toggle
            if let Some(v) = self.inspector_ui.pending_annot_text_leader.take() {
                if has_annot_sel {
                    ed.set_selected_annotations_text_leader(v);
                }
                if ed.tool == Tool::AnnotText || !has_annot_sel {
                    ed.annot_config.text_has_leader = v;
                }
            }

            // Text leader tip arrow
            if let Some(arrow) = self.inspector_ui.pending_annot_leader_arrow.take() {
                if has_annot_sel {
                    ed.set_selected_annotations_text_leader_arrow(arrow);
                }
                if ed.tool == Tool::AnnotText || !has_annot_sel {
                    ed.annot_config.text_leader_arrow = arrow;
                }
            }

            // Text leader spacing (px)
            if self.inspector_ui.annot_leader_gap_dirty {
                let was_invalid = self.inspector_ui.annot_leader_gap_invalid;
                let raw = self.inspector_ui.annot_leader_gap_buf.trim();
                match raw.parse::<f64>() {
                    Ok(gap) if gap.is_finite() && (0.0..=200.0).contains(&gap) => {
                        if has_annot_sel {
                            ed.set_selected_annotations_text_leader_gap(gap);
                        }
                        if ed.tool == Tool::AnnotText || !has_annot_sel {
                            ed.annot_config.text_leader_gap = gap;
                        }
                        self.inspector_ui.annot_leader_gap_dirty = false;
                        self.inspector_ui.annot_leader_gap_invalid = false;
                    }
                    _ => {
                        self.inspector_ui.annot_leader_gap_invalid = true;
                        record_error(
                            "Enter a leader spacing between 0 and 200 px".into(),
                            was_invalid,
                        );
                    }
                }
            }

            // Text leader vertical attachment (Revit-style Top / Middle / Bottom)
            if let Some(attach) = self.inspector_ui.pending_annot_leader_attach.take() {
                if has_annot_sel {
                    ed.set_selected_annotations_text_leader_attach(attach);
                }
                if ed.tool == Tool::AnnotText || !has_annot_sel {
                    ed.annot_config.text_leader_text_attach = attach;
                }
            }

            // Symbol kind / filled / rotation
            let sym = self.inspector_ui.pending_annot_symbol.take();
            let filled = self.inspector_ui.pending_annot_symbol_filled.take();
            let mut rot: Option<f64> = None;
            if self.inspector_ui.annot_sym_rot_dirty {
                let was_invalid = self.inspector_ui.annot_sym_rot_invalid;
                let raw = self
                    .inspector_ui
                    .annot_sym_rot_buf
                    .trim()
                    .trim_end_matches('°');
                match raw.parse::<f64>() {
                    Ok(deg) if deg.is_finite() => {
                        rot = Some(deg);
                        self.inspector_ui.annot_sym_rot_dirty = false;
                        self.inspector_ui.annot_sym_rot_invalid = false;
                    }
                    _ => {
                        self.inspector_ui.annot_sym_rot_invalid = true;
                        record_error("Enter a valid angle in degrees".into(), was_invalid);
                    }
                }
            }
            if sym.is_some() || filled.is_some() || rot.is_some() {
                if has_annot_sel {
                    ed.set_selected_annotations_symbol_style(sym, filled, rot);
                }
                if ed.tool == Tool::AnnotSymbol || !has_annot_sel {
                    if let Some(s) = sym {
                        ed.annot_config.symbol = s;
                        if !s.is_enclosed() {
                            ed.annot_config.symbol_filled = false;
                        }
                    }
                    if let Some(f) = filled {
                        ed.annot_config.symbol_filled = f;
                    }
                }
            }
        }

        // Collapse all applied inspector edits into a single clean undo step.
        ed.collapse_history_since(before_project, before_floor, prev_undo);

        if let Some(err_t) = first_error_toast {
            self.show_toast(err_t);
        } else if let Some(t) = info_toast {
            self.show_toast(t);
        }

        self.sync_editor_after_mutation(!had_validation_error);
    }

    fn sync_picker_from_hsv(&mut self) {
        let (r, g, b) = hsv_to_rgb(
            self.inspector_ui.picker_h,
            self.inspector_ui.picker_s,
            self.inspector_ui.picker_v,
        );
        let hex = rgb_to_hex(r, g, b);
        self.inspector_ui.picker_hex_buf = hex.clone();
        self.inspector_ui.picker_hex_invalid = false;
        self.inspector_ui.picker_r_buf = r.to_string();
        self.inspector_ui.picker_g_buf = g.to_string();
        self.inspector_ui.picker_b_buf = b.to_string();
        self.inspector_ui.picker_rgb_invalid = [false; 3];
        self.inspector_ui.picker_low_contrast =
            is_low_contrast_hysteresis(&hex, self.inspector_ui.picker_low_contrast);
        if let Screen::Editor(ed) = &mut self.screen {
            ed.preview_fill_hex = Some(hex);
        }
    }

    fn handle_keyboard(&mut self, event: keyboard::Event, captured: bool) -> Task<Message> {
        match event {
            keyboard::Event::ModifiersChanged(mods) => {
                self.ctrl_held = mods.control() || mods.logo();
                self.shift_held = mods.shift();
                if let Screen::Editor(ed) = &mut self.screen {
                    let changed = ed.alt_held != mods.alt() || ed.shift_held != mods.shift();
                    ed.alt_held = mods.alt();
                    ed.shift_held = mods.shift();
                    if changed && (ed.gesture.is_some() || ed.rotate_draft.is_some()) {
                        ed.refresh_active_gesture(&self.settings);
                    }
                }
                return Task::none();
            }
            keyboard::Event::KeyReleased { key, modifiers, .. } => {
                if let Screen::Editor(ed) = &mut self.screen {
                    if matches!(key, Key::Named(Named::Space)) {
                        ed.space_held = false;
                    }
                    let next_shift = if matches!(key, Key::Named(Named::Shift)) {
                        false
                    } else {
                        modifiers.shift()
                    };
                    let next_alt = if matches!(key, Key::Named(Named::Alt)) {
                        false
                    } else {
                        modifiers.alt()
                    };
                    let changed = ed.alt_held != next_alt || ed.shift_held != next_shift;
                    self.shift_held = next_shift;
                    ed.alt_held = next_alt;
                    ed.shift_held = next_shift;
                    if changed && (ed.gesture.is_some() || ed.rotate_draft.is_some()) {
                        ed.refresh_active_gesture(&self.settings);
                    }
                }
                return Task::none();
            }
            keyboard::Event::KeyPressed {
                key, modifiers, ..
            } => {
                let ctrl = modifiers.control() || modifiers.logo();
                let next_shift = modifiers.shift() || matches!(key, Key::Named(Named::Shift));
                let next_alt = modifiers.alt() || matches!(key, Key::Named(Named::Alt));
                self.ctrl_held = ctrl;
                self.shift_held = next_shift;
                if let Screen::Editor(ed) = &mut self.screen {
                    let changed = ed.alt_held != next_alt || ed.shift_held != next_shift;
                    ed.alt_held = next_alt;
                    ed.shift_held = next_shift;
                    if changed && (ed.gesture.is_some() || ed.rotate_draft.is_some()) {
                        ed.refresh_active_gesture(&self.settings);
                    }
                }

                // Escape ALWAYS cancels the innermost active interaction cleanly.
                if matches!(key, Key::Named(Named::Escape)) {
                    return self.handle_escape();
                }

                // Ctrl+Enter submits the floating multiline inline text annotation editor
                // (while plain Enter inserts a newline inside the text_editor).
                if self.inline_annot_text.is_some()
                    && ctrl
                    && matches!(key, Key::Named(Named::Enter))
                {
                    return self.update(Message::CommitInlineAnnotText);
                }

                // If a text input captured this key, do NOT run single-key canvas shortcuts.
                if captured {
                    return Task::none();
                }

                if self.export_preview.open {
                    let page_count = if let Screen::Editor(ed) = &self.screen {
                        match (self.export_opts.format, self.export_opts.scope) {
                            (
                                architect_core::export::ExportFormat::Pdf,
                                ExportScope::AllFloorsCombined | ExportScope::AllFloorsSeparate,
                            ) => ed.project.floors.len(),
                            (_, ExportScope::AllFloorsSeparate) => ed.project.floors.len(),
                            _ => 1,
                        }
                    } else {
                        1
                    };
                    match key {
                        Key::Named(Named::ArrowLeft | Named::PageUp) => {
                            if self.export_preview.page_idx > 0 {
                                self.export_preview.page_idx -= 1;
                            }
                        }
                        Key::Named(Named::ArrowRight | Named::PageDown) => {
                            if self.export_preview.page_idx + 1 < page_count {
                                self.export_preview.page_idx += 1;
                            }
                        }
                        Key::Character(ref ch) => match ch.to_ascii_lowercase().as_str() {
                            "f" | "0" => self.export_preview.reset_view(),
                            "+" | "=" => self.export_preview.zoom_centered(1.25),
                            "-" | "_" => self.export_preview.zoom_centered(1.0 / 1.25),
                            _ => {}
                        },
                        _ => {}
                    }
                    return Task::none();
                }

                if self.help_open || self.export_open {
                    return Task::none();
                }

                if !matches!(self.screen, Screen::Editor(_)) {
                    return Task::none();
                }

                // Ctrl / Cmd shortcuts
                if ctrl {
                    if let Key::Character(ref ch) = key {
                        match ch.to_ascii_lowercase().as_str() {
                            "z" if modifiers.shift() => return self.update(Message::Redo),
                            "z" => return self.update(Message::Undo),
                            "y" => return self.update(Message::Redo),
                            "a" => {
                                if let Screen::Editor(ed) = &mut self.screen {
                                    ed.select_all();
                                    self.inspector_ui.sync_from_anchor(ed, &self.settings);
                                }
                                return Task::none();
                            }
                            "c" => return self.update(Message::CopySelection),
                            "v" => return self.update(Message::StartPaste),
                            "d" => return self.update(Message::DuplicateRoom),
                            "e" => {
                                self.apply_inspector_changes(false);
                                return self.update(Message::ToggleExportModal(true));
                            }
                            "s" => {
                                self.apply_inspector_changes(false);
                                if self.flush_active_project_save() {
                                    self.show_toast(Toast::success("Saved"));
                                }
                                return Task::none();
                            }
                            _ => {}
                        }
                    }
                    return Task::none();
                }

                // Non-modifier shortcuts on canvas
                match key {
                    Key::Named(Named::Space) => {
                        if let Screen::Editor(ed) = &mut self.screen {
                            ed.space_held = true;
                        }
                    }
                    Key::Named(Named::Delete | Named::Backspace) => {
                        let toast = if let Screen::Editor(ed) = &mut self.screen {
                            ed.delete_selected()
                        } else {
                            None
                        };
                        self.maybe_toast(toast);
                        self.sync_editor_after_mutation(true);
                    }
                    Key::Named(Named::ArrowLeft) => self.nudge(-1.0, 0.0),
                    Key::Named(Named::ArrowRight) => self.nudge(1.0, 0.0),
                    Key::Named(Named::ArrowUp) => self.nudge(0.0, -1.0),
                    Key::Named(Named::ArrowDown) => self.nudge(0.0, 1.0),
                    Key::Character(ref ch) => match ch.to_ascii_lowercase().as_str() {
                        "v" => return self.update(Message::SelectTool(Tool::Select)),
                        "r" => return self.update(Message::SelectTool(Tool::Rect)),
                        "c" => return self.update(Message::SelectTool(Tool::Circle)),
                        "t" => return self.update(Message::SelectTool(Tool::Tri)),
                        "l" => return self.update(Message::SelectTool(Tool::L)),
                        "p" => return self.update(Message::SelectTool(Tool::FreeDraw)),
                        "g" => return self.update(Message::SelectTool(Tool::Glue)),
                        "o" => return self.update(Message::SelectTool(Tool::Rotate)),
                        "a" => return self.update(Message::SelectTool(Tool::AnnotLine)),
                        "x" => return self.update(Message::SelectTool(Tool::AnnotText)),
                        "b" => return self.update(Message::SelectTool(Tool::AnnotScribble)),
                        "h" => return self.update(Message::SelectTool(Tool::AnnotHighlighter)),
                        "s" => return self.update(Message::SelectTool(Tool::AnnotSymbol)),
                        "f" => return self.update(Message::ZoomFit),
                        "?" => return self.update(Message::ToggleHelp(true)),
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
        Task::none()
    }

    fn nudge(&mut self, dir_x: f64, dir_y: f64) {
        let step = if self.shift_held { 1.0 } else { 0.1 };
        if let Screen::Editor(ed) = &mut self.screen
            && !ed.selection.is_empty() {
                ed.nudge_selection(dir_x * step, dir_y * step);
                self.sync_editor_after_mutation(true);
            }
    }

    fn handle_escape(&mut self) -> Task<Message> {
        if self.help_open {
            self.help_open = false;
            return Task::none();
        }
        if self.export_preview.open {
            self.export_preview.open = false;
            return Task::none();
        }
        if self.export_open {
            self.export_open = false;
            return Task::none();
        }
        if self.inline_rename.is_some() {
            self.inline_rename = None;
            return Task::none();
        }
        if self.inline_annot_text.is_some() {
            self.inline_annot_text = None;
            return Task::none();
        }
        if self.poly_context_menu.is_some() {
            self.poly_context_menu = None;
            return Task::none();
        }
        if self.snap_menu_open {
            self.snap_menu_open = false;
            return Task::none();
        }
        if self.header_ui.renaming_project {
            self.header_ui.renaming_project = false;
            return Task::none();
        }
        if self.header_ui.renaming_floor_id.is_some() {
            self.header_ui.renaming_floor_id = None;
            return Task::none();
        }
        if self.header_ui.custom_grid_editing {
            self.header_ui.custom_grid_editing = false;
            self.header_ui.custom_grid_invalid = false;
            return Task::none();
        }
        if self.register_ui.renaming_id.is_some() {
            self.register_ui.renaming_id = None;
            return Task::none();
        }
        if self.register_ui.creating {
            self.register_ui.creating = false;
            return Task::none();
        }

        if let Screen::Editor(ed) = &mut self.screen {
            // 0. Cancel custom-axis reference wall picking cleanly on Esc.
            if ed.cancel_custom_axis_pick() {
                self.show_toast(Toast::info("Custom axis selection cancelled"));
                return Task::none();
            }
            // 0a. Cancel active Revit-style paste outline preview on Esc.
            if ed.cancel_paste() {
                self.show_toast(Toast::info("Paste cancelled"));
                return Task::none();
            }
            // 0b. Finish N-click detail line right where the user last clicked on Esc!
            if ed.annot_line_draft.is_some() {
                let toast = ed.finish_annot_line();
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                return Task::none();
            }
            // 1. Delete unclosed Free-Draw boundary sketch cleanly on Esc.
            if ed.cancel_free_draw() {
                self.show_toast(Toast::info("Unclosed sketch discarded"));
                return Task::none();
            }
            // 1b. Cancel pending two-click wall glue selection or Revit 3-click Rotate tool on Esc.
            if ed.cancel_rotate_tool() {
                self.show_toast(Toast::info("Rotation cancelled"));
                return Task::none();
            }
            if ed.pending_glue_wall.take().is_some() {
                self.show_toast(Toast::info("Glue selection cancelled"));
                return Task::none();
            }
            // 2. Mid-drag cancel takes priority (restores pre-drag snapshot with zero history pollution).
            if ed.cancel_gesture() {
                self.inspector_ui.sync_from_anchor(ed, &self.settings);
                self.header_ui.save_pill = if ed.revision == self.last_saved_revision {
                    SavePillState::Saved(current_hhmm())
                } else {
                    SavePillState::Saving
                };
                return Task::none();
            }
            // 3. Exit Free-Draw polygon vertex-edit mode cleanly.
            if ed.editing_poly_fp_id.is_some() {
                ed.exit_poly_vertex_edit();
                self.inspector_ui.sync_from_anchor(ed, &self.settings);
                return Task::none();
            }
            // 4. Popovers: Custom picker returns to palette first; palette closes next.
            if self.inspector_ui.custom_picker_open {
                self.inspector_ui.custom_picker_open = false;
                self.inspector_ui.fill_popover_open = true;
                ed.preview_fill_hex = None;
                return Task::none();
            }
            if self.inspector_ui.fill_popover_open
                || self.inspector_ui.color_popover_cat_id.is_some()
                || self.inspector_ui.other_floors_open
                || self.inspector_ui.renaming_cat_id.is_some()
            {
                self.inspector_ui.close_transient_popovers();
                return Task::none();
            }
            // 5. Exit draw/annotation tool back to Select, or clear selection.
            if ed.tool != Tool::Select {
                ed.set_tool(Tool::Select);
                self.inspector_ui.sync_from_anchor(ed, &self.settings);
                return Task::none();
            }
            if !ed.selection.is_empty() || !ed.selected_annotations.is_empty() {
                ed.clear_selection();
                self.inspector_ui.sync_from_anchor(ed, &self.settings);
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let base: Element<'_, Message> = match &self.screen {
            Screen::Register => view_register(
                &self.projects,
                &self.settings,
                &self.register_ui,
                &self.storage_dir_display,
            ),
            Screen::Editor(ed) => {
                let drafting = canvas(DraftingCanvas {
                    editor: ed,
                    settings: &self.settings,
                    ctrl_held: self.ctrl_held,
                    modal_open: self.help_open || self.export_open || self.export_preview.open,
                })
                .width(Length::Fill)
                .height(Length::Fill);

                let mut canvas_layers: Vec<Element<'_, Message>> = vec![drafting.into()];

                // Empty floor invitation card (only when floor empty, select tool active, and not sketching)
                let floor_empty = ed
                    .active_floor()
                    .is_some_and(|f| f.rooms.is_empty() && f.annotations.is_empty());
                if floor_empty
                    && ed.tool == Tool::Select
                    && !ed.is_dragging()
                    && ed.free_draw_draft.is_none()
                    && ed.annot_line_draft.is_none()
                    && ed.paste_preview.is_none()
                    && ed.rotate_draft.is_none()
                {
                    canvas_layers.push(
                        container(view_empty_floor_card())
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .center_x(Length::Fill)
                            .center_y(Length::Fill)
                            .into(),
                    );
                }

                // Custom-axis wall picker banner takes precedence over normal vertex-edit banner
                if let Some((_, vi)) = &ed.pending_custom_axis_lock {
                    canvas_layers.push(view_custom_axis_banner(*vi));
                } else if ed.editing_poly_fp_id.is_some() {
                    canvas_layers.push(view_poly_edit_banner());
                }

                // Floating on-canvas inline room rename input
                if let Some(ir) = &self.inline_rename {
                    canvas_layers.push(view_inline_canvas_rename(ir.screen_x, ir.screen_y, &ir.buf));
                }

                // Floating on-canvas inline text annotation input
                if let Some(it) = &self.inline_annot_text {
                    canvas_layers.push(view_inline_annot_text(
                        it.screen_x,
                        it.screen_y,
                        &it.content,
                    ));
                }

                // Right-click vertex / edge context menu (Free-Draw vertex edit mode)
                if let Some(menu) = &self.poly_context_menu {
                    canvas_layers.push(view_poly_context_menu(
                        menu.screen_x,
                        menu.screen_y,
                        &menu.action,
                    ));
                }

                let canvas_area = stack(canvas_layers)
                    .width(Length::Fill)
                    .height(Length::Fill);

                let workspace_row = row![
                    view_tool_rail(ed.tool),
                    container(space::vertical())
                        .width(Length::Fixed(1.0))
                        .height(Length::Fill)
                        .style(theme::hairline_divider),
                    canvas_area,
                    container(space::vertical())
                        .width(Length::Fixed(1.0))
                        .height(Length::Fill)
                        .style(theme::hairline_divider),
                    view_inspector(ed, &self.settings, &self.inspector_ui),
                ]
                .width(Length::Fill)
                .height(Length::Fill);

                column![
                    view_header(ed, &self.settings, &self.header_ui),
                    container(space::horizontal())
                        .height(Length::Fixed(1.0))
                        .width(Length::Fill)
                        .style(theme::hairline_divider),
                    workspace_row,
                    container(space::horizontal())
                        .height(Length::Fixed(1.0))
                        .width(Length::Fill)
                        .style(theme::hairline_divider),
                    view_status_bar(ed, &self.settings, &self.header_ui, self.snap_menu_open),
                ]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
            }
        };

        let mut layers = vec![base];
        if self.snap_menu_open && matches!(self.screen, Screen::Editor(_)) {
            layers.push(view_snap_menu_dropup(&self.settings));
        }
        if let Some((toast, _)) = &self.toast {
            layers.push(view_toast(toast));
        }
        if self.help_open {
            layers.push(view_help_modal());
        }
        if self.export_open
            && let Screen::Editor(ed) = &self.screen
        {
            layers.push(view_export_modal(
                ed,
                &self.settings,
                &self.export_opts,
                &self.export_ui,
                self.export_busy,
            ));
        }
        if self.export_preview.open
            && let Screen::Editor(ed) = &self.screen
        {
            layers.push(view_export_preview_modal(
                ed,
                &self.settings,
                &self.export_opts,
                &self.export_preview,
                self.export_busy,
            ));
        }

        stack(layers).width(Length::Fill).height(Length::Fill).into()
    }
}

fn format_scale_input(denom: f64) -> String {
    if (denom - denom.round()).abs() < 1e-4 {
        format!("{}", denom.round() as u64)
    } else {
        let s = format!("{denom:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn sanitize_filename(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "plan".into()
    } else {
        trimmed.to_string()
    }
}

fn upsert_project(list: &mut Vec<Project>, proj: Project) {
    if let Some(slot) = list.iter_mut().find(|p| p.id == proj.id) {
        *slot = proj;
    } else {
        list.push(proj);
    }
    list.sort_by_key(|p| std::cmp::Reverse(p.updated_at_ms));
}

fn current_hhmm() -> String {
    let secs = architect_core::model::now_ms() / 1000;
    let mins_total = (secs / 60) % (24 * 60);
    let hh = mins_total / 60;
    let mm = mins_total % 60;
    format!("{hh:02}:{mm:02} UTC")
}
