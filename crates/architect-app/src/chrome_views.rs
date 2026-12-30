//! Editor chrome components: Header Bar, Left Tool Rail, Bottom Status Bar,
//! Empty-Floor Invitation Card, On-Canvas Inline Rename, Help Modal, and Toast Overlay.

use crate::icons;
use crate::media_import::{ImportSourceKind, MediaImportModalState};
use crate::messages::{ExportScaleChoice, GridChoice, Message};
use crate::theme;
use architect_core::editor::{EditorState, FreeDrawSnapOverride, Toast, Tool};
use architect_core::export::{
    analyze_export_layout, format_scale_ratio, ExportFormat, ExportOptions, ExportScale,
    ExportScope, PageOrientation, PageSizePreset, PaperUnit, PngScale, STANDARD_EXPORT_SCALES,
};
use architect_core::model::{
    AppSettings, ShortcutAction, SnapOptionKind, Vec2, VertexLock, TEXT_SIZE_STEPS,
};
use architect_core::units::{format_area, format_length, UnitSystem, GRID_PRESETS_METERS};
use iced::alignment;
use iced::widget::{
    button, checkbox, column, container, image, mouse_area, pick_list, row, scrollable, space,
    text, text_editor, text_input, tooltip,
};
use iced::{Color, ContentFit, Element, Font, Length, Padding};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavePillState {
    Editing,
    Unsaved,
    Saving,
    Saved(String),
    Error(String),
}

pub struct HeaderUiState {
    pub renaming_project: bool,
    pub project_name_buf: String,
    pub renaming_floor_id: Option<String>,
    pub floor_name_buf: String,
    pub save_pill: SavePillState,
    pub custom_grid_editing: bool,
    pub custom_grid_buf: String,
    pub custom_grid_invalid: bool,
}

impl Default for HeaderUiState {
    fn default() -> Self {
        Self {
            renaming_project: false,
            project_name_buf: String::new(),
            renaming_floor_id: None,
            floor_name_buf: String::new(),
            save_pill: SavePillState::Saved("ready".into()),
            custom_grid_editing: false,
            custom_grid_buf: String::new(),
            custom_grid_invalid: false,
        }
    }
}

pub fn view_header<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    ui: &'a HeaderUiState,
) -> Element<'a, Message> {
    let back_btn = button(
        row![
            icons::chevron_left(13.0, theme::text_secondary()),
            text("Projects").size(12).color(theme::text_primary()),
        ]
        .spacing(4)
        .align_y(alignment::Vertical::Center),
    )
    .padding([6, 10])
    .style(theme::btn_secondary)
    .on_press(Message::BackToRegister);

    let project_title: Element<'a, Message> = if ui.renaming_project {
        row![
            text_input("Project name", &ui.project_name_buf)
                .id("editor-project-name")
                .on_input(Message::ActiveProjectNameChanged)
                .on_submit(Message::CommitRenameActiveProject)
                .padding([4, 8])
                .size(13)
                .width(Length::Fixed(180.0))
                .style(theme::input_style(ui.project_name_buf.trim().is_empty())),
            button(text("OK").size(11))
                .padding([4, 8])
                .style(theme::btn_primary)
                .on_press(Message::CommitRenameActiveProject),
            button(text("×").size(11))
                .padding([4, 7])
                .style(theme::btn_ghost)
                .on_press(Message::CancelRenameActiveProject),
        ]
        .spacing(4)
        .align_y(alignment::Vertical::Center)
        .into()
    } else {
        tooltip(
            button(text(&editor.project.name).size(14).color(theme::text_primary()))
                .padding([5, 8])
                .style(theme::btn_ghost)
                .on_press(Message::StartRenameActiveProject),
            container(text("Click to rename project").size(11))
                .padding([4, 8])
                .style(theme::tooltip_box),
            tooltip::Position::Bottom,
        )
        .into()
    };

    // Save status pill
    let save_pill: Element<'a, Message> = match &ui.save_pill {
        SavePillState::Editing => container(
            row![
                dot(theme::text_muted()),
                text("Editing").size(11).color(theme::text_secondary()),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(|_| theme::pill_badge(theme::bg_surface(), theme::border_hairline(), theme::text_secondary()))
        .into(),
        SavePillState::Unsaved => button(
            row![
                dot(theme::drift_amber_text()),
                text("Unsaved").size(11).color(theme::drift_amber_text()),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(|_th, status| {
            let p = theme::palette();
            iced::widget::button::Style {
                background: Some(iced::Background::Color(if matches!(
                    status,
                    iced::widget::button::Status::Hovered
                ) {
                    p.bg_surface_hover
                } else {
                    p.drift_amber_bg
                })),
                text_color: p.drift_amber_text,
                border: iced::Border {
                    color: p.drift_amber,
                    width: 1.0,
                    radius: 999.0.into(),
                },
                ..Default::default()
            }
        })
        .on_press(Message::ManualSave)
        .into(),
        SavePillState::Saving => container(
            row![
                dot(theme::drift_amber_text()),
                text("Saving…").size(11).color(theme::drift_amber_text()),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(|_| {
            theme::pill_badge(
                theme::drift_amber_bg(),
                theme::DRIFT_AMBER,
                theme::drift_amber_text(),
            )
        })
        .into(),
        SavePillState::Saved(ts) => container(
            row![
                dot(theme::lock_green_text()),
                text(format!("Saved {ts}"))
                    .size(11)
                    .font(Font::MONOSPACE)
                    .color(theme::lock_green_text()),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(|_| {
            theme::pill_badge(
                theme::lock_green_bg(),
                theme::LOCK_GREEN,
                theme::lock_green_text(),
            )
        })
        .into(),
        SavePillState::Error(_) => button(
            row![
                dot(theme::danger_text()),
                text("Save error · Retry")
                    .size(11)
                    .color(theme::danger_text()),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(theme::btn_danger)
        .on_press(Message::RetrySave)
        .into(),
    };

    // Floor tabs strip
    let mut tabs = row![].spacing(4).align_y(alignment::Vertical::Center);
    for floor in &editor.project.floors {
        let active = floor.id == editor.active_floor_id;
        let is_renaming = ui.renaming_floor_id.as_deref() == Some(floor.id.as_str());
        if is_renaming {
            tabs = tabs.push(
                row![
                    text_input("Floor name", &ui.floor_name_buf)
                        .id("editor-floor-rename")
                        .on_input(Message::RenameFloorChanged)
                        .on_submit(Message::CommitRenameFloor)
                        .padding([4, 7])
                        .size(12)
                        .width(Length::Fixed(108.0))
                        .style(theme::input_style(ui.floor_name_buf.trim().is_empty())),
                    button(text("×").size(11))
                        .padding([4, 6])
                        .style(theme::btn_ghost)
                        .on_press(Message::CancelRenameFloor),
                ]
                .spacing(2)
                .align_y(alignment::Vertical::Center),
            );
        } else {
            let tab_msg = if active {
                Message::StartRenameFloor(floor.id.clone())
            } else {
                Message::SwitchFloor(floor.id.clone())
            };
            let tip_text = if active {
                "Click active tab to rename floor"
            } else {
                "Switch floor"
            };
            tabs = tabs.push(tooltip(
                button(text(&floor.name).size(12))
                    .padding([5, 10])
                    .style(theme::btn_floor_tab(active))
                    .on_press(tab_msg),
                container(text(tip_text).size(11))
                    .padding([4, 8])
                    .style(theme::tooltip_box),
                tooltip::Position::Bottom,
            ));
        }
    }

    tabs = tabs.push(tooltip(
        button(
            row![
                icons::plus(11.0, theme::text_secondary()),
                text("Floor").size(11),
            ]
            .spacing(4)
            .align_y(alignment::Vertical::Center),
        )
        .padding([5, 9])
        .style(theme::btn_secondary)
        .on_press(Message::AddFloor),
        container(text("Add a new floor").size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    ));

    let unit_picker = pick_list(UnitSystem::ALL, Some(settings.unit), Message::ChangeUnit)
        .text_size(12)
        .padding([5, 8])
        .width(Length::Fixed(132.0))
        .style(theme::pick_list_style)
        .menu_style(theme::pick_list_menu_style);

    let key_tip = |base: &str, action: ShortcutAction| -> String {
        let sc = settings.keybinds.primary_label(action);
        if sc.is_empty() {
            base.to_string()
        } else {
            format!("{base} ({sc})")
        }
    };

    let can_undo = editor.history.can_undo()
        || editor.free_draw_draft.is_some()
        || editor.annot_line_draft.is_some();
    let undo_btn = tooltip(
        button(icons::undo(
            14.0,
            if can_undo {
                theme::text_primary()
            } else {
                theme::text_muted()
            },
        ))
        .padding([6, 8])
        .style(theme::btn_secondary)
        .on_press_maybe(can_undo.then_some(Message::Undo)),
        container(text(key_tip("Undo", ShortcutAction::Undo)).size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let redo_btn = tooltip(
        button(icons::redo(
            14.0,
            if editor.history.can_redo() {
                theme::text_primary()
            } else {
                theme::text_muted()
            },
        ))
        .padding([6, 8])
        .style(theme::btn_secondary)
        .on_press_maybe(editor.history.can_redo().then_some(Message::Redo)),
        container(text(key_tip("Redo", ShortcutAction::Redo)).size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let import_btn = tooltip(
        button(
            row![
                icons::import_media(13.0, theme::text_primary()),
                text("Import").size(11),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
        )
        .padding([6, 9])
        .style(theme::btn_secondary)
        .on_press(Message::OpenImportMedia),
        container(
            text(key_tip(
                "Import PDF, PNG, or JPG as a per-floor annotation",
                ShortcutAction::ImportMedia,
            ))
            .size(11),
        )
        .padding([4, 8])
        .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let export_btn = tooltip(
        button(
            row![
                icons::export(13.0, theme::text_primary()),
                text("Export").size(11),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
        )
        .padding([6, 9])
        .style(theme::btn_secondary)
        .on_press(Message::ToggleExportModal(true)),
        container(text(key_tip("Export as PDF, PNG, or SVG", ShortcutAction::Export)).size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let has_unsaved = matches!(ui.save_pill, SavePillState::Unsaved | SavePillState::Error(_));
    let save_btn = tooltip(
        button(
            row![
                icons::save(
                    13.0,
                    if has_unsaved {
                        Color::WHITE
                    } else {
                        theme::text_primary()
                    },
                ),
                text("Save").size(11).color(if has_unsaved {
                    Color::WHITE
                } else {
                    theme::text_primary()
                }),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
        )
        .padding([6, 9])
        .style(if has_unsaved {
            theme::btn_primary
        } else {
            theme::btn_secondary
        })
        .on_press(Message::ManualSave),
        container(text(key_tip("Save project now", ShortcutAction::Save)).size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let save_copy_btn = tooltip(
        button(text("Save copy").size(11))
            .padding([6, 8])
            .style(theme::btn_secondary)
            .on_press(Message::SaveCopyDialog),
        container(text("Save portable .arch.json project file").size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let help_btn = tooltip(
        button(icons::help(15.0, theme::text_primary()))
            .padding([6, 8])
            .style(theme::btn_secondary)
            .on_press(Message::ToggleHelp(true)),
        container(text(key_tip("Help & shortcuts", ShortcutAction::ToggleHelp)).size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let settings_btn = tooltip(
        button(icons::settings(15.0, theme::text_primary()))
            .padding([6, 8])
            .style(theme::btn_secondary)
            .on_press(Message::ToggleSettingsModal(true)),
        container(text(key_tip("Settings", ShortcutAction::OpenSettings)).size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    container(
        row![
            back_btn,
            project_title,
            save_pill,
            container(space::vertical())
                .width(Length::Fixed(1.0))
                .height(Length::Fixed(20.0))
                .style(theme::hairline_divider),
            scrollable(tabs).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(2).scroller_width(2),
            )),
            space::horizontal(),
            unit_picker,
            undo_btn,
            redo_btn,
            import_btn,
            export_btn,
            save_btn,
            save_copy_btn,
            help_btn,
            settings_btn,
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center),
    )
    .padding(Padding::from([7, 12]))
    .width(Length::Fill)
    .height(Length::Fixed(46.0))
    .style(theme::header_bar)
    .into()
}

pub fn view_tool_rail<'a>(active_tool: Tool, settings: &'a AppSettings) -> Element<'a, Message> {
    let tool_btn = |tool: Tool, action: ShortcutAction, base_tip: &'static str| -> Element<'a, Message> {
        let active = active_tool == tool;
        let col = if active { Color::WHITE } else { theme::text_secondary() };
        let icon = match tool {
            Tool::Select => icons::select(16.0, col),
            Tool::Rect => icons::rect(16.0, col),
            Tool::Circle => icons::circle(16.0, col),
            Tool::Tri => icons::triangle(16.0, col),
            Tool::L => icons::l_shape(16.0, col),
            Tool::FreeDraw => icons::free_draw(16.0, col),
            Tool::Glue => icons::glue(16.0, col),
            Tool::Rotate => icons::rotate_tool(16.0, col),
            Tool::AnnotLine => icons::annot_line(16.0, col),
            Tool::AnnotText => icons::annot_text(16.0, col),
            Tool::AnnotScribble => icons::annot_scribble(16.0, col),
            Tool::AnnotHighlighter => icons::annot_highlighter(16.0, col),
            Tool::AnnotSymbol => icons::annot_symbol(16.0, col),
        };
        let sc = settings.keybinds.primary_label(action);
        let badge_txt = if sc.is_empty() {
            " ".to_string()
        } else if sc.len() > 4 {
            sc.chars().take(4).collect()
        } else {
            sc.clone()
        };
        let tip_full = if sc.is_empty() {
            base_tip.to_string()
        } else {
            format!("{base_tip} ({sc})")
        };
        let btn = button(
            column![
                icon,
                text(badge_txt)
                    .size(8.5)
                    .font(Font::MONOSPACE)
                    .color(if active { Color::WHITE } else { theme::text_muted() }),
            ]
            .spacing(1)
            .align_x(alignment::Horizontal::Center),
        )
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(37.0))
        .padding([4, 4])
        .style(theme::btn_tool(active))
        .on_press(Message::SelectTool(tool));

        tooltip(
            btn,
            container(text(tip_full).size(11))
                .padding([5, 9])
                .style(theme::tooltip_box),
            tooltip::Position::Right,
        )
        .into()
    };

    let rail_col = column![
        tool_btn(Tool::Select, ShortcutAction::ToolSelect, "Select, move, resize & rotate"),
        container(space::horizontal())
            .width(Length::Fixed(28.0))
            .height(Length::Fixed(1.0))
            .style(theme::hairline_divider),
        tool_btn(Tool::Rect, ShortcutAction::ToolRect, "Draw rectangle — click two opposite corners"),
        tool_btn(Tool::Circle, ShortcutAction::ToolCircle, "Draw circle — click centre, then click radius"),
        tool_btn(Tool::Tri, ShortcutAction::ToolTri, "Draw right triangle — click two opposite corners"),
        tool_btn(Tool::L, ShortcutAction::ToolL, "Draw L-shaped room — click two opposite corners"),
        tool_btn(
            Tool::FreeDraw,
            ShortcutAction::ToolFreeDraw,
            "Free-draw room — click corners, close on start point"
        ),
        tool_btn(
            Tool::Glue,
            ShortcutAction::ToolGlue,
            "Glue / unglue walls — click shared seam or two parallel walls"
        ),
        tool_btn(
            Tool::Rotate,
            ShortcutAction::ToolRotate,
            "Rotate room (3-click) — pick pivot, ref ray, then angle"
        ),
        container(space::horizontal())
            .width(Length::Fixed(28.0))
            .height(Length::Fixed(1.0))
            .style(theme::hairline_divider),
        text("MARK")
            .size(8)
            .font(Font::MONOSPACE)
            .color(theme::text_muted()),
        tool_btn(Tool::AnnotLine, ShortcutAction::ToolAnnotLine, "Annotate: Line / Arrow"),
        tool_btn(Tool::AnnotText, ShortcutAction::ToolAnnotText, "Annotate: Text note"),
        tool_btn(Tool::AnnotScribble, ShortcutAction::ToolAnnotScribble, "Annotate: Freehand scribble"),
        tool_btn(Tool::AnnotHighlighter, ShortcutAction::ToolAnnotHighlighter, "Annotate: Highlighter marker"),
        tool_btn(Tool::AnnotSymbol, ShortcutAction::ToolAnnotSymbol, "Annotate: Architectural symbols"),
    ]
    .spacing(5)
    .align_x(alignment::Horizontal::Center);

    container(
        scrollable(container(rail_col).padding(Padding::from([10, 6])))
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new().width(2).scroller_width(2),
            ))
            .height(Length::Fill),
    )
    .width(Length::Fixed(54.0))
    .height(Length::Fill)
    .style(theme::tool_rail)
    .into()
}

pub fn view_status_bar<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    ui: &'a HeaderUiState,
    snap_menu_open: bool,
) -> Element<'a, Message> {
    let coord_str = match editor.cursor_world {
        Some(w) => format!(
            "X {:>8}  Y {:>8}",
            format_length(w.x, settings.unit),
            format_length(w.y, settings.unit)
        ),
        None => "X        —  Y        —".into(),
    };

    let has_floor_below = editor
        .project
        .floor_below(&editor.active_floor_id)
        .is_some();

    // Grid spacing control: presets in current display unit + Custom… inline input.
    let grid_control: Element<'a, Message> = if ui.custom_grid_editing {
        row![
            text_input("e.g. 0.75", &ui.custom_grid_buf)
                .id("status-custom-grid")
                .on_input(Message::CustomGridChanged)
                .on_submit(Message::CommitCustomGrid)
                .padding([3, 6])
                .size(11)
                .font(Font::MONOSPACE)
                .width(Length::Fixed(86.0))
                .style(theme::input_style(ui.custom_grid_invalid)),
            button(text("Set").size(11))
                .padding([3, 7])
                .style(theme::btn_primary)
                .on_press(Message::CommitCustomGrid),
            button(text("×").size(11))
                .padding([3, 6])
                .style(theme::btn_ghost)
                .on_press(Message::CancelCustomGrid),
        ]
        .spacing(3)
        .align_y(alignment::Vertical::Center)
        .into()
    } else if !settings.grid {
        tooltip(
            container(
                text(architect_core::units::format_grid_step(
                    settings.grid_step_m,
                    settings.unit,
                ))
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::text_muted()),
            )
            .padding([3, 8])
            .style(theme::sub_surface),
            container(text("Turn Grid on to change grid spacing").size(11))
                .padding([4, 8])
                .style(theme::tooltip_box),
            tooltip::Position::Top,
        )
        .into()
    } else {
        let mut options: Vec<GridChoice> = GRID_PRESETS_METERS
            .iter()
            .map(|&m| GridChoice::Preset(m, settings.unit))
            .collect();
        let is_preset = GRID_PRESETS_METERS
            .iter()
            .any(|&m| (m - settings.grid_step_m).abs() < 1e-6);
        let selected = if is_preset {
            let m = GRID_PRESETS_METERS
                .iter()
                .copied()
                .find(|&m| (m - settings.grid_step_m).abs() < 1e-6)
                .unwrap_or(0.5);
            GridChoice::Preset(m, settings.unit)
        } else {
            let custom = GridChoice::CurrentCustom(settings.grid_step_m, settings.unit);
            options.push(custom.clone());
            custom
        };
        options.push(GridChoice::CustomOption);

        pick_list(options, Some(selected), Message::SelectGridChoice)
            .text_size(11)
            .padding([3, 8])
            .width(Length::Fixed(102.0))
            .style(theme::pick_list_style)
            .menu_style(theme::pick_list_menu_style)
            .into()
    };

    let zoom_pct = editor.viewport().zoom_pct().round() as i32;
    let stats = editor.project.floor_stats(&editor.active_floor_id);
    let room_word = if stats.occupied_count == 1 { "room" } else { "rooms" };
    let open_str = if stats.opening_count > 0 {
        format!(
            " · {} {}",
            stats.opening_count,
            if stats.opening_count == 1 { "opening" } else { "openings" }
        )
    } else {
        String::new()
    };
    let stats_text = format!(
        "{} {room_word} · {}{open_str}",
        stats.occupied_count,
        format_area(stats.occupied_area, settings.unit)
    );

    let below_toggle: Element<'a, Message> = if has_floor_below {
        checkbox(editor.trace_below)
            .label("Below")
            .size(13)
            .text_size(11)
            .spacing(5)
            .style(theme::checkbox_style)
            .on_toggle(Message::ToggleTraceBelow)
            .into()
    } else {
        tooltip(
            checkbox(false)
                .label("Below")
                .size(13)
                .text_size(11)
                .spacing(5)
                .style(theme::checkbox_style),
            container(text("No floor below this one to trace").size(11))
                .padding([4, 8])
                .style(theme::tooltip_box),
            tooltip::Position::Top,
        )
        .into()
    };

    container(
        row![
            text(coord_str)
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::text_secondary())
                .width(Length::Fixed(185.0)),
            container(space::vertical())
                .width(Length::Fixed(1.0))
                .height(Length::Fixed(16.0))
                .style(theme::hairline_divider),
            row![
                tooltip(
                    button(
                        row![
                            icons::snap_toggle(
                                12.5,
                                if settings.snap {
                                    Color::WHITE
                                } else {
                                    theme::text_muted()
                                }
                            ),
                            text("Snap")
                                .size(11)
                                .color(if settings.snap {
                                    Color::WHITE
                                } else {
                                    theme::text_secondary()
                                }),
                        ]
                        .spacing(5)
                        .align_y(alignment::Vertical::Center),
                    )
                    .padding([3, 8])
                    .style(if settings.snap {
                        theme::btn_primary
                    } else {
                        theme::btn_secondary
                    })
                    .on_press(Message::ToggleSnap(!settings.snap)),
                    container(text("Toggle object snapping (hold Alt during drag to bypass)").size(11))
                        .padding([4, 8])
                        .style(theme::tooltip_box),
                    tooltip::Position::Top,
                ),
                tooltip(
                    button(if snap_menu_open {
                        icons::chevron_down(11.0, Color::WHITE)
                    } else {
                        icons::chevron_up(
                            11.0,
                            if settings.snap {
                                theme::text_primary()
                            } else {
                                theme::text_muted()
                            },
                        )
                    })
                    .padding([4, 5])
                    .style(if snap_menu_open {
                        theme::btn_primary
                    } else {
                        theme::btn_secondary
                    })
                    .on_press(Message::ToggleSnapMenu),
                    container(text("Object snap options").size(11))
                        .padding([4, 8])
                        .style(theme::tooltip_box),
                    tooltip::Position::Top,
                ),
            ]
            .spacing(2)
            .align_y(alignment::Vertical::Center),
            checkbox(settings.grid)
                .label("Grid")
                .size(13)
                .text_size(11)
                .spacing(5)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleGrid),
            grid_control,
            checkbox(settings.show_labels)
                .label("Labels")
                .size(13)
                .text_size(11)
                .spacing(5)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleLabels),
            checkbox(settings.show_dims)
                .label("Dims")
                .size(13)
                .text_size(11)
                .spacing(5)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleDims),
            checkbox(settings.show_area)
                .label("Area")
                .size(13)
                .text_size(11)
                .spacing(5)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleArea),
            checkbox(settings.show_annotations)
                .label("Annotations")
                .size(13)
                .text_size(11)
                .spacing(5)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleAnnotations),
            below_toggle,
            space::horizontal(),
            tooltip(
                row![
                    text("Aa").size(11).color(theme::text_muted()),
                    button(text("−").size(12))
                        .padding([2, 6])
                        .style(theme::btn_secondary)
                        .on_press_maybe(
                            (settings.text_size_step > 1).then_some(Message::DecreaseTextSize)
                        ),
                    text(format!("{}/{}", settings.text_size_step, TEXT_SIZE_STEPS))
                        .size(10.5)
                        .font(Font::MONOSPACE)
                        .color(theme::text_primary()),
                    button(text("+").size(12))
                        .padding([2, 6])
                        .style(theme::btn_secondary)
                        .on_press_maybe(
                            ((settings.text_size_step as usize) < TEXT_SIZE_STEPS)
                                .then_some(Message::IncreaseTextSize)
                        ),
                ]
                .spacing(4)
                .align_y(alignment::Vertical::Center),
                container(
                    text("Annotative text size (20 steps · constant regardless of zoom · inherited on export)")
                        .size(11),
                )
                .padding([4, 8])
                .style(theme::tooltip_box),
                tooltip::Position::Top,
            ),
            container(space::vertical())
                .width(Length::Fixed(1.0))
                .height(Length::Fixed(16.0))
                .style(theme::hairline_divider),
            button(text("−").size(12))
                .padding([2, 7])
                .style(theme::btn_secondary)
                .on_press(Message::ZoomOut),
            button(text(format!("{zoom_pct}%")).size(11).font(Font::MONOSPACE))
                .padding([2, 8])
                .style(theme::btn_ghost)
                .on_press(Message::ZoomFit),
            button(text("+").size(12))
                .padding([2, 7])
                .style(theme::btn_secondary)
                .on_press(Message::ZoomIn),
            tooltip(
                button(icons::fit(12.0, theme::text_primary()))
                    .padding([4, 6])
                    .style(theme::btn_secondary)
                    .on_press(Message::ZoomFit),
                container(text("Fit plan to view (F) · capped at 100%").size(11))
                    .padding([4, 8])
                    .style(theme::tooltip_box),
                tooltip::Position::Top,
            ),
            container(space::vertical())
                .width(Length::Fixed(1.0))
                .height(Length::Fixed(16.0))
                .style(theme::hairline_divider),
            text(stats_text)
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::text_primary()),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    )
    .padding(Padding::from([5, 12]))
    .width(Length::Fill)
    .height(Length::Fixed(32.0))
    .style(theme::status_bar)
    .into()
}

/// Object snap drop-up menu anchored directly above the bottom Snap split button.
pub fn view_snap_menu_dropup<'a>(settings: &'a AppSettings) -> Element<'a, Message> {
    let icon_col_on = theme::osnap_amber(); // crisp warm CAD amber-gold
    let icon_col_off = theme::text_muted();

    let mut rows = column![].spacing(1);
    for &kind in SnapOptionKind::ALL {
        let on = settings.snap_options.get(kind);
        let ic_col = if on { icon_col_on } else { icon_col_off };
        let ic = match kind {
            SnapOptionKind::Vertex => icons::osnap_vertex(14.0, ic_col),
            SnapOptionKind::Midpoint => icons::osnap_midpoint(14.0, ic_col),
            SnapOptionKind::Center => icons::osnap_center(14.0, ic_col),
            SnapOptionKind::Intersection => icons::osnap_intersection(14.0, ic_col),
            SnapOptionKind::Edge => icons::osnap_edge(14.0, ic_col),
            SnapOptionKind::Extension => icons::osnap_extension(14.0, ic_col),
            SnapOptionKind::Perpendicular => icons::osnap_perpendicular(14.0, ic_col),
            SnapOptionKind::Parallel => icons::osnap_parallel(14.0, ic_col),
            SnapOptionKind::Grid => icons::osnap_grid(14.0, ic_col),
        };
        let check_slot: Element<'a, Message> = if on {
            container(icons::check(12.0, Color::WHITE))
                .width(Length::Fixed(16.0))
                .center_x(Length::Fixed(16.0))
                .into()
        } else {
            container(space::horizontal())
                .width(Length::Fixed(16.0))
                .into()
        };
        rows = rows.push(
            button(
                row![
                    check_slot,
                    container(ic)
                        .width(Length::Fixed(18.0))
                        .center_x(Length::Fixed(18.0)),
                    text(kind.label())
                        .size(11.5)
                        .color(if on {
                            theme::text_primary()
                        } else {
                            theme::text_secondary()
                        }),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
            )
            .width(Length::Fill)
            .padding([5, 9])
            .style(theme::btn_ghost)
            .on_press(Message::ToggleSnapOption(kind)),
        );
    }

    let menu_card = container(
        column![
            rows,
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            row![
                button(text("All On").size(10.5).color(theme::text_primary()))
                    .padding([3, 8])
                    .style(theme::btn_ghost)
                    .on_press(Message::SetAllSnapOptions(true)),
                space::horizontal(),
                button(text("All Off").size(10.5).color(theme::text_secondary()))
                    .padding([3, 8])
                    .style(theme::btn_ghost)
                    .on_press(Message::SetAllSnapOptions(false)),
            ]
            .padding([2, 4])
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(4),
    )
    .width(Length::Fixed(188.0))
    .padding(Padding::from([5, 4]))
    .style(theme::modal_card);

    // Clicking anywhere outside closes the drop-up menu; clicks on the menu card padding are swallowed.
    mouse_area(
        container(mouse_area(menu_card).on_press(Message::NoOp))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(alignment::Horizontal::Left)
        .align_y(alignment::Vertical::Bottom)
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: 36.0,
            left: 205.0,
        }),
    )
    .on_press(Message::CloseSnapMenu)
    .into()
}

pub fn view_empty_floor_card<'a>() -> Element<'a, Message> {
    let shape_btn = |tool: Tool, label: &'static str| {
        let ic = match tool {
            Tool::Rect => icons::rect(15.0, theme::INK),
            Tool::Circle => icons::circle(15.0, theme::INK),
            Tool::Tri => icons::triangle(15.0, theme::INK),
            Tool::L => icons::l_shape(15.0, theme::INK),
            Tool::FreeDraw => icons::free_draw(15.0, theme::INK),
            _ => icons::select(15.0, theme::INK),
        };
        button(
            row![ic, text(label).size(12).color(theme::INK)]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
        )
        .padding([8, 12])
        .style(theme::btn_paper_action)
        .on_press(Message::SelectTool(tool))
    };

    container(
        column![
            text("This floor is empty").size(16).color(theme::INK),
            text("Pick a room shape and draw directly on the drafting paper to start.")
                .size(12)
                .color(theme::INK_MUTED),
            row![
                shape_btn(Tool::Rect, "Rectangle"),
                shape_btn(Tool::Circle, "Circle"),
                shape_btn(Tool::Tri, "Triangle"),
                shape_btn(Tool::L, "L-Room"),
                shape_btn(Tool::FreeDraw, "Free-Draw"),
            ]
            .spacing(8),
        ]
        .spacing(12)
        .align_x(alignment::Horizontal::Center),
    )
    .padding(24)
    .style(theme::empty_floor_card)
    .into()
}

pub fn view_poly_edit_banner<'a>() -> Element<'a, Message> {
    container(
        container(
            row![
                text("Vertex & Lock Edit Mode · Drag or click-move vertices · Left-click lock icons to constrain/remove · Right-click edge to add · Ctrl+Z undo")
                    .size(11)
                    .color(theme::text_primary()),
                button(text("Done (Esc)").size(11))
                    .padding([4, 10])
                    .style(theme::btn_primary)
                    .on_press(Message::ExitPolyVertexEdit),
            ]
            .spacing(12)
            .align_y(alignment::Vertical::Center),
        )
        .padding([7, 14])
        .style(theme::modal_card),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(alignment::Horizontal::Center)
    .align_y(alignment::Vertical::Top)
    .padding(Padding {
        top: 12.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })
    .into()
}

pub fn view_custom_axis_banner<'a>(vertex_idx: usize) -> Element<'a, Message> {
    container(
        container(
            row![
                text(format!(
                    "Custom Axis Lock (Vertex {}) · Click any straight wall on any room to align this vertex's lock axis",
                    vertex_idx + 1
                ))
                .size(11)
                .color(theme::text_primary()),
                button(text("Cancel (Esc)").size(11))
                    .padding([4, 10])
                    .style(theme::btn_secondary)
                    .on_press(Message::CancelCustomAxisPick),
            ]
            .spacing(12)
            .align_y(alignment::Vertical::Center),
        )
        .padding([7, 14])
        .style(theme::modal_card),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(alignment::Horizontal::Center)
    .align_y(alignment::Vertical::Top)
    .padding(Padding {
        top: 12.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })
    .into()
}

#[derive(Debug, Clone)]
pub enum PolyContextAction {
    InsertOnEdge {
        fp_id: String,
        after_idx: usize,
        world_x: f64,
        world_y: f64,
    },
    VertexLockMenu {
        fp_id: String,
        vertex_idx: usize,
        current_lock: VertexLock,
        /// `false` when currently controlled by Automatic inference; `true` when manually overridden.
        is_manual: bool,
        /// What Automatic mode currently detects for this vertex.
        auto_detected: VertexLock,
        /// `Some(can_remove)` for Free-Draw polygons; `None` for Triangles.
        can_remove_vertex: Option<bool>,
    },
    InsertOnLineEdge {
        annot_id: String,
        after_idx: usize,
        world_x: f64,
        world_y: f64,
    },
    RemoveLineVertex {
        annot_id: String,
        vertex_idx: usize,
        can_remove: bool,
    },
}

pub fn view_poly_context_menu<'a>(
    screen_x: f32,
    screen_y: f32,
    action: &'a PolyContextAction,
) -> Element<'a, Message> {
    let menu_w: f32 = match action {
        PolyContextAction::VertexLockMenu { .. } => 236.0,
        _ => 186.0,
    };

    let menu_btn: Element<'a, Message> = match action {
        PolyContextAction::InsertOnEdge {
            fp_id,
            after_idx,
            world_x,
            world_y,
        } => button(
            row![
                icons::plus(12.0, Color::WHITE),
                text("Add vertex here").size(12).color(theme::text_primary()),
            ]
            .spacing(7)
            .align_y(alignment::Vertical::Center),
        )
        .padding([7, 12])
        .width(Length::Fill)
        .style(theme::btn_secondary)
        .on_press(Message::PolyMenuInsertVertex {
            fp_id: fp_id.clone(),
            after_idx: *after_idx,
            world_x: *world_x,
            world_y: *world_y,
        })
        .into(),
        PolyContextAction::VertexLockMenu {
            fp_id,
            vertex_idx,
            current_lock,
            is_manual,
            auto_detected,
            can_remove_vertex,
        } => {
            let lock_btn = |lbl: String, target: VertexLock, active: bool| {
                let prefix = if active { "● " } else { "○ " };
                button(
                    text(format!("{prefix}{lbl}"))
                        .size(11.5)
                        .color(if active { Color::WHITE } else { theme::text_primary() }),
                )
                .padding([6, 10])
                .width(Length::Fill)
                .style(if active {
                    theme::btn_primary
                } else {
                    theme::btn_secondary
                })
                .on_press(Message::SetVertexLock {
                    fp_id: fp_id.clone(),
                    vertex_idx: *vertex_idx,
                    lock: target,
                })
            };

            let auto_active = !*is_manual;
            let auto_lbl = format!(
                "{}Automatic ({})",
                if auto_active { "● " } else { "○ " },
                auto_detected.label()
            );

            let custom_active = *is_manual && matches!(current_lock, VertexLock::AxisCustom { .. });
            let custom_lbl = match current_lock {
                VertexLock::AxisCustom { angle_rad } if *is_manual => {
                    let deg = angle_rad.to_degrees().rem_euclid(180.0);
                    format!("● Lock to custom axis ({deg:.0}°)…")
                }
                _ => "○ Lock to custom axis…".to_string(),
            };

            let mut list = column![
                text(format!("VERTEX {} AREA LOCK", vertex_idx + 1))
                    .size(9.5)
                    .font(Font::MONOSPACE)
                    .color(theme::text_muted()),
                button(
                    text(auto_lbl)
                        .size(11.5)
                        .color(if auto_active {
                            Color::WHITE
                        } else {
                            theme::text_primary()
                        }),
                )
                .padding([6, 10])
                .width(Length::Fill)
                .style(if auto_active {
                    theme::btn_primary
                } else {
                    theme::btn_secondary
                })
                .on_press(Message::SetVertexLockAutomatic {
                    fp_id: fp_id.clone(),
                    vertex_idx: *vertex_idx,
                }),
                container(space::horizontal())
                    .height(Length::Fixed(1.0))
                    .width(Length::Fill)
                    .style(theme::hairline_divider),
                lock_btn(
                    "Unlocked (free solver)".into(),
                    VertexLock::Unlocked,
                    *is_manual && *current_lock == VertexLock::Unlocked,
                ),
                lock_btn(
                    "Free lock (fixed)".into(),
                    VertexLock::Fixed,
                    *is_manual && *current_lock == VertexLock::Fixed,
                ),
                lock_btn(
                    "Lock to X-axis".into(),
                    VertexLock::AxisX,
                    *is_manual && *current_lock == VertexLock::AxisX,
                ),
                lock_btn(
                    "Lock to Y-axis".into(),
                    VertexLock::AxisY,
                    *is_manual && *current_lock == VertexLock::AxisY,
                ),
                button(
                    text(custom_lbl)
                        .size(11.5)
                        .color(if custom_active {
                            Color::WHITE
                        } else {
                            theme::text_primary()
                        }),
                )
                .padding([6, 10])
                .width(Length::Fill)
                .style(if custom_active {
                    theme::btn_primary
                } else {
                    theme::btn_secondary
                })
                .on_press(Message::StartCustomAxisPick {
                    fp_id: fp_id.clone(),
                    vertex_idx: *vertex_idx,
                }),
            ]
            .spacing(4)
            .width(Length::Fill);

            if let Some(can_remove) = can_remove_vertex {
                let lbl = if *can_remove {
                    "Remove vertex"
                } else {
                    "Remove vertex (min 3)"
                };
                list = list.push(
                    container(space::horizontal())
                        .height(Length::Fixed(1.0))
                        .width(Length::Fill)
                        .style(theme::hairline_divider),
                );
                list = list.push(
                    button(
                        row![
                            icons::trash(
                                12.0,
                                if *can_remove {
                                    theme::danger_text()
                                } else {
                                    theme::text_muted()
                                },
                            ),
                            text(lbl).size(11.5).color(if *can_remove {
                                theme::danger_text()
                            } else {
                                theme::text_muted()
                            }),
                        ]
                        .spacing(7)
                        .align_y(alignment::Vertical::Center),
                    )
                    .padding([6, 10])
                    .width(Length::Fill)
                    .style(if *can_remove {
                        theme::btn_danger
                    } else {
                        theme::btn_secondary
                    })
                    .on_press_maybe(can_remove.then_some(Message::PolyMenuRemoveVertex {
                        fp_id: fp_id.clone(),
                        vertex_idx: *vertex_idx,
                    })),
                );
            }
            list.into()
        }
        PolyContextAction::InsertOnLineEdge {
            annot_id,
            after_idx,
            world_x,
            world_y,
        } => button(
            row![
                icons::plus(12.0, Color::WHITE),
                text("Add vertex here").size(12).color(theme::text_primary()),
            ]
            .spacing(7)
            .align_y(alignment::Vertical::Center),
        )
        .padding([7, 12])
        .width(Length::Fill)
        .style(theme::btn_secondary)
        .on_press(Message::LineMenuInsertVertex {
            annot_id: annot_id.clone(),
            after_idx: *after_idx,
            world_x: *world_x,
            world_y: *world_y,
        })
        .into(),
        PolyContextAction::RemoveLineVertex {
            annot_id,
            vertex_idx,
            can_remove,
        } => {
            let lbl = if *can_remove {
                "Remove vertex"
            } else {
                "Remove vertex (min 2)"
            };
            button(
                row![
                    icons::trash(
                        12.0,
                        if *can_remove {
                            theme::danger_text()
                        } else {
                            theme::text_muted()
                        },
                    ),
                    text(lbl)
                        .size(12)
                        .color(if *can_remove {
                            theme::danger_text()
                        } else {
                            theme::text_muted()
                        }),
                ]
                .spacing(7)
                .align_y(alignment::Vertical::Center),
            )
            .padding([7, 12])
            .width(Length::Fill)
            .style(if *can_remove {
                theme::btn_danger
            } else {
                theme::btn_secondary
            })
            .on_press_maybe(can_remove.then_some(Message::LineMenuRemoveVertex {
                annot_id: annot_id.clone(),
                vertex_idx: *vertex_idx,
            }))
            .into()
        }
    };

    let card = container(menu_btn)
        .padding(6)
        .width(Length::Fixed(menu_w))
        .style(theme::modal_card);

    let pad_left = screen_x.max(8.0);
    let pad_top = screen_y.max(8.0);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .padding(Padding {
                top: pad_top,
                right: 0.0,
                bottom: 0.0,
                left: pad_left,
            })
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::ClosePolyContextMenu)
    .into()
}

pub fn view_inline_annot_text<'a>(
    screen_x: f32,
    screen_y: f32,
    content: &'a text_editor::Content,
) -> Element<'a, Message> {
    let editor = text_editor(content)
        .placeholder("Type note… (Enter for new line)")
        .on_action(Message::InlineAnnotTextAction)
        .padding([5, 7])
        .size(13)
        .height(Length::Fixed(68.0))
        .style(theme::paper_text_editor_style);

    let input = container(
        column![
            editor,
            row![
                text("Ctrl+Enter to place")
                    .size(10)
                    .color(theme::INK_MUTED),
                space::horizontal(),
                button(text("Cancel").size(10.5).color(theme::INK_MUTED))
                    .padding([4, 8])
                    .style(theme::btn_paper_action)
                    .on_press(Message::CancelInlineAnnotText),
                button(text("OK").size(11))
                    .padding([4, 11])
                    .style(theme::btn_primary)
                    .on_press(Message::CommitInlineAnnotText),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(5),
    )
    .padding(6)
    .width(Length::Fixed(236.0))
    .style(|_| container::Style {
        background: Some(iced::Background::Color(Color::WHITE)),
        border: iced::Border {
            color: theme::ACCENT,
            width: 1.2,
            radius: 6.0.into(),
        },
        shadow: iced::Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.24),
            offset: iced::Vector::new(0.0, 3.0),
            blur_radius: 10.0,
        },
        ..Default::default()
    });

    let pad_left = (screen_x - 118.0).max(8.0);
    let pad_top = (screen_y - 38.0).max(8.0);

    container(input)
        .padding(Padding {
            top: pad_top,
            right: 0.0,
            bottom: 0.0,
            left: pad_left,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

pub fn view_inline_canvas_rename<'a>(
    screen_x: f32,
    screen_y: f32,
    buf: &'a str,
) -> Element<'a, Message> {
    let input = container(
        row![
            text_input("Room label", buf)
                .id("canvas-inline-label")
                .on_input(Message::InlineCanvasLabelChanged)
                .on_submit(Message::CommitInlineCanvasLabel)
                .padding([5, 8])
                .size(13)
                .width(Length::Fixed(164.0))
                .style(theme::paper_input_style),
            button(text("OK").size(11))
                .padding([5, 9])
                .style(theme::btn_primary)
                .on_press(Message::CommitInlineCanvasLabel),
            button(text("×").size(11))
                .padding([5, 7])
                .style(theme::btn_ghost)
                .on_press(Message::CancelInlineCanvasLabel),
        ]
        .spacing(4)
        .align_y(alignment::Vertical::Center),
    )
    .padding(4)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(Color::WHITE)),
        border: iced::Border {
            color: theme::ACCENT,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: iced::Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.24),
            offset: iced::Vector::new(0.0, 3.0),
            blur_radius: 10.0,
        },
        ..Default::default()
    });

    let pad_left = (screen_x - 95.0).max(8.0);
    let pad_top = (screen_y - 20.0).max(8.0);

    container(input)
        .padding(Padding {
            top: pad_top,
            right: 0.0,
            bottom: 0.0,
            left: pad_left,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

pub fn view_help_modal<'a>(settings: &'a AppSettings) -> Element<'a, Message> {
    let section = |title: &'static str, body: &'static str| {
        column![
            text(title).size(12).color(theme::ACCENT_HOVER),
            text(body).size(12).color(theme::text_secondary()),
        ]
        .spacing(4)
    };

    let shortcut = |keys: String, desc: &'static str| {
        row![
            container(text(keys).size(11).font(Font::MONOSPACE).color(theme::text_primary()))
                .padding([2, 7])
                .style(theme::sub_surface)
                .width(Length::Fixed(156.0)),
            text(desc).size(12).color(theme::text_secondary()),
        ]
        .spacing(12)
        .align_y(alignment::Vertical::Center)
    };

    let kb_str = |a: ShortcutAction| -> String {
        let s = settings.keybinds.joined_labels(a);
        if s.is_empty() {
            "—".into()
        } else {
            s
        }
    };
    let kb_group = |actions: &[ShortcutAction]| -> String {
        actions
            .iter()
            .map(|&a| {
                let s = settings.keybinds.primary_label(a);
                if s.is_empty() {
                    "—".into()
                } else {
                    s
                }
            })
            .collect::<Vec<_>>()
            .join(" / ")
    };

    let card = container(
        column![
            row![
                column![
                    text("Architect.io — Reference Guide").size(16).color(theme::text_primary()),
                    text("Precision drafting desk controls, area lock, and multi-floor model")
                        .size(11)
                        .color(theme::text_muted()),
                ]
                .spacing(2),
                space::horizontal(),
                button(text("✕").size(13))
                    .padding([5, 10])
                    .style(theme::btn_secondary)
                    .on_press(Message::ToggleHelp(false)),
            ]
            .align_y(alignment::Vertical::Center),
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            scrollable(
                column![
                    section(
                        "DRAWING ROOMS & FREE-DRAW BOUNDARY SKETCH",
                        "Rectangle, Triangle, and L-Room use 2-click placement: click the first corner, move freely to size the live preview, and click the opposite corner to place (minimum 0.50 m sides; L-Room minimum 1.00 m × 1.00 m). Circle clicks centre-out to radius. Free-Draw sketches straight walls corner-to-corner with full object snapping: hold Shift + Right-Click for a one-shot snap override (including Mid Between 2 Points), press Undo to remove the last vertex, press Esc to discard an unclosed sketch, and click back on the first vertex to auto-close into a room."
                    ),
                    section(
                        "DRAG OR CLICK-MOVE EVERY SIDE & VERTEX",
                        "Every draggable room handle — Rectangle sides & corners, Circle radius, L-Room sides & corners, Triangle vertices, Free-Draw vertices, and Glued wall seams — supports both press-and-drag AND click-once-to-attach (click once to follow your cursor, click again to place, Esc to cancel). Hold Shift + Right-Click while dragging or click-moving any shape's side or vertex to pick a one-shot snap override. Left-click vertex lock icons on Triangles or Free-Draw rooms to set vertex locks (or remove a polygon vertex); right-click an edge in vertex-edit mode to insert a vertex."
                    ),
                    section(
                        "ROTATING ROOMS (HANDLE & 3-CLICK TOOL)",
                        "Select any room (except circles) and drag the circular rotation knob above it, or use the 3-Click Rotate Tool to pick a pivot, reference direction, and target angle. Rotation snaps to 45° increments and visible geometry when Snap is on (hold Alt to rotate freely)."
                    ),
                    section(
                        "PER-FLOOR ANNOTATIONS & IMPORTED MEDIA",
                        "Use the MARK section on the left rail to add multi-segment Lines/Arrows, Text Notes with optional snapping leaders, Scribbles, Highlighters, and Symbols, or click Import in the top bar to place PDF pages, PNG, or JPG images as per-floor annotations. Select imported media near its edges to calibrate its real-world scale with 2 points, adjust transparency, or reorder it behind or in front of rooms."
                    ),
                    section(
                        "GLUEING ROOM WALLS & FOOTPRINT AREA LOCK",
                        "Use Glue to lock shared walls between rooms so moving a wall grows one room while shrinking the other. Lock any room's area in the inspector (bold green inside the room label) so dragging one dimension automatically compensates the other. Customize auto-save, UI theme, canvas colour, and all keyboard shortcuts in Settings."
                    ),
                    text("KEYBOARD & MOUSE SHORTCUTS (CUSTOMIZABLE IN SETTINGS)")
                        .size(11)
                        .color(theme::ACCENT_HOVER),
                    column![
                        shortcut(
                            kb_group(&[
                                ShortcutAction::ToolSelect,
                                ShortcutAction::ToolRect,
                                ShortcutAction::ToolCircle,
                                ShortcutAction::ToolTri,
                                ShortcutAction::ToolL,
                                ShortcutAction::ToolFreeDraw,
                                ShortcutAction::ToolGlue,
                                ShortcutAction::ToolRotate,
                            ]),
                            "Select / Rect / Circle / Tri / L-Room / Free-Draw / Glue / Rotate"
                        ),
                        shortcut(
                            kb_group(&[
                                ShortcutAction::ToolAnnotLine,
                                ShortcutAction::ToolAnnotText,
                                ShortcutAction::ToolAnnotScribble,
                                ShortcutAction::ToolAnnotHighlighter,
                                ShortcutAction::ToolAnnotSymbol,
                            ]),
                            "Annotate: Line / Text / Scribble / Highlighter / Symbol"
                        ),
                        shortcut("Shift + Right-Click".into(), "One-shot snap override while Free-Drawing or dragging/click-moving any shape's side or vertex"),
                        shortcut("Click handle once".into(), "Attach any room side, corner, radius, vertex, or glued seam to cursor (click again to place)"),
                        shortcut("Ctrl + Drag".into(), "Duplicate selected room(s) or annotation(s) in place while dragging"),
                        shortcut("Shift (hold drag)".into(), "Respect vertex lock axis when dragging a Polygon or Triangle corner"),
                        shortcut("Left-click lock icon".into(), "Edit vertex area lock (or remove polygon vertex)"),
                        shortcut("Right-click edge".into(), "Insert a vertex along a Free-Draw edge in vertex-edit mode"),
                        shortcut("Ctrl + Click".into(), "Multi-select rooms, annotations, or both mixed together"),
                        shortcut("Drag empty".into(), "Left → Right: window select (inside) · Right → Left: crossing select"),
                        shortcut("Space + Drag".into(), "Pan infinite canvas (or Middle-mouse drag)"),
                        shortcut(format!("Wheel / {}", kb_str(ShortcutAction::ZoomFit)), "Zoom at cursor (5% – 800%) / Fit plan (capped 100%)"),
                        shortcut("Alt (hold)".into(), "Suppress snapping during current drag"),
                        shortcut("Arrow / Shift".into(), "Nudge selected room(s) or annotation(s) by 0.10 m / 1.00 m"),
                        shortcut(format!("{} / {}", kb_str(ShortcutAction::Copy), kb_str(ShortcutAction::Paste)), "Copy & ghost-paste selected room(s) or annotation(s)"),
                        shortcut(format!("{} / {}", kb_str(ShortcutAction::SelectAll), kb_str(ShortcutAction::Duplicate)), "Select all rooms / Duplicate anchor room"),
                        shortcut(kb_str(ShortcutAction::Delete), "Delete selected annotation(s) or room(s) on floor"),
                        shortcut(format!("{} / {}", kb_str(ShortcutAction::Undo), kb_str(ShortcutAction::Redo)), "Undo / Redo (also deletes last vertex while sketching)"),
                        shortcut(kb_str(ShortcutAction::Save), "Save project immediately"),
                        shortcut(kb_str(ShortcutAction::Export), "Export current floor or all floors (PDF / PNG / SVG)"),
                        shortcut(kb_str(ShortcutAction::OpenSettings), "Open Settings (auto-save, UI theme, canvas colour, keybinds)"),
                        shortcut("Escape".into(), "Cancel active tool/override/drag, exit vertex edit, or clear selection"),
                    ]
                    .spacing(6),
                ]
                .spacing(14)
                .padding(Padding::from([4, 6])),
            )
            .height(Length::Fixed(420.0)),
        ]
        .spacing(12),
    )
    .padding(20)
    .width(Length::Fixed(620.0))
    .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::ToggleHelp(false))
    .into()
}

#[derive(Debug, Clone)]
pub struct ExportUiState {
    pub custom_scale_buf: String,
    pub custom_scale_error: Option<String>,
    pub custom_page_w_buf: String,
    pub custom_page_h_buf: String,
    pub custom_page_w_invalid: bool,
    pub custom_page_h_invalid: bool,
}

impl Default for ExportUiState {
    fn default() -> Self {
        Self {
            custom_scale_buf: "50".into(),
            custom_scale_error: None,
            custom_page_w_buf: "29.7".into(),
            custom_page_h_buf: "21".into(),
            custom_page_w_invalid: false,
            custom_page_h_invalid: false,
        }
    }
}

pub fn view_export_modal<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    opts: &'a ExportOptions,
    ui: &'a ExportUiState,
    busy: bool,
) -> Element<'a, Message> {
    let floor_name = editor
        .active_floor()
        .map(|f| f.name.as_str())
        .unwrap_or("Floor");
    let floor_count = editor.project.floors.len();
    let has_floor_below = editor
        .project
        .floor_below(&editor.active_floor_id)
        .is_some();

    let report = analyze_export_layout(&editor.project, &editor.active_floor_id, opts);
    let auto_lbl = format_scale_ratio(report.auto_fit_scale_denom);
    let resolved_lbl = format_scale_ratio(report.resolved_scale_denom);
    let suggested_lbl = format_scale_ratio(report.suggested_fit_scale_denom);

    let custom_page_input_err = opts.format == ExportFormat::Pdf
        && opts.page_size.preset == PageSizePreset::Custom
        && (ui.custom_page_w_invalid || ui.custom_page_h_invalid);
    let custom_scale_input_err =
        matches!(opts.scale, ExportScale::Custom(_)) && ui.custom_scale_error.is_some();

    let validation_err: Option<String> = if custom_page_input_err {
        Some("Enter positive numbers for custom page width and height.".into())
    } else if custom_scale_input_err {
        ui.custom_scale_error.clone()
    } else {
        report.validation_error.clone()
    };

    // Format segmented buttons
    let mut format_row = row![].spacing(6);
    for &fmt in ExportFormat::ALL {
        let active = opts.format == fmt;
        format_row = format_row.push(
            button(
                text(fmt.label())
                    .size(12)
                    .color(if active { Color::WHITE } else { theme::text_primary() }),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .style(if active {
                theme::btn_primary
            } else {
                theme::btn_secondary
            })
            .on_press(Message::SetExportFormat(fmt)),
        );
    }

    let mut body = column![
        text("FORMAT").size(10).color(theme::text_muted()),
        format_row,
    ]
    .spacing(8);

    // Scope selector for ALL formats when project has multiple floors
    if floor_count > 1 {
        let cur_active = opts.scope == ExportScope::CurrentFloor;
        let comb_active = opts.scope == ExportScope::AllFloorsCombined;
        let sep_active = opts.scope == ExportScope::AllFloorsSeparate;

        let combined_label = match opts.format {
            ExportFormat::Pdf => format!("All floors ({floor_count} pages)"),
            ExportFormat::Png | ExportFormat::Svg => "All floors (1 sheet)".to_string(),
        };

        body = body.push(text("FLOORS").size(10).color(theme::text_muted()));
        body = body.push(
            row![
                button(text("Current floor").size(11))
                    .padding([7, 8])
                    .width(Length::Fill)
                    .style(if cur_active {
                        theme::btn_primary
                    } else {
                        theme::btn_secondary
                    })
                    .on_press(Message::SetExportScope(ExportScope::CurrentFloor)),
                button(text(combined_label).size(11))
                    .padding([7, 8])
                    .width(Length::Fill)
                    .style(if comb_active {
                        theme::btn_primary
                    } else {
                        theme::btn_secondary
                    })
                    .on_press(Message::SetExportScope(ExportScope::AllFloorsCombined)),
                button(text(format!("Separate ({floor_count} files)")).size(11))
                    .padding([7, 8])
                    .width(Length::Fill)
                    .style(if sep_active {
                        theme::btn_primary
                    } else {
                        theme::btn_secondary
                    })
                    .on_press(Message::SetExportScope(ExportScope::AllFloorsSeparate)),
            ]
            .spacing(6),
        );
    }

    // PDF Page Size & Orientation (or Custom Width × Height + Unit)
    if opts.format == ExportFormat::Pdf {
        body = body.push(text("PAGE SIZE").size(10).color(theme::text_muted()));
        let size_picker = pick_list(
            PageSizePreset::ALL,
            Some(opts.page_size.preset),
            Message::SetExportPagePreset,
        )
        .text_size(12)
        .padding([6, 10])
        .width(Length::Fill)
        .style(theme::pick_list_style)
        .menu_style(theme::pick_list_menu_style);

        if opts.page_size.preset == PageSizePreset::Custom {
            body = body.push(size_picker);
            let unit_picker = pick_list(
                PaperUnit::ALL,
                Some(opts.page_size.custom_unit),
                Message::SetExportCustomPaperUnit,
            )
            .text_size(11)
            .padding([6, 8])
            .width(Length::Fixed(156.0))
            .style(theme::pick_list_style)
            .menu_style(theme::pick_list_menu_style);

            body = body.push(
                container(
                    row![
                        column![
                            text("Width").size(10).color(theme::text_muted()),
                            text_input("Width", &ui.custom_page_w_buf)
                                .on_input(Message::ExportCustomPageWidthChanged)
                                .padding([6, 8])
                                .size(12)
                                .font(Font::MONOSPACE)
                                .width(Length::Fill)
                                .style(theme::input_style(ui.custom_page_w_invalid)),
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                        column![
                            text("Height").size(10).color(theme::text_muted()),
                            text_input("Height", &ui.custom_page_h_buf)
                                .on_input(Message::ExportCustomPageHeightChanged)
                                .padding([6, 8])
                                .size(12)
                                .font(Font::MONOSPACE)
                                .width(Length::Fill)
                                .style(theme::input_style(ui.custom_page_h_invalid)),
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                        column![
                            text("Unit").size(10).color(theme::text_muted()),
                            unit_picker,
                        ]
                        .spacing(3),
                    ]
                    .spacing(8)
                    .align_y(alignment::Vertical::Bottom),
                )
                .padding(8)
                .width(Length::Fill)
                .style(theme::sub_surface),
            );
        } else {
            let land_active = opts.page_size.orientation == PageOrientation::Landscape;
            let port_active = opts.page_size.orientation == PageOrientation::Portrait;
            body = body.push(
                row![
                    size_picker,
                    button(text("Landscape").size(11))
                        .padding([6, 10])
                        .style(if land_active {
                            theme::btn_primary
                        } else {
                            theme::btn_secondary
                        })
                        .on_press(Message::SetExportPageOrientation(
                            PageOrientation::Landscape,
                        )),
                    button(text("Portrait").size(11))
                        .padding([6, 10])
                        .style(if port_active {
                            theme::btn_primary
                        } else {
                            theme::btn_secondary
                        })
                        .on_press(Message::SetExportPageOrientation(
                            PageOrientation::Portrait,
                        )),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
            );
        }
    }

    // Drawing Scale Selector (Auto + standard presets 1:5..1:500 + Custom 1:N)
    body = body.push(
        row![
            text("SCALE").size(10).color(theme::text_muted()),
            space::horizontal(),
            text(if floor_count > 1 {
                "All floors use the same scale"
            } else {
                "Architectural scale (1:N)"
            })
            .size(10)
            .color(theme::text_muted()),
        ]
        .align_y(alignment::Vertical::Center),
    );

    let mut scale_choices: Vec<ExportScaleChoice> =
        Vec::with_capacity(STANDARD_EXPORT_SCALES.len() + 2);
    scale_choices.push(ExportScaleChoice::Auto(auto_lbl.clone()));
    for &s in STANDARD_EXPORT_SCALES {
        scale_choices.push(ExportScaleChoice::Preset(s));
    }
    scale_choices.push(ExportScaleChoice::Custom);

    let selected_scale = match opts.scale {
        ExportScale::Auto => ExportScaleChoice::Auto(auto_lbl.clone()),
        ExportScale::Preset(n) => ExportScaleChoice::Preset(n),
        ExportScale::Custom(_) => ExportScaleChoice::Custom,
    };

    let scale_picker = pick_list(
        scale_choices,
        Some(selected_scale),
        Message::SetExportScaleChoice,
    )
    .text_size(12)
    .padding([6, 10])
    .width(Length::Fill)
    .style(theme::pick_list_style)
    .menu_style(theme::pick_list_menu_style);

    if matches!(opts.scale, ExportScale::Custom(_)) {
        body = body.push(
            row![
                scale_picker,
                text("1 :")
                    .size(12)
                    .font(Font::MONOSPACE)
                    .color(theme::text_secondary()),
                text_input("e.g. 40", &ui.custom_scale_buf)
                    .on_input(Message::ExportCustomScaleChanged)
                    .padding([6, 8])
                    .size(12)
                    .font(Font::MONOSPACE)
                    .width(Length::Fixed(104.0))
                    .style(theme::input_style(ui.custom_scale_error.is_some())),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        );
    } else {
        body = body.push(scale_picker);
    }

    // Validation error banner (invalid custom page dimensions or custom scale)
    if let Some(err) = &validation_err {
        body = body.push(
            container(
                text(err.clone())
                    .size(11)
                    .color(theme::danger_text()),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.55, 0.14, 0.14, 0.22,
                ))),
                border: iced::Border {
                    color: theme::DANGER_RED,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    // Live Overflow Warning Banner when a non-automatic scale doesn't fit on the page!
    if validation_err.is_none() && report.has_overflow() {
        let count = report.overflowing_floors.len();
        let summary_title = if count == 1 {
            format!(
                "Warning: \"{}\" does not fit on the page at {resolved_lbl}",
                report.overflowing_floors[0].floor_name
            )
        } else {
            format!(
                "Warning: {count} floors do not fit on the page at {resolved_lbl}"
            )
        };
        let first = &report.overflowing_floors[0];
        let detail_text = format!(
            "{} ({} × {}) requires {:.0} × {:.0} mm at {resolved_lbl}, exceeding the {:.0} × {:.0} mm printable area — outer edges will be clipped. Choose a larger sheet or use {suggested_lbl} (or smaller).",
            first.floor_name,
            format_length(first.floor_w_m, settings.unit),
            format_length(first.floor_h_m, settings.unit),
            first.needed_w_mm,
            first.needed_h_mm,
            first.avail_w_mm,
            first.avail_h_mm,
        );

        let suggested_preset = report.suggested_fit_scale_denom.round() as u32;
        let fit_btn_choice = if STANDARD_EXPORT_SCALES.contains(&suggested_preset) {
            ExportScaleChoice::Preset(suggested_preset)
        } else {
            ExportScaleChoice::Auto(auto_lbl.clone())
        };

        body = body.push(
            container(
                column![
                    text(summary_title)
                        .size(11.5)
                        .color(theme::drift_amber_text()),
                    text(detail_text)
                        .size(10.5)
                        .color(theme::text_primary()),
                    row![
                        button(text(format!("Switch to {suggested_lbl}")).size(10.5))
                            .padding([4, 9])
                            .style(theme::btn_secondary)
                            .on_press(Message::SetExportScaleChoice(fit_btn_choice)),
                        button(text(format!("Use Auto ({auto_lbl})")).size(10.5))
                            .padding([4, 9])
                            .style(theme::btn_secondary)
                            .on_press(Message::SetExportScaleChoice(ExportScaleChoice::Auto(
                                auto_lbl.clone(),
                            ))),
                    ]
                    .spacing(6),
                ]
                .spacing(6),
            )
            .padding([9, 10])
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.60, 0.39, 0.06, 0.22,
                ))),
                border: iced::Border {
                    color: theme::DRIFT_AMBER,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    // Resolution selector for PNG
    if opts.format == ExportFormat::Png {
        body = body.push(text("RESOLUTION").size(10).color(theme::text_muted()));
        let mut scale_row = row![].spacing(6);
        for sc in [PngScale::X1, PngScale::X2, PngScale::X3] {
            let active = opts.png_scale == sc;
            scale_row = scale_row.push(
                button(text(sc.label()).size(11).font(Font::MONOSPACE))
                    .padding([6, 8])
                    .width(Length::Fill)
                    .style(if active {
                        theme::btn_primary
                    } else {
                        theme::btn_secondary
                    })
                    .on_press(Message::SetExportPngScale(sc)),
            );
        }
        body = body.push(scale_row);
    }

    // Sheet options
    let trace_enabled = has_floor_below
        || (opts.scope != ExportScope::CurrentFloor && floor_count > 1);
    let trace_cb: Element<'a, Message> = if trace_enabled {
        checkbox(opts.include_trace_below)
            .label("Include lower-floor alignment trace")
            .size(14)
            .text_size(12)
            .spacing(7)
            .style(theme::checkbox_style)
            .on_toggle(Message::ToggleExportTrace)
            .into()
    } else {
        checkbox(false)
            .label("Include lower-floor alignment trace (no floor below)")
            .size(14)
            .text_size(12)
            .spacing(7)
            .style(theme::checkbox_style)
            .into()
    };

    body = body.push(text("SHEET OPTIONS").size(10).color(theme::text_muted()));
    body = body.push(
        column![
            checkbox(opts.include_grid)
                .label("Include drafting grid")
                .size(14)
                .text_size(12)
                .spacing(7)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleExportGrid),
            checkbox(opts.include_title_block)
                .label("Include architectural title block & scale bar")
                .size(14)
                .text_size(12)
                .spacing(7)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleExportTitleBlock),
            trace_cb,
            checkbox(opts.include_annotations)
                .label("Include per-floor annotations")
                .size(14)
                .text_size(12)
                .spacing(7)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleExportAnnotations),
            checkbox(opts.include_lock_badges)
                .label("Highlight locked room areas in green")
                .size(14)
                .text_size(12)
                .spacing(7)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleExportLockBadges),
        ]
        .spacing(7),
    );

    // Output specification preview
    let page_summary = opts.page_size.summary_label();
    let spec_line = match (opts.format, opts.scope) {
        (ExportFormat::Pdf, ExportScope::CurrentFloor) => {
            format!("{page_summary} · Scale {resolved_lbl} · 1 page ({floor_name}) · Vector PDF 1.4")
        }
        (ExportFormat::Pdf, ExportScope::AllFloorsCombined) => {
            format!(
                "{page_summary} · Scale {resolved_lbl} (uniform) · {floor_count} pages · Vector PDF 1.4"
            )
        }
        (ExportFormat::Pdf, ExportScope::AllFloorsSeparate) => {
            format!(
                "{floor_count} separate {page_summary} PDF files at uniform {resolved_lbl} scale"
            )
        }
        (ExportFormat::Png, ExportScope::CurrentFloor) => {
            let (w, h, _) = opts.png_pixel_dimensions(1);
            format!("{w} × {h} px · Scale {resolved_lbl} · PNG · Floor: {floor_name}")
        }
        (ExportFormat::Png, ExportScope::AllFloorsCombined) => {
            let (w, h, _) = opts.png_pixel_dimensions(floor_count);
            format!("{w} × {h} px · {floor_count}-floor board at uniform {resolved_lbl} scale")
        }
        (ExportFormat::Png, ExportScope::AllFloorsSeparate) => {
            let (w, h, _) = opts.png_pixel_dimensions(1);
            format!(
                "{floor_count} separate PNG files ({w} × {h} px) at uniform {resolved_lbl} scale"
            )
        }
        (ExportFormat::Svg, ExportScope::CurrentFloor) => {
            let (w, h) = opts.svg_logical_dimensions(1);
            format!("{w:.0} × {h:.0} viewBox · Scale {resolved_lbl} · Vector SVG · {floor_name}")
        }
        (ExportFormat::Svg, ExportScope::AllFloorsCombined) => {
            let (w, h) = opts.svg_logical_dimensions(floor_count);
            format!(
                "{w:.0} × {h:.0} viewBox · {floor_count}-floor SVG at uniform {resolved_lbl} scale"
            )
        }
        (ExportFormat::Svg, ExportScope::AllFloorsSeparate) => {
            format!("{floor_count} separate Vector SVG files at uniform {resolved_lbl} scale")
        }
    };

    body = body.push(
        container(
            text(spec_line)
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::text_secondary()),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(theme::sub_surface),
    );

    let can_export = !busy && validation_err.is_none();
    let export_cta = if busy {
        "Exporting…".to_string()
    } else if opts.scope == ExportScope::AllFloorsSeparate && floor_count > 1 {
        format!("Choose folder ({floor_count} files)…")
    } else {
        format!("Export {}…", opts.format.extension().to_ascii_uppercase())
    };

    let card = container(
        column![
            row![
                column![
                    text("Export Floor Plan").size(16).color(theme::text_primary()),
                    text("Render architectural sheets as Vector PDF, PNG, or SVG")
                        .size(11)
                        .color(theme::text_muted()),
                ]
                .spacing(2),
                space::horizontal(),
                button(text("✕").size(13))
                    .padding([5, 10])
                    .style(theme::btn_secondary)
                    .on_press(Message::ToggleExportModal(false)),
            ]
            .align_y(alignment::Vertical::Center),
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            container(scrollable(body.padding(Padding::from([2, 6]))))
                .max_height(520.0)
                .width(Length::Fill),
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            row![
                button(
                    row![
                        icons::eye(13.0, theme::text_primary()),
                        text("Preview").size(12).color(theme::text_primary()),
                    ]
                    .spacing(6)
                    .align_y(alignment::Vertical::Center),
                )
                .padding([7, 14])
                .style(theme::btn_secondary)
                .on_press_maybe(can_export.then_some(Message::OpenExportPreview)),
                space::horizontal(),
                button(text("Cancel").size(12))
                    .padding([7, 14])
                    .style(theme::btn_secondary)
                    .on_press(Message::ToggleExportModal(false)),
                button(
                    row![
                        icons::export(13.0, Color::WHITE),
                        text(export_cta).size(12).color(Color::WHITE),
                    ]
                    .spacing(6)
                    .align_y(alignment::Vertical::Center),
                )
                .padding([7, 16])
                .style(theme::btn_primary)
                .on_press_maybe(can_export.then_some(Message::RunExportDialog)),
            ]
            .spacing(8)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(12),
    )
    .padding(20)
    .width(Length::Fixed(540.0))
    .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::ToggleExportModal(false))
    .into()
}

pub fn view_toast<'a>(toast: &'a Toast) -> Element<'a, Message> {
    container(
        container(
            row![
                text(&toast.message).size(12).color(theme::text_primary()),
                button(text("×").size(12))
                    .padding([1, 5])
                    .style(theme::btn_ghost)
                    .on_press(Message::DismissToast),
            ]
            .spacing(10)
            .align_y(alignment::Vertical::Center),
        )
        .padding([8, 14])
        .style(theme::toast_card(toast.level)),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(alignment::Horizontal::Center)
    .align_y(alignment::Vertical::Bottom)
    .padding(Padding {
        top: 0.0,
        right: 0.0,
        bottom: 44.0,
        left: 0.0,
    })
    .into()
}

fn dot<'a>(color: Color) -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fixed(7.0))
        .height(Length::Fixed(7.0))
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(color)),
            border: iced::Border {
                radius: 999.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

/// Preview modal for importing a PDF (with page selector), PNG, or JPG as a per-floor annotation.
pub fn view_media_import_modal<'a>(modal: &'a MediaImportModalState) -> Element<'a, Message> {
    let dim_lbl = format!("{} × {} px", modal.preview.px_w, modal.preview.px_h);

    let preview_box = container(
        image::Image::new(modal.preview.handle.clone())
            .content_fit(ContentFit::Contain)
            .width(Length::Fill)
            .height(Length::Fixed(340.0)),
    )
    .padding(10)
    .width(Length::Fill)
    .center_x(Length::Fill)
    .center_y(Length::Fixed(360.0))
    .style(theme::sub_surface);

    let mut content = column![
        row![
            column![
                text("Import Media Annotation")
                    .size(15)
                    .color(theme::text_primary()),
                text(format!("{} · {dim_lbl}", modal.file_name))
                    .size(11)
                    .font(Font::MONOSPACE)
                    .color(theme::text_muted()),
            ]
            .spacing(2),
            space::horizontal(),
            button(text("✕").size(13))
                .padding([5, 10])
                .style(theme::btn_secondary)
                .on_press(Message::ImportMediaCancel),
        ]
        .align_y(alignment::Vertical::Center),
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
        preview_box,
    ]
    .spacing(12);

    if let ImportSourceKind::Pdf {
        page_count,
        selected_page,
        ..
    } = modal.kind
    {
        let has_prev = selected_page > 0;
        let has_next = selected_page + 1 < page_count;
        content = content.push(
            container(
                row![
                    text("PDF PAGE").size(10).color(theme::text_muted()),
                    space::horizontal(),
                    button(text("← Prev").size(11.5))
                        .padding([5, 11])
                        .style(theme::btn_secondary)
                        .on_press_maybe(has_prev.then_some(Message::ImportMediaPrevPage)),
                    text(format!("Page {} of {}", selected_page + 1, page_count))
                        .size(12)
                        .font(Font::MONOSPACE)
                        .color(theme::text_primary()),
                    button(text("Next →").size(11.5))
                        .padding([5, 11])
                        .style(theme::btn_secondary)
                        .on_press_maybe(has_next.then_some(Message::ImportMediaNextPage)),
                ]
                .spacing(10)
                .align_y(alignment::Vertical::Center),
            )
            .padding([8, 12])
            .width(Length::Fill)
            .style(theme::sub_surface),
        );
    }

    if let Some(err) = &modal.error {
        content = content.push(
            container(text(err).size(11.5).color(theme::danger_text()))
                .padding([7, 10])
                .width(Length::Fill)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(Color::from_rgba(
                        0.55, 0.14, 0.14, 0.22,
                    ))),
                    border: iced::Border {
                        color: theme::DANGER_RED,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    content = content.push(
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
    );
    content = content.push(
        row![
            text("Click Done, then left-click on the canvas to place")
                .size(11)
                .color(theme::text_muted()),
            space::horizontal(),
            button(text("Cancel").size(12))
                .padding([7, 14])
                .style(theme::btn_secondary)
                .on_press(Message::ImportMediaCancel),
            button(text("Done").size(12).color(Color::WHITE))
                .padding([7, 18])
                .style(theme::btn_primary)
                .on_press(Message::ImportMediaConfirm),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    );

    let card = container(content)
        .padding(18)
        .width(Length::Fixed(560.0))
        .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::ImportMediaCancel)
    .into()
}

/// Modal prompting for the real-world length between two clicked calibration points on imported media.
pub fn view_media_scale_modal<'a>(
    cur_dist_m: f64,
    unit: UnitSystem,
    input_buf: &'a str,
    err_opt: Option<&'a str>,
) -> Element<'a, Message> {
    let mut col = column![
        row![
            icons::scale_ruler(15.0, theme::ACCENT_HOVER),
            text("Calibrate Media Scale")
                .size(14.5)
                .color(theme::text_primary()),
            space::horizontal(),
            button(text("✕").size(12))
                .padding([4, 8])
                .style(theme::btn_secondary)
                .on_press(Message::CancelMediaScale),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
        text(format!(
            "Measured span between your 2 points: {}. Enter the true real-world length:",
            format_length(cur_dist_m, unit)
        ))
        .size(11.5)
        .color(theme::text_secondary()),
        text_input("e.g. 2m, 250cm, 10ft 6in", input_buf)
            .id("media-scale-dist-input")
            .on_input(Message::MediaScaleDistChanged)
            .on_submit(Message::SubmitMediaScaleDist)
            .padding([7, 10])
            .size(13)
            .font(Font::MONOSPACE)
            .width(Length::Fill)
            .style(theme::input_style(err_opt.is_some())),
    ]
    .spacing(10);

    if let Some(err) = err_opt {
        col = col.push(text(err).size(11).color(theme::danger_text()));
    }

    col = col.push(
        row![
            space::horizontal(),
            button(text("Cancel").size(12))
                .padding([6, 13])
                .style(theme::btn_secondary)
                .on_press(Message::CancelMediaScale),
            button(text("Apply Scale").size(12).color(Color::WHITE))
                .padding([6, 16])
                .style(theme::btn_primary)
                .on_press(Message::SubmitMediaScaleDist),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    );

    let card = container(col)
        .padding(18)
        .width(Length::Fixed(380.0))
        .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::CancelMediaScale)
    .into()
}

/// Cursor-anchored `Shift + Right-Click` one-shot snap override menu (Free-Draw, 2-click Draw,
/// or dragging/click-moving any shape's side, corner, radius, vertex, or glued seam).
pub fn view_free_draw_snap_override_menu<'a>(
    screen_x: f32,
    screen_y: f32,
    active_override: Option<&'a FreeDrawSnapOverride>,
) -> Element<'a, Message> {
    let icon_col = theme::osnap_amber();
    let is_m2p = matches!(
        active_override,
        Some(FreeDrawSnapOverride::MidBetweenTwoPoints { .. })
    );
    let is_none = matches!(active_override, Some(FreeDrawSnapOverride::None));

    let mut list = column![
        container(
            text("SNAP OVERRIDE (THIS STEP)")
                .size(9.5)
                .font(Font::MONOSPACE)
                .color(theme::text_muted()),
        )
        .padding([3, 8]),
        button(
            row![
                container(icons::osnap_m2p(
                    14.0,
                    if is_m2p { Color::WHITE } else { theme::SNAP_TEAL }
                ))
                .width(Length::Fixed(18.0))
                .center_x(Length::Fixed(18.0)),
                text("Mid Between 2 Points")
                    .size(11.5)
                    .color(if is_m2p { Color::WHITE } else { theme::text_primary() }),
            ]
            .spacing(7)
            .align_y(alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .padding([6, 9])
        .style(if is_m2p {
            theme::btn_primary
        } else {
            theme::btn_ghost
        })
        .on_press(Message::SelectFreeDrawSnapOverride(Some(
            FreeDrawSnapOverride::MidBetweenTwoPoints {
                first_pt: None,
                preview_pt: Vec2::ZERO,
            },
        ))),
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
    ]
    .spacing(1);

    for &kind in SnapOptionKind::ALL {
        let active = matches!(active_override, Some(FreeDrawSnapOverride::Only(k)) if *k == kind);
        let ic_col = if active { Color::WHITE } else { icon_col };
        let ic = match kind {
            SnapOptionKind::Vertex => icons::osnap_vertex(14.0, ic_col),
            SnapOptionKind::Midpoint => icons::osnap_midpoint(14.0, ic_col),
            SnapOptionKind::Center => icons::osnap_center(14.0, ic_col),
            SnapOptionKind::Intersection => icons::osnap_intersection(14.0, ic_col),
            SnapOptionKind::Edge => icons::osnap_edge(14.0, ic_col),
            SnapOptionKind::Extension => icons::osnap_extension(14.0, ic_col),
            SnapOptionKind::Perpendicular => icons::osnap_perpendicular(14.0, ic_col),
            SnapOptionKind::Parallel => icons::osnap_parallel(14.0, ic_col),
            SnapOptionKind::Grid => icons::osnap_grid(14.0, ic_col),
        };
        list = list.push(
            button(
                row![
                    container(ic)
                        .width(Length::Fixed(18.0))
                        .center_x(Length::Fixed(18.0)),
                    text(kind.label())
                        .size(11.5)
                        .color(if active {
                            Color::WHITE
                        } else {
                            theme::text_primary()
                        }),
                ]
                .spacing(7)
                .align_y(alignment::Vertical::Center),
            )
            .width(Length::Fill)
            .padding([5, 9])
            .style(if active {
                theme::btn_primary
            } else {
                theme::btn_ghost
            })
            .on_press(Message::SelectFreeDrawSnapOverride(Some(
                FreeDrawSnapOverride::Only(kind),
            ))),
        );
    }

    list = list.push(
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
    );
    list = list.push(
        button(
            row![
                container(icons::osnap_none(
                    14.0,
                    if is_none {
                        Color::WHITE
                    } else {
                        theme::text_secondary()
                    }
                ))
                .width(Length::Fixed(18.0))
                .center_x(Length::Fixed(18.0)),
                text("None (Off)")
                    .size(11.5)
                    .color(if is_none {
                        Color::WHITE
                    } else {
                        theme::text_secondary()
                    }),
            ]
            .spacing(7)
            .align_y(alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .padding([5, 9])
        .style(if is_none {
            theme::btn_primary
        } else {
            theme::btn_ghost
        })
        .on_press(Message::SelectFreeDrawSnapOverride(Some(
            FreeDrawSnapOverride::None,
        ))),
    );

    if active_override.is_some() {
        list = list.push(
            button(
                text("Clear Override (Use Running Snaps)")
                    .size(10.5)
                    .color(theme::ACCENT_HOVER),
            )
            .width(Length::Fill)
            .padding([5, 9])
            .style(theme::btn_ghost)
            .on_press(Message::SelectFreeDrawSnapOverride(None)),
        );
    }

    let card = container(list)
        .width(Length::Fixed(214.0))
        .padding(Padding::from([5, 4]))
        .style(theme::modal_card);

    let pad_left = screen_x.max(8.0);
    let pad_top = (screen_y - 12.0).max(8.0);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .padding(Padding {
                top: pad_top,
                right: 0.0,
                bottom: 0.0,
                left: pad_left,
            })
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::CloseFreeDrawSnapMenu)
    .into()
}

/// Safety modal shown when leaving or closing with unsaved changes (either because auto-save is
/// off or because writing to disk failed).
pub fn view_unsaved_leave_modal<'a>(
    err_msg: Option<&'a str>,
    target_label: &'a str,
) -> Element<'a, Message> {
    let is_err = err_msg.is_some();
    let mut body = column![
        text(if is_err {
            "Could Not Save Project"
        } else {
            "You Have Unsaved Changes"
        })
        .size(15)
        .color(if is_err {
            theme::danger_text()
        } else {
            theme::drift_amber_text()
        }),
        text(if is_err {
            format!(
                "Architect.io could not save your latest edits to disk before {target_label}. Choose how to proceed so your work is not lost:"
            )
        } else {
            format!(
                "Auto-save is off and this project has unsaved edits. Save your changes before {target_label}?"
            )
        })
        .size(12)
        .color(theme::text_secondary()),
    ]
    .spacing(12);

    if let Some(err) = err_msg {
        body = body.push(
            container(
                text(err)
                    .size(11)
                    .font(Font::MONOSPACE)
                    .color(theme::danger_text()),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .style(theme::sub_surface),
        );
    }

    let primary_lbl = if is_err {
        "Retry Save".to_string()
    } else {
        format!("Save & {target_label}")
    };

    body = body.push(
        row![
            button(text(primary_lbl).size(12).color(Color::WHITE))
                .padding([7, 14])
                .style(theme::btn_primary)
                .on_press(Message::UnsavedRetrySave),
            button(text("Save Copy As…").size(12))
                .padding([7, 12])
                .style(theme::btn_secondary)
                .on_press(Message::UnsavedSaveCopyAs),
            space::horizontal(),
            button(text("Return to Editor").size(12))
                .padding([7, 12])
                .style(theme::btn_secondary)
                .on_press(Message::UnsavedCancelLeave),
            button(text(format!("Discard & {target_label}")).size(12))
                .padding([7, 12])
                .style(theme::btn_danger)
                .on_press(Message::UnsavedDiscardAndLeave),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    );

    let card = container(body)
        .padding(20)
        .width(Length::Fixed(520.0))
        .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::UnsavedCancelLeave)
    .into()
}

/// Confirmation modal when deleting a floor would leave orphan 'Open to below' presences on other floors.
pub fn view_delete_floor_orphan_modal<'a>(
    floor_name: &'a str,
    orphan_room_names: &'a [String],
) -> Element<'a, Message> {
    let names_str = orphan_room_names.join(", ");
    let card = container(
        column![
            text(format!("Delete \"{floor_name}\" With Shared Openings?"))
                .size(15)
                .color(theme::drift_amber_text()),
            text(format!(
                "This floor contains the only occupied room for: {names_str}. Deleting it will leave their \"Open to below\" openings on other floor(s) without an occupied room underneath."
            ))
            .size(12)
            .color(theme::text_secondary()),
            row![
                space::horizontal(),
                button(text("Cancel").size(12))
                    .padding([7, 14])
                    .style(theme::btn_secondary)
                    .on_press(Message::CancelDeleteFloorOrphan),
                button(text("Delete Floor Anyway").size(12))
                    .padding([7, 14])
                    .style(theme::btn_danger)
                    .on_press(Message::ConfirmDeleteFloorOrphan),
            ]
            .spacing(8)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(12),
    )
    .padding(20)
    .width(Length::Fixed(460.0))
    .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::CancelDeleteFloorOrphan)
    .into()
}
