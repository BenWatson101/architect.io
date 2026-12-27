//! Architect.io — Standalone Native Rust Floor-Plan Editor (Iced 0.14).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod canvas_view;
mod chrome_views;
mod color_picker;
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
    export_separate_files_to_dir, export_to_file, ExportOptions, ExportScope,
};
use architect_core::model::{AppSettings, PresenceRole, Project};
use architect_core::storage::LocalStore;
use architect_core::units::{format_length_input, parse_area, parse_length};
use canvas_view::DraftingCanvas;
use chrome_views::{
    view_empty_floor_card, view_export_modal, view_header, view_help_modal,
    view_inline_canvas_rename, view_status_bar, view_toast, view_tool_rail, HeaderUiState,
    SavePillState,
};
use iced::keyboard::{self, key::Named, Key};
use iced::widget::{canvas, column, container, operation, row, space, stack, Id};
use iced::{event, time, window, Element, Length, Size, Subscription, Task, Theme};
use inspector_view::{view_inspector, InspectorUiState};
use messages::{GeomFieldKey, GridChoice, Message};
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
    help_open: bool,
    export_open: bool,
    export_busy: bool,
    export_opts: ExportOptions,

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
                help_open: false,
                export_open: false,
                export_busy: false,
                export_opts: ExportOptions::default(),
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
                self.flush_active_project_save();
                self.inline_rename = None;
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
                self.inline_rename = None;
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
                        if ed.project.floors.len() <= 1 {
                            self.export_opts.scope = ExportScope::CurrentFloor;
                        }
                    }
                    self.help_open = false;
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
                self.inline_rename = None;
                self.inspector_ui.close_transient_popovers();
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
                self.canvas_size = (f64::from(canvas_w), f64::from(canvas_h));
                self.inline_rename = None;
                self.inspector_ui.close_transient_popovers();
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.pointer_down(
                        f64::from(x),
                        f64::from(y),
                        ctrl || self.ctrl_held,
                        middle,
                        &self.settings,
                    )
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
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
                if let Screen::Editor(ed) = &mut self.screen {
                    let world = ed.viewport().s2w(f64::from(x), f64::from(y));
                    if let Some(pr_id) = ed.hit_test_presence(world) {
                        ed.select_presence(&pr_id, false);
                        if let Some(fp) = ed.anchor_footprint() {
                            let (cx, cy) = ed.viewport().w2s(fp.geometry.center());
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
            Message::CanvasScroll {
                x,
                y,
                delta_y,
                canvas_w,
                canvas_h,
            } => {
                self.canvas_size = (f64::from(canvas_w), f64::from(canvas_h));
                if let Screen::Editor(ed) = &mut self.screen {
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
            // INSPECTOR: SELECTED ROOM
            // =================================================================
            Message::RoomLabelChanged(s) => {
                self.inspector_ui.label_buf = s;
                Task::none()
            }
            Message::CommitRoomLabel => {
                let label = self.inspector_ui.label_buf.clone();
                if let Screen::Editor(ed) = &mut self.screen
                    && let Some(fp_id) = ed.anchor_footprint().map(|f| f.id.clone()) {
                        ed.rename_footprint(&fp_id, &label);
                    }
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::AssignCategory(choice) => {
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.apply_category_to_selection(choice.id.as_deref())
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::GeomFieldChanged(key, val) => {
                self.inspector_ui.geom_bufs.insert(key, val);
                self.inspector_ui.geom_invalid.insert(key, false);
                Task::none()
            }
            Message::CommitGeomField(key) => {
                let raw = self
                    .inspector_ui
                    .geom_bufs
                    .get(&key)
                    .cloned()
                    .unwrap_or_default();
                let Some(meters) = parse_length(&raw, self.settings.unit) else {
                    self.inspector_ui.geom_invalid.insert(key, true);
                    self.show_toast(Toast::error("Enter a valid dimension"));
                    return Task::none();
                };
                let edit = match key {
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
                };
                let res = if let Screen::Editor(ed) = &mut self.screen {
                    ed.anchor_footprint()
                        .map(|f| f.id.clone())
                        .map(|id| ed.apply_geometry_numeric(&id, edit))
                } else {
                    None
                };
                if let Some(r) = res {
                    match r {
                        Ok(opt_toast) => {
                            self.maybe_toast(opt_toast);
                            self.sync_editor_after_mutation(true);
                        }
                        Err(e) => {
                            self.inspector_ui.geom_invalid.insert(key, true);
                            self.show_toast(Toast::error(e));
                        }
                    }
                }
                Task::none()
            }
            Message::ToggleAreaLock(lock) => {
                let toast = if let Screen::Editor(ed) = &mut self.screen {
                    ed.anchor_footprint()
                        .map(|f| f.id.clone())
                        .and_then(|id| ed.toggle_area_lock(&id, lock))
                } else {
                    None
                };
                self.maybe_toast(toast);
                self.sync_editor_after_mutation(true);
                Task::none()
            }
            Message::AreaTargetChanged(s) => {
                self.inspector_ui.area_target_buf = s;
                self.inspector_ui.area_target_invalid = false;
                Task::none()
            }
            Message::CommitAreaTarget => {
                let Some(sqm) = parse_area(&self.inspector_ui.area_target_buf, self.settings.unit)
                else {
                    self.inspector_ui.area_target_invalid = true;
                    self.show_toast(Toast::error("Enter a positive area"));
                    return Task::none();
                };
                let res = if let Screen::Editor(ed) = &mut self.screen {
                    ed.anchor_footprint()
                        .map(|f| f.id.clone())
                        .map(|id| ed.set_area_target(&id, sqm))
                } else {
                    None
                };
                if let Some(r) = res {
                    match r {
                        Ok(opt_t) => {
                            self.maybe_toast(opt_t);
                            self.sync_editor_after_mutation(true);
                        }
                        Err(e) => {
                            self.inspector_ui.area_target_invalid = true;
                            self.show_toast(Toast::error(e));
                        }
                    }
                }
                Task::none()
            }
            Message::ToggleRoomShowLabel(v) => {
                if let Screen::Editor(ed) = &mut self.screen
                    && let Some(id) = ed.anchor_footprint().map(|f| f.id.clone()) {
                        ed.set_footprint_annotations(&id, Some(v), None);
                    }
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::ToggleRoomShowDims(v) => {
                if let Screen::Editor(ed) = &mut self.screen
                    && let Some(id) = ed.anchor_footprint().map(|f| f.id.clone()) {
                        ed.set_footprint_annotations(&id, None, Some(v));
                    }
                self.sync_editor_after_mutation(false);
                Task::none()
            }
            Message::DuplicateRoom => {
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
                self.flush_active_project_save();
                window::close(id)
            }
        }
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
                    ed.alt_held = mods.alt();
                }
                return Task::none();
            }
            keyboard::Event::KeyReleased { key, .. } => {
                if matches!(key, Key::Named(Named::Space))
                    && let Screen::Editor(ed) = &mut self.screen {
                        ed.space_held = false;
                    }
                return Task::none();
            }
            keyboard::Event::KeyPressed {
                key, modifiers, ..
            } => {
                let ctrl = modifiers.control() || modifiers.logo();
                self.ctrl_held = ctrl;
                self.shift_held = modifiers.shift();

                // Escape ALWAYS cancels the innermost active interaction cleanly.
                if matches!(key, Key::Named(Named::Escape)) {
                    return self.handle_escape();
                }

                // If a text input captured this key, do NOT run single-key canvas shortcuts.
                if captured {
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
                            "d" => return self.update(Message::DuplicateRoom),
                            "e" => return self.update(Message::ToggleExportModal(true)),
                            "s" => {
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
        if self.export_open {
            self.export_open = false;
            return Task::none();
        }
        if self.inline_rename.is_some() {
            self.inline_rename = None;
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
            // 1. Mid-drag cancel takes top priority (restores pre-drag snapshot with zero history pollution).
            if ed.cancel_gesture() {
                self.inspector_ui.sync_from_anchor(ed, &self.settings);
                self.header_ui.save_pill = if ed.revision == self.last_saved_revision {
                    SavePillState::Saved(current_hhmm())
                } else {
                    SavePillState::Saving
                };
                return Task::none();
            }
            // 2. Popovers: Custom picker returns to palette first; palette closes next.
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
            // 3. Exit draw tool back to Select, or clear selection.
            if ed.tool != Tool::Select {
                ed.set_tool(Tool::Select);
                return Task::none();
            }
            if !ed.selection.is_empty() {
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
                    modal_open: self.help_open || self.export_open,
                })
                .width(Length::Fill)
                .height(Length::Fill);

                let mut canvas_layers: Vec<Element<'_, Message>> = vec![drafting.into()];

                // Empty floor invitation card (only when floor empty and select tool active)
                let floor_empty = ed.active_floor().is_some_and(|f| f.rooms.is_empty());
                if floor_empty && ed.tool == Tool::Select && !ed.is_dragging() {
                    canvas_layers.push(
                        container(view_empty_floor_card())
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .center_x(Length::Fill)
                            .center_y(Length::Fill)
                            .into(),
                    );
                }

                // Floating on-canvas inline room rename input
                if let Some(ir) = &self.inline_rename {
                    canvas_layers.push(view_inline_canvas_rename(ir.screen_x, ir.screen_y, &ir.buf));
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
                    view_status_bar(ed, &self.settings, &self.header_ui),
                ]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
            }
        };

        let mut layers = vec![base];
        if let Some((toast, _)) = &self.toast {
            layers.push(view_toast(toast));
        }
        if self.help_open {
            layers.push(view_help_modal());
        }
        if self.export_open
            && let Screen::Editor(ed) = &self.screen
        {
            layers.push(view_export_modal(ed, &self.export_opts, self.export_busy));
        }

        stack(layers).width(Length::Fill).height(Length::Fill).into()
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
