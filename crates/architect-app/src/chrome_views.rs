//! Editor chrome components: Header Bar, Left Tool Rail, Bottom Status Bar,
//! Empty-Floor Invitation Card, On-Canvas Inline Rename, Help Modal, and Toast Overlay.

use crate::icons;
use crate::messages::{GridChoice, Message};
use crate::theme;
use architect_core::editor::{EditorState, Toast, Tool};
use architect_core::export::{ExportFormat, ExportOptions, ExportScope, PngScale};
use architect_core::model::AppSettings;
use architect_core::units::{format_area, format_length, UnitSystem, GRID_PRESETS_METERS};
use iced::alignment;
use iced::widget::{
    button, checkbox, column, container, mouse_area, pick_list, row, scrollable, space, text,
    text_input, tooltip,
};
use iced::{Color, Element, Font, Length, Padding};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavePillState {
    Editing,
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
            icons::chevron_left(13.0, theme::TEXT_SECONDARY),
            text("Projects").size(12).color(theme::TEXT_PRIMARY),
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
            button(text(&editor.project.name).size(14).color(theme::TEXT_PRIMARY))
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
                dot(theme::TEXT_MUTED),
                text("Editing").size(11).color(theme::TEXT_SECONDARY),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(|_| theme::pill_badge(theme::BG_SURFACE, theme::BORDER_HAIRLINE, theme::TEXT_SECONDARY))
        .into(),
        SavePillState::Saving => container(
            row![
                dot(theme::DRIFT_AMBER_LIGHT),
                text("Saving…").size(11).color(theme::DRIFT_AMBER_LIGHT),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(|_| {
            theme::pill_badge(
                Color::from_rgb(0.24, 0.19, 0.09),
                theme::DRIFT_AMBER,
                theme::DRIFT_AMBER_LIGHT,
            )
        })
        .into(),
        SavePillState::Saved(ts) => container(
            row![
                dot(theme::LOCK_GREEN_LIGHT),
                text(format!("Saved {ts}"))
                    .size(11)
                    .font(Font::MONOSPACE)
                    .color(theme::LOCK_GREEN_LIGHT),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([3, 9])
        .style(|_| {
            theme::pill_badge(
                Color::from_rgb(0.11, 0.21, 0.16),
                theme::LOCK_GREEN,
                theme::LOCK_GREEN_LIGHT,
            )
        })
        .into(),
        SavePillState::Error(_) => button(
            row![
                dot(theme::DANGER_RED_LIGHT),
                text("Save error · Retry")
                    .size(11)
                    .color(theme::DANGER_RED_LIGHT),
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
                icons::plus(11.0, theme::TEXT_SECONDARY),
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
        .padding([5, 9])
        .width(Length::Fixed(148.0))
        .style(theme::pick_list_style)
        .menu_style(theme::pick_list_menu_style);

    let undo_btn = tooltip(
        button(icons::undo(
            14.0,
            if editor.history.can_undo() {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_MUTED
            },
        ))
        .padding([6, 8])
        .style(theme::btn_secondary)
        .on_press_maybe(editor.history.can_undo().then_some(Message::Undo)),
        container(text("Undo (Ctrl+Z)").size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let redo_btn = tooltip(
        button(icons::redo(
            14.0,
            if editor.history.can_redo() {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_MUTED
            },
        ))
        .padding([6, 8])
        .style(theme::btn_secondary)
        .on_press_maybe(editor.history.can_redo().then_some(Message::Redo)),
        container(text("Redo (Ctrl+Y)").size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let export_btn = tooltip(
        button(
            row![
                icons::export(13.0, theme::TEXT_PRIMARY),
                text("Export").size(11),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
        )
        .padding([6, 10])
        .style(theme::btn_secondary)
        .on_press(Message::ToggleExportModal(true)),
        container(text("Export as PDF, PNG, or SVG (Ctrl+E)").size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let save_copy_btn = tooltip(
        button(text("Save copy").size(11))
            .padding([6, 9])
            .style(theme::btn_secondary)
            .on_press(Message::SaveCopyDialog),
        container(text("Save portable .arch.json project file").size(11))
            .padding([4, 8])
            .style(theme::tooltip_box),
        tooltip::Position::Bottom,
    );

    let help_btn = tooltip(
        button(icons::help(15.0, theme::TEXT_PRIMARY))
            .padding([6, 8])
            .style(theme::btn_secondary)
            .on_press(Message::ToggleHelp(true)),
        container(text("Help & shortcuts (?)").size(11))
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
            export_btn,
            save_copy_btn,
            help_btn,
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    )
    .padding(Padding::from([7, 12]))
    .width(Length::Fill)
    .height(Length::Fixed(46.0))
    .style(theme::header_bar)
    .into()
}

pub fn view_tool_rail<'a>(active_tool: Tool) -> Element<'a, Message> {
    let tool_btn = |tool: Tool, shortcut: &'static str, tip: &'static str| -> Element<'a, Message> {
        let active = active_tool == tool;
        let col = if active { Color::WHITE } else { theme::TEXT_SECONDARY };
        let icon = match tool {
            Tool::Select => icons::select(18.0, col),
            Tool::Rect => icons::rect(18.0, col),
            Tool::Circle => icons::circle(18.0, col),
            Tool::Tri => icons::triangle(18.0, col),
            Tool::L => icons::l_shape(18.0, col),
        };
        let btn = button(
            column![
                icon,
                text(shortcut)
                    .size(9)
                    .font(Font::MONOSPACE)
                    .color(if active { Color::WHITE } else { theme::TEXT_MUTED }),
            ]
            .spacing(2)
            .align_x(alignment::Horizontal::Center),
        )
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(42.0))
        .padding([5, 4])
        .style(theme::btn_tool(active))
        .on_press(Message::SelectTool(tool));

        tooltip(
            btn,
            container(text(tip).size(11))
                .padding([5, 9])
                .style(theme::tooltip_box),
            tooltip::Position::Right,
        )
        .into()
    };

    container(
        column![
            tool_btn(Tool::Select, "V", "Select, move & resize rooms (V)"),
            container(space::horizontal())
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(1.0))
                .style(theme::hairline_divider),
            tool_btn(Tool::Rect, "R", "Draw rectangle — drag corner to corner (R)"),
            tool_btn(Tool::Circle, "C", "Draw circle — drag centre-out to radius (C)"),
            tool_btn(Tool::Tri, "T", "Draw right triangle — drag bounding box (T)"),
            tool_btn(Tool::L, "L", "Draw L-shaped room — drag bounding box (L)"),
            space::vertical(),
        ]
        .spacing(8)
        .align_x(alignment::Horizontal::Center),
    )
    .padding(Padding::from([12, 6]))
    .width(Length::Fixed(54.0))
    .height(Length::Fill)
    .style(theme::tool_rail)
    .into()
}

pub fn view_status_bar<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    ui: &'a HeaderUiState,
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
                .color(theme::TEXT_MUTED),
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
                .color(theme::TEXT_SECONDARY)
                .width(Length::Fixed(185.0)),
            container(space::vertical())
                .width(Length::Fixed(1.0))
                .height(Length::Fixed(16.0))
                .style(theme::hairline_divider),
            tooltip(
                checkbox(settings.snap)
                    .label("Snap")
                    .size(13)
                    .text_size(11)
                    .spacing(5)
                    .style(theme::checkbox_style)
                    .on_toggle(Message::ToggleSnap),
                container(text("Hold Alt during a drag to temporarily bypass snapping").size(11))
                    .padding([4, 8])
                    .style(theme::tooltip_box),
                tooltip::Position::Top,
            ),
            text("(Alt off)").size(10).color(theme::TEXT_MUTED),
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
            below_toggle,
            space::horizontal(),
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
                button(icons::fit(12.0, theme::TEXT_PRIMARY))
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
                .color(theme::TEXT_PRIMARY),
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

pub fn view_empty_floor_card<'a>() -> Element<'a, Message> {
    let shape_btn = |tool: Tool, label: &'static str| {
        let ic = match tool {
            Tool::Rect => icons::rect(15.0, theme::INK),
            Tool::Circle => icons::circle(15.0, theme::INK),
            Tool::Tri => icons::triangle(15.0, theme::INK),
            Tool::L => icons::l_shape(15.0, theme::INK),
            Tool::Select => icons::select(15.0, theme::INK),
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
            text("Pick a room shape and drag directly on the drafting paper to start.")
                .size(12)
                .color(theme::INK_MUTED),
            row![
                shape_btn(Tool::Rect, "Rectangle"),
                shape_btn(Tool::Circle, "Circle"),
                shape_btn(Tool::Tri, "Triangle"),
                shape_btn(Tool::L, "L-Room"),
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

pub fn view_help_modal<'a>() -> Element<'a, Message> {
    let section = |title: &'static str, body: &'static str| {
        column![
            text(title).size(12).color(theme::ACCENT_HOVER),
            text(body).size(12).color(theme::TEXT_SECONDARY),
        ]
        .spacing(4)
    };

    let shortcut = |keys: &'static str, desc: &'static str| {
        row![
            container(text(keys).size(11).font(Font::MONOSPACE).color(theme::TEXT_PRIMARY))
                .padding([2, 7])
                .style(theme::sub_surface)
                .width(Length::Fixed(128.0)),
            text(desc).size(12).color(theme::TEXT_SECONDARY),
        ]
        .spacing(12)
        .align_y(alignment::Vertical::Center)
    };

    let card = container(
        column![
            row![
                column![
                    text("Architect.io — Reference Guide").size(16).color(theme::TEXT_PRIMARY),
                    text("Precision drafting desk controls, area lock, and multi-floor model")
                        .size(11)
                        .color(theme::TEXT_MUTED),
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
                        "DRAWING ROOMS",
                        "Rectangle, Triangle, and L-Room drag out their bounding box (minimum 0.50 m sides; L-Room minimum 1.00 m × 1.00 m). Circle draws centre-out: drag start is the centre, drag distance is the radius."
                    ),
                    section(
                        "SIGNATURE FEATURE: FOOTPRINT AREA LOCK",
                        "Lock a room's total area in the inspector. Dragging one dimension (or editing Width/Height numerically) automatically compensates the other so area stays exact. Triangles slide their dragged vertex along the line parallel to the opposite edge. Circles have one degree of freedom so the radius handle is disabled while locked. If a compensating dimension hits the 0.50 m minimum clamp, it freezes and indicators turn amber until you drag back inside the lock."
                    ),
                    section(
                        "CAD SNAPPING & ALT OVERRIDE",
                        "Snapping prioritizes Vertex / Midpoint / Center > Alignment > Grid using an 8 px screen-space tolerance. Under area lock, snapping applies to the driven dimension first and then computes the exact compensator. Hold Alt during any drag to temporarily suppress snapping."
                    ),
                    section(
                        "MULTI-FLOOR SHARED FOOTPRINTS",
                        "A room is one shared footprint with per-floor presences: Room here (occupied, counted in floor area) or Opening to below (dashed outline, selectable and resizable, never counted in occupied area). Editing any presence updates every floor hosting it in one undoable step. Use Below in the status bar to ghost-trace the floor beneath."
                    ),
                    text("KEYBOARD & MOUSE SHORTCUTS")
                        .size(11)
                        .color(theme::ACCENT_HOVER),
                    column![
                        shortcut("V / R / C / T / L", "Select / Rectangle / Circle / Triangle / L-Room"),
                        shortcut("Ctrl + Click", "Add or toggle room in multi-selection"),
                        shortcut("Drag empty", "Marquee select (hold Ctrl to add)"),
                        shortcut("Double-click", "Rename room inline directly on the canvas"),
                        shortcut("Space + Drag", "Pan infinite canvas (or Middle-mouse drag)"),
                        shortcut("Mouse Wheel", "Zoom at cursor (5% – 800%)"),
                        shortcut("F", "Fit current floor to view (never zooms past 100%)"),
                        shortcut("Alt (hold)", "Suppress snapping during current drag"),
                        shortcut("Arrow / Shift", "Nudge selected room(s) by 0.10 m / 1.00 m"),
                        shortcut("Ctrl + A", "Select all rooms on current floor"),
                        shortcut("Ctrl + D", "Duplicate anchor room"),
                        shortcut("Delete / Backsp", "Remove selected presence(s) from this floor"),
                        shortcut("Ctrl+Z / Ctrl+Y", "Undo / Redo (auto-navigates to affected floor)"),
                        shortcut("Ctrl + E", "Export current floor or all floors (PDF / PNG / SVG)"),
                        shortcut("Escape", "Cancel drag mid-gesture, close popover, or clear selection"),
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

pub fn view_export_modal<'a>(
    editor: &'a EditorState,
    opts: &'a ExportOptions,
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

    // Format segmented buttons
    let mut format_row = row![].spacing(6);
    for &fmt in ExportFormat::ALL {
        let active = opts.format == fmt;
        format_row = format_row.push(
            button(
                text(fmt.label())
                    .size(12)
                    .color(if active { Color::WHITE } else { theme::TEXT_PRIMARY }),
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
        text("FORMAT").size(10).color(theme::TEXT_MUTED),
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

        body = body.push(text("FLOORS").size(10).color(theme::TEXT_MUTED));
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

    // Resolution selector for PNG
    if opts.format == ExportFormat::Png {
        body = body.push(text("RESOLUTION").size(10).color(theme::TEXT_MUTED));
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

    body = body.push(text("SHEET OPTIONS").size(10).color(theme::TEXT_MUTED));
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
            checkbox(opts.include_lock_badges)
                .label("Include area-lock badges on rooms")
                .size(14)
                .text_size(12)
                .spacing(7)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleExportLockBadges),
        ]
        .spacing(8),
    );

    // Output specification preview
    let spec_line = match (opts.format, opts.scope) {
        (ExportFormat::Pdf, ExportScope::CurrentFloor) => {
            format!("A4 Landscape · 1 page ({floor_name}) · Vector PDF 1.4")
        }
        (ExportFormat::Pdf, ExportScope::AllFloorsCombined) => {
            format!("A4 Landscape · {floor_count} pages (all floors) · Vector PDF 1.4")
        }
        (ExportFormat::Pdf, ExportScope::AllFloorsSeparate) => {
            format!("{floor_count} separate A4 Landscape PDF files saved to chosen folder")
        }
        (ExportFormat::Png, ExportScope::CurrentFloor) => {
            let (w, h, _) = opts.png_pixel_dimensions(1);
            format!("{w} × {h} px · Anti-aliased PNG · Floor: {floor_name}")
        }
        (ExportFormat::Png, ExportScope::AllFloorsCombined) => {
            let (w, h, _) = opts.png_pixel_dimensions(floor_count);
            format!("{w} × {h} px · Combined {floor_count}-floor board at unified scale")
        }
        (ExportFormat::Png, ExportScope::AllFloorsSeparate) => {
            let (w, h, _) = opts.png_pixel_dimensions(1);
            format!("{floor_count} separate PNG files ({w} × {h} px each) in chosen folder")
        }
        (ExportFormat::Svg, ExportScope::CurrentFloor) => {
            let (w, h) = opts.svg_logical_dimensions(1);
            format!("{w:.0} × {h:.0} viewBox · Vector SVG · Floor: {floor_name}")
        }
        (ExportFormat::Svg, ExportScope::AllFloorsCombined) => {
            let (w, h) = opts.svg_logical_dimensions(floor_count);
            format!("{w:.0} × {h:.0} viewBox · Combined {floor_count}-floor SVG at unified scale")
        }
        (ExportFormat::Svg, ExportScope::AllFloorsSeparate) => {
            format!("{floor_count} separate Vector SVG files saved to chosen folder")
        }
    };

    body = body.push(
        container(
            text(spec_line)
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_SECONDARY),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(theme::sub_surface),
    );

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
                    text("Export Floor Plan").size(16).color(theme::TEXT_PRIMARY),
                    text("Render architectural sheets as Vector PDF, PNG, or SVG")
                        .size(11)
                        .color(theme::TEXT_MUTED),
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
            body,
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            row![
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
                .on_press_maybe((!busy).then_some(Message::RunExportDialog)),
            ]
            .spacing(8)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(14),
    )
    .padding(20)
    .width(Length::Fixed(480.0))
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
                text(&toast.message).size(12).color(theme::TEXT_PRIMARY),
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
