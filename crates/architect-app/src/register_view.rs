//! Project Register home surface (INV5: app always opens on the project gallery).

use crate::icons;
use crate::messages::Message;
use crate::theme;
use crate::thumbnail::PlanThumbnail;
use architect_core::model::{now_ms, AppSettings, Project};
use architect_core::units::format_area;
use iced::alignment;
use iced::widget::{
    button, canvas, column, container, row, scrollable, space, text, text_input, Column,
};
use iced::{Element, Font, Length, Padding};

#[derive(Default)]
pub struct RegisterUiState {
    pub creating: bool,
    pub create_name: String,
    pub create_error: Option<String>,
    pub renaming_id: Option<String>,
    pub rename_buf: String,
    pub rename_error: Option<String>,
    pub confirming_delete_id: Option<String>,
}


pub fn view_register<'a>(
    projects: &'a [Project],
    settings: &'a AppSettings,
    ui: &'a RegisterUiState,
    storage_dir_display: &'a str,
) -> Element<'a, Message> {
    // Top bar
    let brand = row![
        icons::app_brand(30.0),
        column![
            text("Architect.io").size(16).color(theme::text_primary()),
            text("Precision floor-plan drafting desk")
                .size(11)
                .color(theme::text_muted()),
        ]
        .spacing(1),
    ]
    .spacing(10)
    .align_y(alignment::Vertical::Center);

    let count_label = if projects.len() == 1 {
        "1 project".to_string()
    } else {
        format!("{} projects", projects.len())
    };

    let header = container(
        row![
            brand,
            space::horizontal(),
            text(count_label)
                .size(12)
                .font(Font::MONOSPACE)
                .color(theme::text_secondary()),
            button(text("Import file…").size(12))
                .padding([7, 12])
                .style(theme::btn_secondary)
                .on_press(Message::ImportProjectDialog),
            button(
                row![
                    icons::plus(13.0, iced::Color::WHITE),
                    text("New project").size(12).color(iced::Color::WHITE),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center)
            )
            .padding([7, 14])
            .style(theme::btn_primary)
            .on_press(Message::ToggleCreateForm(true)),
            button(
                row![
                    icons::settings(14.0, theme::text_primary()),
                    text("Settings").size(12).color(theme::text_primary()),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center)
            )
            .padding([7, 11])
            .style(theme::btn_secondary)
            .on_press(Message::ToggleSettingsModal(true)),
        ]
        .spacing(12)
        .align_y(alignment::Vertical::Center),
    )
    .padding(Padding::from([14, 28]))
    .width(Length::Fill)
    .style(theme::header_bar);

    let mut body = Column::new().spacing(14).width(Length::Fill).max_width(980.0);

    // Inline create form
    if ui.creating {
        let has_err = ui.create_error.is_some();
        let mut form_col = column![
            text("NEW PROJECT")
                .size(10)
                .color(theme::text_muted()),
            row![
                text_input("e.g. Hillside Residence", &ui.create_name)
                    .id("register-new-name")
                    .on_input(Message::CreateNameChanged)
                    .on_submit(Message::SubmitCreateProject)
                    .padding([8, 10])
                    .size(13)
                    .style(theme::input_style(has_err))
                    .width(Length::Fill),
                button(text("Create project").size(12))
                    .padding([8, 14])
                    .style(theme::btn_primary)
                    .on_press(Message::SubmitCreateProject),
                button(text("Cancel").size(12))
                    .padding([8, 12])
                    .style(theme::btn_secondary)
                    .on_press(Message::ToggleCreateForm(false)),
            ]
            .spacing(8)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(8);

        if let Some(err) = &ui.create_error {
            form_col = form_col.push(text(err).size(12).color(theme::danger_text()));
        }

        body = body.push(
            container(form_col)
                .padding(16)
                .width(Length::Fill)
                .style(theme::card_surface),
        );
    }

    // Empty state or populated register rows
    if projects.is_empty() && !ui.creating {
        let empty = container(
            column![
                text("No floor plans yet").size(18).color(theme::text_primary()),
                text("Create a project to open the infinite drafting desk, or import a portable .arch.json project file.")
                    .size(13)
                    .color(theme::text_secondary()),
                row![
                    button(text("Create your first project").size(13))
                        .padding([9, 16])
                        .style(theme::btn_primary)
                        .on_press(Message::ToggleCreateForm(true)),
                    button(text("Restore demo projects").size(13))
                        .padding([9, 14])
                        .style(theme::btn_secondary)
                        .on_press(Message::ResetDemoProjects),
                ]
                .spacing(10),
            ]
            .spacing(12)
            .align_x(alignment::Horizontal::Center),
        )
        .padding(44)
        .width(Length::Fill)
        .center_x(Length::Fill)
        .style(theme::card_surface);

        body = body.push(empty);
    } else {
        for proj in projects {
            body = body.push(project_row(proj, settings, ui));
        }
    }

    // Footer with developer credits
    let footer = container(
        row![
            text(format!("Local-only storage: {storage_dir_display}"))
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::text_muted()),
            space::horizontal(),
            text("Developed by Angus Lee and Benjamin Watson")
                .size(11.5)
                .color(theme::text_secondary()),
            space::horizontal(),
            button(text("Reset demo projects").size(11).color(theme::text_secondary()))
                .padding([4, 8])
                .style(theme::btn_ghost)
                .on_press(Message::ResetDemoProjects),
        ]
        .align_y(alignment::Vertical::Center),
    )
    .padding(Padding::from([10, 28]))
    .width(Length::Fill)
    .style(theme::status_bar);

    let main_scroll = scrollable(
        container(body)
            .padding(Padding::from([24, 28]))
            .width(Length::Fill)
            .center_x(Length::Fill),
    )
    .height(Length::Fill);

    container(
        column![
            header,
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            main_scroll,
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            footer,
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(theme::deep_bg)
    .into()
}

fn project_row<'a>(
    proj: &'a Project,
    settings: &'a AppSettings,
    ui: &'a RegisterUiState,
) -> Element<'a, Message> {
    let stats = proj.project_stats();
    let is_renaming = ui.renaming_id.as_deref() == Some(proj.id.as_str());
    let is_confirming_delete = ui.confirming_delete_id.as_deref() == Some(proj.id.as_str());

    let thumb = container(
        canvas(PlanThumbnail { project: proj })
            .width(Length::Fixed(136.0))
            .height(Length::Fixed(86.0)),
    )
    .style(|_| container::Style {
        border: iced::Border {
            color: theme::border_hairline(),
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    });

    let floor_word = if stats.floor_count == 1 { "floor" } else { "floors" };
    let room_word = if stats.total_occupied_presences == 1 {
        "room"
    } else {
        "rooms"
    };
    let open_suffix = if stats.total_openings > 0 {
        format!(
            " · {} {}",
            stats.total_openings,
            if stats.total_openings == 1 { "opening" } else { "openings" }
        )
    } else {
        String::new()
    };
    let meta = format!(
        "{} {floor_word} · {} {room_word} · {}{open_suffix}",
        stats.floor_count,
        stats.total_occupied_presences,
        format_area(stats.total_occupied_area, settings.unit)
    );
    let rel_time = format_relative_time(proj.updated_at_ms);

    let title_block: Element<'a, Message> = if is_renaming {
        let mut col = column![
            row![
                text_input("Project name", &ui.rename_buf)
                    .id("register-row-rename")
                    .on_input(Message::RenameProjectRowChanged)
                    .on_submit(Message::CommitRenameProjectRow)
                    .padding([5, 8])
                    .size(14)
                    .style(theme::input_style(ui.rename_error.is_some()))
                    .width(Length::Fixed(280.0)),
                button(text("Save").size(12))
                    .padding([5, 10])
                    .style(theme::btn_primary)
                    .on_press(Message::CommitRenameProjectRow),
                button(text("Cancel").size(12))
                    .padding([5, 10])
                    .style(theme::btn_secondary)
                    .on_press(Message::CancelRenameProjectRow),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(4);
        if let Some(err) = &ui.rename_error {
            col = col.push(text(err).size(11).color(theme::danger_text()));
        }
        col.into()
    } else {
        column![
            button(text(&proj.name).size(16).color(theme::text_primary()))
                .padding([2, 0])
                .style(theme::btn_ghost)
                .on_press(Message::OpenProject(proj.id.clone())),
            text(meta)
                .size(12)
                .font(Font::MONOSPACE)
                .color(theme::text_secondary()),
            text(format!("Updated {rel_time}"))
                .size(11)
                .color(theme::text_muted()),
        ]
        .spacing(4)
        .into()
    };

    let actions: Element<'a, Message> = if is_confirming_delete {
        row![
            text(format!("Delete \"{}\"?", proj.name))
                .size(12)
                .color(theme::danger_text()),
            button(text("Delete").size(12))
                .padding([6, 12])
                .style(theme::btn_danger)
                .on_press(Message::ConfirmDeleteProject(proj.id.clone())),
            button(text("Cancel").size(12))
                .padding([6, 10])
                .style(theme::btn_secondary)
                .on_press(Message::CancelDeleteProject),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center)
        .into()
    } else {
        row![
            button(text("Open").size(12))
                .padding([7, 14])
                .style(theme::btn_primary)
                .on_press(Message::OpenProject(proj.id.clone())),
            button(icons::pencil(14.0, theme::text_secondary()))
                .padding(7)
                .style(theme::btn_secondary)
                .on_press(Message::StartRenameProjectRow(proj.id.clone())),
            button(icons::trash(14.0, theme::danger_text()))
                .padding(7)
                .style(theme::btn_secondary)
                .on_press(Message::AskDeleteProject(proj.id.clone())),
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center)
        .into()
    };

    container(
        row![
            thumb,
            container(title_block).width(Length::Fill),
            actions,
        ]
        .spacing(16)
        .align_y(alignment::Vertical::Center),
    )
    .padding(14)
    .width(Length::Fill)
    .style(theme::card_surface)
    .into()
}

fn format_relative_time(updated_ms: u64) -> String {
    let now = now_ms();
    if updated_ms == 0 || updated_ms >= now {
        return "just now".into();
    }
    let secs = (now - updated_ms) / 1000;
    if secs < 45 {
        "just now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}
