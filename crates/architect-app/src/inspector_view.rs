//! Right Inspector panel:
//! - No selection: Floor overview, Room list, User-defined Category manager (v10).
//! - Room(s) selected: Label, Category, Position & Size numeric fields, Fill colour
//!   palette & Custom HSV picker with WCAG hysteresis contrast check, Area Lock,
//!   Annotations, Floor-local Layer Order, Multi-Floor Presences (Option B) & Split Delete.

use crate::color_picker::{HueStrip, SvPad};
use crate::icons;
use crate::messages::{CategoryChoice, GeomFieldKey, Message};
use crate::theme::{self, hex_to_color};
use architect_core::color::{
    contrast_against_ink, is_low_contrast_against_ink, PRESET_SWATCHES,
};
use architect_core::editor::{EditorState, LayerAction, Tool};
use architect_core::model::{
    Annotation, AnnotationKind, AppSettings, ArrowEnd, FillSource, Footprint, PresenceRole,
    ShapeGeometry, ShapeKind, SymbolKind, ANNOTATION_SWATCHES,
};
use architect_core::units::{format_area, format_area_input, format_length_input};
use iced::alignment;
use iced::widget::{
    button, canvas, checkbox, column, container, mouse_area, pick_list, row, scrollable, space,
    text, text_input, toggler, tooltip, Column,
};
use iced::{Color, Element, Font, Length};
use std::collections::HashMap;

pub struct InspectorUiState {
    // Floor overview state
    pub confirming_delete_floor: bool,
    pub new_cat_name: String,
    pub renaming_cat_id: Option<String>,
    pub rename_cat_buf: String,
    pub color_popover_cat_id: Option<String>,
    pub cat_hex_buf: String,
    pub cat_hex_invalid: bool,

    // Selected room text buffers (synced when selection/revision/unit changes)
    pub label_buf: String,
    pub geom_bufs: HashMap<GeomFieldKey, String>,
    pub geom_invalid: HashMap<GeomFieldKey, bool>,
    pub area_target_buf: String,
    pub area_target_invalid: bool,

    // Fill colour popover & Custom HSV picker
    pub fill_popover_open: bool,
    pub custom_picker_open: bool,
    pub picker_h: f32,
    pub picker_s: f32,
    pub picker_v: f32,
    pub picker_hex_buf: String,
    pub picker_hex_invalid: bool,
    pub picker_r_buf: String,
    pub picker_g_buf: String,
    pub picker_b_buf: String,
    pub picker_rgb_invalid: [bool; 3],
    pub picker_low_contrast: bool,

    // Multi-floor picker & orphan confirm
    pub other_floors_open: bool,
    pub other_floor_checks: HashMap<String, bool>,
    pub other_floor_roles: HashMap<String, PresenceRole>,
    pub confirming_orphan_remove: bool,

    // Annotation inspector / tool buffers
    pub annot_hex_buf: String,
    pub annot_hex_invalid: bool,
    pub annot_text_buf: String,
    pub annot_sym_rot_buf: String,
    pub annot_sym_rot_invalid: bool,
}

impl Default for InspectorUiState {
    fn default() -> Self {
        Self {
            confirming_delete_floor: false,
            new_cat_name: String::new(),
            renaming_cat_id: None,
            rename_cat_buf: String::new(),
            color_popover_cat_id: None,
            cat_hex_buf: String::new(),
            cat_hex_invalid: false,
            label_buf: String::new(),
            geom_bufs: HashMap::new(),
            geom_invalid: HashMap::new(),
            area_target_buf: String::new(),
            area_target_invalid: false,
            fill_popover_open: false,
            custom_picker_open: false,
            picker_h: 200.0,
            picker_s: 0.25,
            picker_v: 0.85,
            picker_hex_buf: "#BCCFDD".into(),
            picker_hex_invalid: false,
            picker_r_buf: "188".into(),
            picker_g_buf: "207".into(),
            picker_b_buf: "221".into(),
            picker_rgb_invalid: [false; 3],
            picker_low_contrast: false,
            other_floors_open: false,
            other_floor_checks: HashMap::new(),
            other_floor_roles: HashMap::new(),
            confirming_orphan_remove: false,
            annot_hex_buf: "#DC2626".into(),
            annot_hex_invalid: false,
            annot_text_buf: String::new(),
            annot_sym_rot_buf: "0".into(),
            annot_sym_rot_invalid: false,
        }
    }
}

fn format_deg_input(rad: f64) -> String {
    let mut deg = rad.to_degrees().rem_euclid(360.0);
    if deg.abs() < 0.05 || (360.0 - deg).abs() < 0.05 {
        deg = 0.0;
    }
    if (deg - deg.round()).abs() < 0.05 {
        format!("{:.0}", deg.round())
    } else {
        format!("{deg:.1}")
    }
}

impl InspectorUiState {
    pub fn sync_from_anchor(&mut self, editor: &EditorState, settings: &AppSettings) {
        self.geom_bufs.clear();
        self.geom_invalid.clear();
        self.area_target_invalid = false;
        self.confirming_orphan_remove = false;
        self.annot_hex_invalid = false;
        self.annot_sym_rot_invalid = false;

        if let Some(an) = editor.selected_annotation() {
            self.annot_hex_buf = an.color.clone();
            match &an.kind {
                AnnotationKind::Text { content, .. } => {
                    self.annot_text_buf = content.clone();
                }
                AnnotationKind::Symbol { rotation, .. } => {
                    self.annot_sym_rot_buf = format_deg_input(*rotation);
                }
                _ => {}
            }
        } else if editor.tool == Tool::AnnotHighlighter {
            self.annot_hex_buf = editor.annot_config.highlighter_color.clone();
        } else if editor.tool.is_annotation() {
            self.annot_hex_buf = editor.annot_config.color.clone();
        }

        let Some(fp) = editor.anchor_footprint() else {
            self.label_buf.clear();
            self.area_target_buf.clear();
            self.fill_popover_open = false;
            self.custom_picker_open = false;
            self.other_floors_open = false;
            return;
        };

        self.label_buf = fp.label.clone();
        self.area_target_buf = format_area_input(
            fp.area_target.unwrap_or_else(|| fp.geometry.area()),
            settings.unit,
        );

        let u = settings.unit;
        match &fp.geometry {
            ShapeGeometry::Rect {
                x,
                y,
                w,
                h,
                rotation,
            } => {
                self.geom_bufs.insert(GeomFieldKey::RectX, format_length_input(*x, u));
                self.geom_bufs.insert(GeomFieldKey::RectY, format_length_input(*y, u));
                self.geom_bufs.insert(GeomFieldKey::RectW, format_length_input(*w, u));
                self.geom_bufs.insert(GeomFieldKey::RectH, format_length_input(*h, u));
                self.geom_bufs
                    .insert(GeomFieldKey::RotationDeg, format_deg_input(*rotation));
            }
            ShapeGeometry::Circle { cx, cy, r } => {
                self.geom_bufs.insert(GeomFieldKey::CircleCx, format_length_input(*cx, u));
                self.geom_bufs.insert(GeomFieldKey::CircleCy, format_length_input(*cy, u));
                self.geom_bufs.insert(GeomFieldKey::CircleR, format_length_input(*r, u));
            }
            ShapeGeometry::Tri { v } => {
                for (i, pt) in v.iter().enumerate() {
                    self.geom_bufs.insert(GeomFieldKey::TriX(i), format_length_input(pt.x, u));
                    self.geom_bufs.insert(GeomFieldKey::TriY(i), format_length_input(pt.y, u));
                }
            }
            ShapeGeometry::L {
                x,
                y,
                w,
                h,
                leg_w,
                leg_h,
                rotation,
            } => {
                self.geom_bufs.insert(GeomFieldKey::LX, format_length_input(*x, u));
                self.geom_bufs.insert(GeomFieldKey::LY, format_length_input(*y, u));
                self.geom_bufs.insert(GeomFieldKey::LW, format_length_input(*w, u));
                self.geom_bufs.insert(GeomFieldKey::LH, format_length_input(*h, u));
                self.geom_bufs.insert(GeomFieldKey::LLegW, format_length_input(*leg_w, u));
                self.geom_bufs.insert(GeomFieldKey::LLegH, format_length_input(*leg_h, u));
                self.geom_bufs
                    .insert(GeomFieldKey::RotationDeg, format_deg_input(*rotation));
            }
            ShapeGeometry::Poly { .. } => {}
        }
    }

    pub fn close_transient_popovers(&mut self) {
        self.fill_popover_open = false;
        self.custom_picker_open = false;
        self.color_popover_cat_id = None;
        self.other_floors_open = false;
        self.confirming_delete_floor = false;
        self.confirming_orphan_remove = false;
        self.renaming_cat_id = None;
    }
}

pub fn view_inspector<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    ui: &'a InspectorUiState,
) -> Element<'a, Message> {
    let inner: Element<'a, Message> = if let Some(an) = editor.selected_annotation() {
        view_annotation_inspector(editor, ui, Some(an))
    } else if editor.tool.is_annotation() {
        view_annotation_inspector(editor, ui, None)
    } else if let Some(anchor_fp) = editor.anchor_footprint() {
        view_room_inspector(editor, settings, ui, anchor_fp)
    } else {
        view_floor_inspector(editor, settings, ui)
    };

    container(scrollable(container(inner).padding(14).width(Length::Fill)).height(Length::Fill))
        .width(Length::Fixed(304.0))
        .height(Length::Fill)
        .style(theme::inspector_panel)
        .into()
}

// -----------------------------------------------------------------------------
// No-Selection Floor Inspector + Room List + User-Defined Category Manager
// -----------------------------------------------------------------------------

fn view_floor_inspector<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    ui: &'a InspectorUiState,
) -> Element<'a, Message> {
    let Some(floor) = editor.active_floor() else {
        return text("No floor").into();
    };
    let stats = editor.project.floor_stats(&floor.id);
    let proj_stats = editor.project.project_stats();
    let can_delete_floor = editor.project.floors.len() > 1;

    // Floor Header + Actions
    let floor_header = row![
        column![
            text("FLOOR").size(10).color(theme::TEXT_MUTED),
            text(&floor.name).size(15).color(theme::TEXT_PRIMARY),
        ]
        .spacing(2),
        space::horizontal(),
        tooltip(
            button(icons::pencil(13.0, theme::TEXT_SECONDARY))
                .padding(6)
                .style(theme::btn_secondary)
                .on_press(Message::StartRenameFloor(floor.id.clone())),
            container(text("Rename floor").size(11))
                .padding([4, 8])
                .style(theme::tooltip_box),
            tooltip::Position::Bottom,
        ),
        tooltip(
            button(icons::trash(
                13.0,
                if can_delete_floor {
                    theme::DANGER_RED_LIGHT
                } else {
                    theme::TEXT_MUTED
                },
            ))
            .padding(6)
            .style(theme::btn_secondary)
            .on_press_maybe(can_delete_floor.then_some(Message::AskDeleteFloor)),
            container(
                text(if can_delete_floor {
                    "Delete floor"
                } else {
                    "Cannot delete the only floor"
                })
                .size(11),
            )
            .padding([4, 8])
            .style(theme::tooltip_box),
            tooltip::Position::Bottom,
        ),
    ]
    .spacing(6)
    .align_y(alignment::Vertical::Center);

    let mut col = Column::new().spacing(12).width(Length::Fill);
    col = col.push(floor_header);

    if ui.confirming_delete_floor {
        col = col.push(
            container(
                column![
                    text(format!("Delete \"{}\" and its floor presences?", floor.name))
                        .size(12)
                        .color(theme::DANGER_RED_LIGHT),
                    row![
                        button(text("Delete floor").size(11))
                            .padding([5, 10])
                            .style(theme::btn_danger)
                            .on_press(Message::ConfirmDeleteFloor),
                        button(text("Cancel").size(11))
                            .padding([5, 10])
                            .style(theme::btn_secondary)
                            .on_press(Message::CancelDeleteFloor),
                    ]
                    .spacing(6),
                ]
                .spacing(8),
            )
            .padding(10)
            .width(Length::Fill)
            .style(theme::sub_surface),
        );
    }

    // Floor footprint accounting card (occupied-only + explicit openings + unique vs occupied)
    let mut summary_col = column![
        row![
            text("Occupied rooms").size(11).color(theme::TEXT_SECONDARY),
            space::horizontal(),
            text(stats.occupied_count.to_string())
                .size(12)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_PRIMARY),
        ],
        row![
            text("Floor occupied area").size(11).color(theme::TEXT_SECONDARY),
            space::horizontal(),
            text(format_area(stats.occupied_area, settings.unit))
                .size(12)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_PRIMARY),
        ],
    ]
    .spacing(4);

    if stats.opening_count > 0 {
        summary_col = summary_col.push(
            text(format!(
                "{} {} not counted in occupied area",
                stats.opening_count,
                if stats.opening_count == 1 { "opening" } else { "openings" }
            ))
            .size(11)
            .color(theme::TEXT_MUTED),
        );
    }

    if editor.project.floors.len() > 1 {
        summary_col = summary_col.push(
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
        );
        summary_col = summary_col.push(row![
            text("Project occupied sum").size(10).color(theme::TEXT_MUTED),
            space::horizontal(),
            text(format_area(proj_stats.total_occupied_area, settings.unit))
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_SECONDARY),
        ]);
        summary_col = summary_col.push(row![
            text("Unique footprints").size(10).color(theme::TEXT_MUTED),
            space::horizontal(),
            text(format_area(proj_stats.unique_footprint_area, settings.unit))
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_SECONDARY),
        ]);
    }

    col = col.push(
        container(summary_col)
            .padding(10)
            .width(Length::Fill)
            .style(theme::sub_surface),
    );

    // Room list (front-to-back or back-to-front; list top-most first so obscured rooms are reachable!)
    col = col.push(section_heading("ROOMS ON FLOOR"));
    if floor.rooms.is_empty() {
        col = col.push(
            text("No rooms yet. Use the tool rail (R / C / T / L) to draw.")
                .size(12)
                .color(theme::TEXT_MUTED),
        );
    } else {
        let mut list = Column::new().spacing(3).width(Length::Fill);
        // Display topmost layer first so stacking matches visual occlusion.
        for pr in floor.rooms.iter().rev() {
            let Some(fp) = editor.project.footprint(&pr.fp_id) else {
                continue;
            };
            let selected = editor.is_presence_selected(&pr.id);
            let hovered = editor.hovered_presence_id.as_deref() == Some(pr.id.as_str());
            let glyph = match fp.geometry.kind() {
                ShapeKind::Rect => "□",
                ShapeKind::Circle => "○",
                ShapeKind::Tri => "△",
                ShapeKind::L => "┗",
                ShapeKind::Poly => "⬠",
            };
            let fill_dot = match pr.role {
                PresenceRole::OpenToBelow => hollow_swatch_dot(),
                PresenceRole::Occupied => match editor.project.effective_fill(fp) {
                    FillSource::Paper => hollow_swatch_dot(),
                    src => solid_swatch_dot(hex_to_color(src.hex())),
                },
            };
            let right_meta: Element<'a, Message> = match pr.role {
                PresenceRole::Occupied => text(format_area(fp.geometry.area(), settings.unit))
                    .size(11)
                    .font(Font::MONOSPACE)
                    .color(theme::TEXT_SECONDARY)
                    .into(),
                PresenceRole::OpenToBelow => text("not counted")
                    .size(10)
                    .font(Font::MONOSPACE)
                    .color(theme::TEXT_MUTED)
                    .into(),
            };

            let mut label_row = row![
                text(glyph).size(12).color(theme::TEXT_MUTED),
                fill_dot,
                text(&fp.label).size(12).color(theme::TEXT_PRIMARY),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center);

            if pr.role == PresenceRole::OpenToBelow {
                label_row = label_row.push(
                    container(text("opening").size(9).color(theme::TEXT_SECONDARY))
                        .padding([1, 5])
                        .style(|_| {
                            theme::pill_badge(
                                theme::BG_DEEP,
                                theme::BORDER_HAIRLINE,
                                theme::TEXT_SECONDARY,
                            )
                        }),
                );
            }

            let btn = button(
                row![label_row, space::horizontal(), right_meta]
                    .spacing(6)
                    .align_y(alignment::Vertical::Center),
            )
            .padding([6, 8])
            .width(Length::Fill)
            .style(theme::btn_room_row(selected, hovered))
            .on_press(Message::InspectorRoomClick {
                presence_id: pr.id.clone(),
            });

            list = list.push(
                mouse_area(btn)
                    .on_enter(Message::InspectorRoomHover(Some(pr.id.clone())))
                    .on_exit(Message::InspectorRoomHover(None)),
            );
        }
        col = col.push(list);
    }

    // Divider
    col = col.push(
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
    );

    // User-Defined Category Manager (v10)
    col = col.push(section_heading("CATEGORIES"));
    let cat_stats = editor.project.category_stats_on_floor(&floor.id);
    let mut cat_list = Column::new().spacing(6).width(Length::Fill);

    for cat in &editor.project.categories {
        let (cnt, area) = cat_stats.get(&cat.id).copied().unwrap_or((0, 0.0));
        let is_renaming = ui.renaming_cat_id.as_deref() == Some(cat.id.as_str());
        let is_color_open = ui.color_popover_cat_id.as_deref() == Some(cat.id.as_str());

        let chip_col = cat
            .hex
            .as_deref()
            .map(hex_to_color)
            .unwrap_or(theme::BG_DEEP);
        let swatch_btn = tooltip(
            button(space::horizontal())
                .width(Length::Fixed(18.0))
                .height(Length::Fixed(18.0))
                .style(theme::btn_swatch(chip_col, is_color_open, cat.hex.is_none()))
                .on_press(Message::ToggleCategoryColorPopover(cat.id.clone())),
            container(
                text(cat.hex.as_deref().unwrap_or("No colour · click to edit")).size(11),
            )
            .padding([4, 8])
            .style(theme::tooltip_box),
            tooltip::Position::Top,
        );

        let name_el: Element<'a, Message> = if is_renaming {
            row![
                text_input("Category", &ui.rename_cat_buf)
                    .id("cat-rename-input")
                    .on_input(Message::RenameCategoryChanged)
                    .on_submit(Message::CommitRenameCategory)
                    .padding([3, 6])
                    .size(12)
                    .width(Length::Fill)
                    .style(theme::input_style(ui.rename_cat_buf.trim().is_empty())),
                button(text("×").size(10))
                    .padding([2, 5])
                    .style(theme::btn_ghost)
                    .on_press(Message::CancelRenameCategory),
            ]
            .spacing(3)
            .align_y(alignment::Vertical::Center)
            .width(Length::Fill)
            .into()
        } else {
            button(text(&cat.name).size(12).color(theme::TEXT_PRIMARY))
                .padding([2, 4])
                .width(Length::Fill)
                .style(theme::btn_ghost)
                .on_press(Message::StartRenameCategory(cat.id.clone()))
                .into()
        };

        let stat_str = if cnt > 0 {
            format!("{cnt} · {}", format_area(area, settings.unit))
        } else {
            "0".into()
        };

        let row_line = row![
            swatch_btn,
            name_el,
            text(stat_str)
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_MUTED),
            button(text("×").size(12))
                .padding([2, 6])
                .style(theme::btn_ghost)
                .on_press(Message::DeleteCategory(cat.id.clone())),
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center);

        cat_list = cat_list.push(row_line);

        if is_color_open {
            let mut swatches = row![
                button(text("None").size(10).color(theme::TEXT_PRIMARY))
                    .padding([4, 7])
                    .style(theme::btn_secondary)
                    .on_press(Message::SetCategoryColor(cat.id.clone(), None)),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center);

            for &(name, hex) in PRESET_SWATCHES {
                let active = cat.hex.as_deref() == Some(hex);
                swatches = swatches.push(tooltip(
                    button(space::horizontal())
                        .width(Length::Fixed(20.0))
                        .height(Length::Fixed(20.0))
                        .style(theme::btn_swatch(hex_to_color(hex), active, false))
                        .on_press(Message::SetCategoryColor(
                            cat.id.clone(),
                            Some(hex.to_string()),
                        )),
                    container(text(format!("{name} {hex}")).size(10))
                        .padding([3, 7])
                        .style(theme::tooltip_box),
                    tooltip::Position::Top,
                ));
            }

            let hex_row = row![
                text_input("#RRGGBB", &ui.cat_hex_buf)
                    .on_input(Message::CategoryHexChanged)
                    .on_submit(Message::CommitCategoryHex(cat.id.clone()))
                    .padding([4, 7])
                    .size(11)
                    .font(Font::MONOSPACE)
                    .width(Length::Fill)
                    .style(theme::input_style(ui.cat_hex_invalid)),
                button(text("Apply").size(11))
                    .padding([4, 9])
                    .style(theme::btn_primary)
                    .on_press(Message::CommitCategoryHex(cat.id.clone())),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center);

            cat_list = cat_list.push(
                container(column![swatches, hex_row].spacing(7))
                    .padding(8)
                    .width(Length::Fill)
                    .style(theme::sub_surface),
            );
        }
    }

    // Add category row
    cat_list = cat_list.push(
        row![
            text_input("New category…", &ui.new_cat_name)
                .on_input(Message::NewCategoryNameChanged)
                .on_submit(Message::AddCategory)
                .padding([5, 8])
                .size(12)
                .width(Length::Fill)
                .style(theme::input_style(false)),
            button(text("Add").size(11))
                .padding([5, 10])
                .style(theme::btn_secondary)
                .on_press(Message::AddCategory),
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center),
    );

    col = col.push(cat_list);

    col = col.push(
        text("Tip: Ctrl+click rooms for multi-select, or press ? for all shortcuts.")
            .size(11)
            .color(theme::TEXT_MUTED),
    );

    col.into()
}

// -----------------------------------------------------------------------------
// Room Selected Inspector (Single & Multi-Selection)
// -----------------------------------------------------------------------------

fn view_room_inspector<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    ui: &'a InspectorUiState,
    fp: &'a Footprint,
) -> Element<'a, Message> {
    let mut col = Column::new().spacing(12).width(Length::Fill);

    // Multi-selection banner
    if editor.selection.len() > 1 {
        col = col.push(
            container(
                column![
                    text(format!("{} rooms selected", editor.selection.len()))
                        .size(12)
                        .color(iced::Color::WHITE),
                    text("Fill, category, layer order & delete apply to all selected rooms. Size fields edit the anchor.")
                        .size(10)
                        .color(theme::TEXT_PRIMARY),
                ]
                .spacing(3),
            )
            .padding(9)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::ACCENT_SOFT)),
                border: iced::Border {
                    color: theme::ACCENT,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    // Header: Shape badge + dim summary
    col = col.push(
        row![
            container(
                text(fp.geometry.kind().display_name())
                    .size(10)
                    .color(theme::TEXT_PRIMARY)
            )
            .padding([2, 7])
            .style(theme::sub_surface),
            space::horizontal(),
            text({
                let dims = fp.geometry.dims_readout(settings.unit);
                if dims.is_empty() {
                    format_area(fp.geometry.area(), settings.unit)
                } else {
                    dims
                }
            })
            .size(11)
            .font(Font::MONOSPACE)
            .color(theme::TEXT_SECONDARY),
        ]
        .align_y(alignment::Vertical::Center),
    );

    // Label input
    col = col.push(
        column![
            section_heading("LABEL"),
            row![
                text_input("Room label", &ui.label_buf)
                    .on_input(Message::RoomLabelChanged)
                    .on_submit(Message::CommitRoomLabel)
                    .padding([6, 8])
                    .size(13)
                    .width(Length::Fill)
                    .style(theme::input_style(false)),
                button(text("Set").size(11))
                    .padding([6, 9])
                    .style(theme::btn_secondary)
                    .on_press(Message::CommitRoomLabel),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(5),
    );

    // Category selector (applies to entire selection)
    let mut cat_options = vec![CategoryChoice {
        id: None,
        name: "No category".into(),
    }];
    for c in &editor.project.categories {
        cat_options.push(CategoryChoice {
            id: Some(c.id.clone()),
            name: c.name.clone(),
        });
    }
    let selected_cat = cat_options
        .iter()
        .find(|o| o.id == fp.category_id)
        .cloned()
        .unwrap_or_else(|| CategoryChoice {
            id: None,
            name: "No category".into(),
        });

    col = col.push(
        column![
            section_heading(if editor.selection.len() > 1 {
                "CATEGORY (ALL SELECTED)"
            } else {
                "CATEGORY"
            }),
            pick_list(cat_options, Some(selected_cat), Message::AssignCategory)
                .text_size(12)
                .padding([6, 9])
                .width(Length::Fill)
                .style(theme::pick_list_style)
                .menu_style(theme::pick_list_menu_style),
        ]
        .spacing(5),
    );

    // Position & Size numeric fields
    col = col.push(view_geometry_fields(editor, fp, settings, ui));

    // Fill Colour section (row + palette popover + custom HSV picker)
    col = col.push(view_fill_section(editor, ui, fp));

    // Footprint Area Lock section
    col = col.push(view_area_lock_section(editor, settings, ui, fp));

    // Annotations toggles (Label, Dims, and Area independently toggleable)
    let has_dims_readout = !matches!(fp.geometry, ShapeGeometry::Poly { .. });
    let mut annot_checks = Column::new().spacing(6).push(
        checkbox(fp.show_label)
            .label("Show label")
            .size(14)
            .text_size(12)
            .spacing(6)
            .style(theme::checkbox_style)
            .on_toggle(Message::ToggleRoomShowLabel),
    );
    if has_dims_readout {
        annot_checks = annot_checks.push(
            checkbox(fp.show_dims)
                .label("Show dimensions")
                .size(14)
                .text_size(12)
                .spacing(6)
                .style(theme::checkbox_style)
                .on_toggle(Message::ToggleRoomShowDims),
        );
    }
    annot_checks = annot_checks.push(
        checkbox(fp.show_area)
            .label("Show area")
            .size(14)
            .text_size(12)
            .spacing(6)
            .style(theme::checkbox_style)
            .on_toggle(Message::ToggleRoomShowArea),
    );
    col = col.push(
        column![section_heading("ANNOTATIONS"), annot_checks].spacing(6),
    );

    // Floor-local Layer Order controls (`desktop-presence-ordering.md`)
    col = col.push(
        column![
            row![
                icons::layers(12.0, theme::TEXT_MUTED),
                section_heading("LAYER ORDER (THIS FLOOR)"),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
            row![
                button(text("Back").size(11))
                    .padding([5, 6])
                    .width(Length::Fill)
                    .style(theme::btn_secondary)
                    .on_press(Message::ReorderLayer(LayerAction::SendToBack)),
                button(text("Down").size(11))
                    .padding([5, 6])
                    .width(Length::Fill)
                    .style(theme::btn_secondary)
                    .on_press(Message::ReorderLayer(LayerAction::SendBackward)),
                button(text("Up").size(11))
                    .padding([5, 6])
                    .width(Length::Fill)
                    .style(theme::btn_secondary)
                    .on_press(Message::ReorderLayer(LayerAction::BringForward)),
                button(text("Front").size(11))
                    .padding([5, 6])
                    .width(Length::Fill)
                    .style(theme::btn_secondary)
                    .on_press(Message::ReorderLayer(LayerAction::BringToFront)),
            ]
            .spacing(4),
        ]
        .spacing(6),
    );

    // Multi-Floor Presences (Option B) + Duplicate + Split Delete
    col = col.push(view_floors_section(editor, ui, fp));

    col.into()
}

fn view_geometry_fields<'a>(
    editor: &'a EditorState,
    fp: &'a Footprint,
    settings: &'a AppSettings,
    ui: &'a InspectorUiState,
) -> Element<'a, Message> {
    let unit_hint = settings.unit.short_label();
    let num_field = |label: &'static str, key: GeomFieldKey, disabled: bool| -> Element<'a, Message> {
        let val = ui.geom_bufs.get(&key).map(String::as_str).unwrap_or("");
        let invalid = ui.geom_invalid.get(&key).copied().unwrap_or(false);
        let mut ti = text_input("", val)
            .padding([5, 7])
            .size(12)
            .font(Font::MONOSPACE)
            .style(theme::input_style(invalid));
        if !disabled {
            ti = ti
                .on_input(move |s| Message::GeomFieldChanged(key, s))
                .on_submit(Message::CommitGeomField(key));
        }
        column![
            text(label).size(10).color(theme::TEXT_MUTED),
            ti,
        ]
        .spacing(3)
        .width(Length::Fill)
        .into()
    };

    let mut sec = column![
        row![
            section_heading("POSITION & SIZE"),
            space::horizontal(),
            text(format!("Enter to apply ({unit_hint})"))
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_MUTED),
        ]
        .align_y(alignment::Vertical::Center),
    ]
    .spacing(6);

    match &fp.geometry {
        ShapeGeometry::Rect { .. } => {
            sec = sec.push(
                row![
                    num_field("X", GeomFieldKey::RectX, false),
                    num_field("Y", GeomFieldKey::RectY, false),
                ]
                .spacing(6),
            );
            sec = sec.push(
                row![
                    num_field("Width", GeomFieldKey::RectW, false),
                    num_field("Height", GeomFieldKey::RectH, false),
                ]
                .spacing(6),
            );
            sec = sec.push(num_field("Rotation (°)", GeomFieldKey::RotationDeg, false));
        }
        ShapeGeometry::Circle { .. } => {
            sec = sec.push(
                row![
                    num_field("Center X", GeomFieldKey::CircleCx, false),
                    num_field("Center Y", GeomFieldKey::CircleCy, false),
                ]
                .spacing(6),
            );
            let r_widget = num_field("Radius", GeomFieldKey::CircleR, fp.area_lock);
            if fp.area_lock {
                sec = sec.push(tooltip(
                    r_widget,
                    container(text("Unlock area or edit Locked target area to resize circle").size(11))
                        .padding([4, 8])
                        .style(theme::tooltip_box),
                    tooltip::Position::Top,
                ));
            } else {
                sec = sec.push(r_widget);
            }
        }
        ShapeGeometry::Tri { .. } => {
            for idx in 0..3 {
                sec = sec.push(
                    row![
                        num_field(
                            match idx {
                                0 => "V1 X",
                                1 => "V2 X",
                                _ => "V3 X",
                            },
                            GeomFieldKey::TriX(idx),
                            false
                        ),
                        num_field(
                            match idx {
                                0 => "V1 Y",
                                1 => "V2 Y",
                                _ => "V3 Y",
                            },
                            GeomFieldKey::TriY(idx),
                            false
                        ),
                    ]
                    .spacing(6),
                );
            }
        }
        ShapeGeometry::L { .. } => {
            sec = sec.push(
                row![
                    num_field("X", GeomFieldKey::LX, false),
                    num_field("Y", GeomFieldKey::LY, false),
                ]
                .spacing(6),
            );
            sec = sec.push(
                row![
                    num_field("Outer width", GeomFieldKey::LW, false),
                    num_field("Outer height", GeomFieldKey::LH, false),
                ]
                .spacing(6),
            );
            sec = sec.push(
                row![
                    num_field("Left arm", GeomFieldKey::LLegW, false),
                    num_field("Bottom arm", GeomFieldKey::LLegH, false),
                ]
                .spacing(6),
            );
            sec = sec.push(num_field("Rotation (°)", GeomFieldKey::RotationDeg, false));
        }
        ShapeGeometry::Poly { .. } => {
            let editing = editor.is_editing_poly(&fp.id);
            sec = sec.push(
                container(
                    column![
                        text("Free-draw boundary")
                            .size(11)
                            .font(Font::MONOSPACE)
                            .color(theme::TEXT_SECONDARY),
                        text("Double-click room on canvas to drag vertices, or right-click edges/vertices to add or remove points.")
                            .size(10)
                            .color(theme::TEXT_MUTED),
                        button(
                            text(if editing {
                                "Done editing vertices (Esc)"
                            } else {
                                "Edit vertices"
                            })
                            .size(11),
                        )
                        .padding([6, 10])
                        .width(Length::Fill)
                        .style(if editing {
                            theme::btn_primary
                        } else {
                            theme::btn_secondary
                        })
                        .on_press(if editing {
                            Message::ExitPolyVertexEdit
                        } else {
                            Message::EnterPolyVertexEdit
                        }),
                    ]
                    .spacing(7),
                )
                .padding(9)
                .width(Length::Fill)
                .style(theme::sub_surface),
            );
        }
    }

    sec.into()
}

fn view_fill_section<'a>(
    editor: &'a EditorState,
    ui: &'a InspectorUiState,
    fp: &'a Footprint,
) -> Element<'a, Message> {
    let source = editor.project.effective_fill(fp);
    let eff_hex = source.hex();
    let low_contrast = is_low_contrast_against_ink(eff_hex);

    let mut sec = column![section_heading(if editor.selection.len() > 1 {
        "FILL COLOUR (ALL SELECTED)"
    } else {
        "FILL COLOUR"
    })]
    .spacing(6);

    // Summary row button
    let mut row_content = row![
        solid_swatch_dot(hex_to_color(eff_hex)),
        text(source.description())
            .size(12)
            .color(theme::TEXT_PRIMARY),
        space::horizontal(),
    ]
    .spacing(8)
    .align_y(alignment::Vertical::Center);

    if low_contrast {
        row_content = row_content.push(
            container(text("!").size(10).color(theme::DRIFT_AMBER_LIGHT))
                .padding([1, 5])
                .style(|_| {
                    theme::pill_badge(
                        Color::from_rgb(0.27, 0.20, 0.08),
                        theme::DRIFT_AMBER,
                        theme::DRIFT_AMBER_LIGHT,
                    )
                }),
        );
    }
    row_content = row_content.push(
        text(if ui.fill_popover_open { "▴" } else { "▾" })
            .size(11)
            .color(theme::TEXT_MUTED),
    );

    sec = sec.push(
        button(row_content)
            .padding([7, 10])
            .width(Length::Fill)
            .style(theme::btn_secondary)
            .on_press(Message::ToggleFillPopover),
    );

    if low_contrast && !ui.custom_picker_open {
        sec = sec.push(
            text(format!(
                "Low contrast ({:.1}:1 vs ink) — labels may be harder to read",
                contrast_against_ink(eff_hex)
            ))
            .size(10)
            .color(theme::DRIFT_AMBER_LIGHT),
        );
    }

    // In-flow Palette Popover
    if ui.fill_popover_open && !ui.custom_picker_open {
        let mut pop = Column::new().spacing(8).width(Length::Fill);

        // Paper / Inherit + 5 named pastels
        let mut preset_row = row![
            tooltip(
                button(text("Paper").size(10).color(theme::INK))
                    .padding([4, 7])
                    .style(theme::btn_swatch(theme::PAPER, fp.fill.is_none(), false))
                    .on_press(Message::ApplyFillSwatch(None)),
                container(text("Clear custom fill (inherit category or paper)").size(10))
                    .padding([3, 7])
                    .style(theme::tooltip_box),
                tooltip::Position::Top,
            ),
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center);

        for &(name, hex) in PRESET_SWATCHES {
            let active = fp.fill.as_deref() == Some(hex);
            preset_row = preset_row.push(tooltip(
                button(space::horizontal())
                    .width(Length::Fixed(24.0))
                    .height(Length::Fixed(22.0))
                    .style(theme::btn_swatch(hex_to_color(hex), active, false))
                    .on_press(Message::ApplyFillSwatch(Some(hex.to_string()))),
                container(text(format!("{name} · {hex}")).size(10))
                    .padding([3, 7])
                    .style(theme::tooltip_box),
                tooltip::Position::Top,
            ));
        }
        pop = pop.push(preset_row);

        // Project saved palette (with × remove buttons)
        if !editor.project.palette.is_empty() {
            pop = pop.push(text("PROJECT PALETTE").size(9).color(theme::TEXT_MUTED));
            let mut pal_row = row![].spacing(6).align_y(alignment::Vertical::Center);
            for hex in &editor.project.palette {
                let active = fp.fill.as_deref() == Some(hex.as_str());
                pal_row = pal_row.push(
                    row![
                        button(space::horizontal())
                            .width(Length::Fixed(20.0))
                            .height(Length::Fixed(20.0))
                            .style(theme::btn_swatch(hex_to_color(hex), active, false))
                            .on_press(Message::ApplyFillSwatch(Some(hex.clone()))),
                        button(text("×").size(10))
                            .padding([1, 3])
                            .style(theme::btn_ghost)
                            .on_press(Message::RemoveSavedPaletteColor(hex.clone())),
                    ]
                    .spacing(1)
                    .align_y(alignment::Vertical::Center),
                );
            }
            pop = pop.push(
                scrollable(pal_row).direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(2).scroller_width(2),
                )),
            );
        }

        // Recents row
        if !editor.project.recents.is_empty() {
            pop = pop.push(text("RECENT").size(9).color(theme::TEXT_MUTED));
            let mut rec_row = row![].spacing(6);
            for hex in &editor.project.recents {
                let active = fp.fill.as_deref() == Some(hex.as_str());
                rec_row = rec_row.push(tooltip(
                    button(space::horizontal())
                        .width(Length::Fixed(22.0))
                        .height(Length::Fixed(20.0))
                        .style(theme::btn_swatch(hex_to_color(hex), active, false))
                        .on_press(Message::ApplyFillSwatch(Some(hex.clone()))),
                    container(text(hex).size(10).font(Font::MONOSPACE))
                        .padding([3, 7])
                        .style(theme::tooltip_box),
                    tooltip::Position::Top,
                ));
            }
            pop = pop.push(rec_row);
        }

        pop = pop.push(
            button(text("Custom colour…").size(11))
                .padding([5, 10])
                .width(Length::Fill)
                .style(theme::btn_secondary)
                .on_press(Message::OpenCustomColorPicker),
        );

        sec = sec.push(
            container(pop)
                .padding(10)
                .width(Length::Fill)
                .style(theme::sub_surface),
        );
    }

    // Custom HSV Colour Picker Popover
    if ui.custom_picker_open {
        let sv_canvas = canvas(SvPad {
            hue: ui.picker_h,
            sat: ui.picker_s,
            val: ui.picker_v,
        })
        .width(Length::Fill)
        .height(Length::Fixed(116.0));

        let hue_canvas = canvas(HueStrip { hue: ui.picker_h })
            .width(Length::Fill)
            .height(Length::Fixed(16.0));

        let hex_and_rgb = column![
            row![
                text("Hex").size(10).color(theme::TEXT_MUTED).width(Length::Fixed(28.0)),
                text_input("#RRGGBB", &ui.picker_hex_buf)
                    .on_input(Message::PickerHexChanged)
                    .on_submit(Message::ApplyCustomColorPicker)
                    .padding([4, 6])
                    .size(11)
                    .font(Font::MONOSPACE)
                    .width(Length::Fill)
                    .style(theme::input_style(ui.picker_hex_invalid)),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
            row![
                rgb_field("R", &ui.picker_r_buf, ui.picker_rgb_invalid[0], 0),
                rgb_field("G", &ui.picker_g_buf, ui.picker_rgb_invalid[1], 1),
                rgb_field("B", &ui.picker_b_buf, ui.picker_rgb_invalid[2], 2),
            ]
            .spacing(5),
        ]
        .spacing(5);

        let action_row = row![
            button(text("Save").size(11))
                .padding([5, 8])
                .style(theme::btn_secondary)
                .on_press(Message::SavePickerColorToPalette),
            space::horizontal(),
            button(text("Cancel").size(11))
                .padding([5, 9])
                .style(theme::btn_secondary)
                .on_press(Message::CancelCustomColorPicker),
            button(text("Apply").size(11))
                .padding([5, 11])
                .style(theme::btn_primary)
                .on_press(Message::ApplyCustomColorPicker),
        ]
        .spacing(5);

        let mut picker_col = column![sv_canvas, hue_canvas, hex_and_rgb, action_row].spacing(8);

        // Low-contrast live note BELOW actions so showing/hiding never shifts the SV pad!
        if ui.picker_low_contrast {
            picker_col = picker_col.push(
                text("Advisory: contrast against ink is under 3:1 (labels may be harder to read)")
                    .size(10)
                    .color(theme::DRIFT_AMBER_LIGHT),
            );
        }

        sec = sec.push(
            container(picker_col)
                .padding(10)
                .width(Length::Fill)
                .style(theme::sub_surface),
        );
    }

    sec.into()
}

fn rgb_field<'a>(label: &'static str, val: &'a str, invalid: bool, channel: u8) -> Element<'a, Message> {
    row![
        text(label).size(10).color(theme::TEXT_MUTED),
        text_input("0", val)
            .on_input(move |s| Message::PickerRgbChanged(channel, s))
            .on_submit(Message::ApplyCustomColorPicker)
            .padding([3, 5])
            .size(11)
            .font(Font::MONOSPACE)
            .width(Length::Fill)
            .style(theme::input_style(invalid)),
    ]
    .spacing(3)
    .align_y(alignment::Vertical::Center)
    .width(Length::Fill)
    .into()
}

fn view_area_lock_section<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    ui: &'a InspectorUiState,
    fp: &'a Footprint,
) -> Element<'a, Message> {
    let area_str = format_area(fp.geometry.area(), settings.unit);
    if !fp.geometry.supports_area_lock() {
        return column![
            section_heading("FOOTPRINT"),
            container(
                column![
                    text(area_str)
                        .size(14)
                        .font(Font::MONOSPACE)
                        .color(theme::TEXT_PRIMARY),
                    text("Footprint area lock is not available for free-draw rooms.")
                        .size(10)
                        .color(theme::TEXT_MUTED),
                ]
                .spacing(5),
            )
            .padding(10)
            .width(Length::Fill)
            .style(theme::sub_surface),
        ]
        .spacing(5)
        .into();
    }

    let drifted = editor.is_footprint_drifted(fp);

    let badge: Element<'a, Message> = if fp.area_lock {
        if drifted {
            container(text("DRIFT · NOT EXACT").size(9).font(Font::MONOSPACE))
                .padding([2, 6])
                .style(|_| {
                    theme::pill_badge(
                        Color::from_rgb(0.27, 0.20, 0.08),
                        theme::DRIFT_AMBER,
                        theme::DRIFT_AMBER_LIGHT,
                    )
                })
                .into()
        } else {
            container(text("LOCKED · EXACT").size(9).font(Font::MONOSPACE))
                .padding([2, 6])
                .style(|_| {
                    theme::pill_badge(
                        Color::from_rgb(0.11, 0.22, 0.16),
                        theme::LOCK_GREEN,
                        theme::LOCK_GREEN_LIGHT,
                    )
                })
                .into()
        }
    } else {
        text("Unlocked").size(10).color(theme::TEXT_MUTED).into()
    };

    let mut box_col = column![
        row![
            if fp.area_lock {
                icons::lock(13.0, if drifted { theme::DRIFT_AMBER_LIGHT } else { theme::LOCK_GREEN_LIGHT })
            } else {
                icons::unlock(13.0, theme::TEXT_MUTED)
            },
            text(area_str)
                .size(14)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_PRIMARY),
            space::horizontal(),
            badge,
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center),
        row![
            text("Lock footprint area").size(12).color(theme::TEXT_SECONDARY),
            space::horizontal(),
            toggler(fp.area_lock)
                .size(18)
                .style(theme::toggler_style)
                .on_toggle(Message::ToggleAreaLock),
        ]
        .align_y(alignment::Vertical::Center),
    ]
    .spacing(8);

    if fp.area_lock {
        box_col = box_col.push(
            row![
                text(format!("Target ({})", settings.unit.area_suffix()))
                    .size(11)
                    .color(theme::TEXT_MUTED),
                text_input("Area", &ui.area_target_buf)
                    .on_input(Message::AreaTargetChanged)
                    .on_submit(Message::CommitAreaTarget)
                    .padding([4, 7])
                    .size(12)
                    .font(Font::MONOSPACE)
                    .width(Length::Fill)
                    .style(theme::input_style(ui.area_target_invalid)),
                button(text("Apply").size(11))
                    .padding([4, 9])
                    .style(theme::btn_primary)
                    .on_press(Message::CommitAreaTarget),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        );

        if drifted
            && let Some(target) = fp.area_target {
                box_col = box_col.push(
                    text(format!(
                        "Target {} could not be held (0.50 m min clamp). Drag back inside limit to restore exactness.",
                        format_area(target, settings.unit)
                    ))
                    .size(10)
                    .color(theme::DRIFT_AMBER_LIGHT),
                );
            }
    }

    column![
        section_heading("FOOTPRINT"),
        container(box_col)
            .padding(10)
            .width(Length::Fill)
            .style(theme::sub_surface),
    ]
    .spacing(5)
    .into()
}

fn view_floors_section<'a>(
    editor: &'a EditorState,
    ui: &'a InspectorUiState,
    fp: &'a Footprint,
) -> Element<'a, Message> {
    let mut sec = Column::new().spacing(7).width(Length::Fill);
    sec = sec.push(
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
    );
    sec = sec.push(section_heading("FLOORS (SHARED FOOTPRINT)"));

    // List every floor hosting this footprint with its Role switcher
    for floor in &editor.project.floors {
        if let Some(pr) = floor.rooms.iter().find(|r| r.fp_id == fp.id) {
            let is_cur = floor.id == editor.active_floor_id;
            let fl_id = floor.id.clone();
            let pr_id = pr.id.clone();
            let name_txt = if is_cur {
                format!("{} (here)", floor.name)
            } else {
                floor.name.clone()
            };
            sec = sec.push(
                row![
                    text(name_txt)
                        .size(11)
                        .color(if is_cur { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY })
                        .width(Length::Fill),
                    pick_list(PresenceRole::ALL, Some(pr.role), move |role| {
                        Message::ChangePresenceRole {
                            floor_id: fl_id.clone(),
                            presence_id: pr_id.clone(),
                            role,
                        }
                    })
                    .text_size(11)
                    .padding([4, 7])
                    .width(Length::Fixed(132.0))
                    .style(theme::pick_list_style)
                    .menu_style(theme::pick_list_menu_style),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
            );
        }
    }

    // Add-only Show on other floors picker
    let available = editor.available_other_floors(&fp.id);
    if !available.is_empty() {
        sec = sec.push(
            button(
                text(if ui.other_floors_open {
                    "Hide floor picker"
                } else {
                    "Show on other floors…"
                })
                .size(11),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(theme::btn_secondary)
            .on_press(Message::ToggleShowOtherFloorsPicker),
        );

        if ui.other_floors_open {
            let mut pick_col = Column::new().spacing(6).width(Length::Fill);
            for (fl_id, fl_name) in &available {
                let checked = ui.other_floor_checks.get(fl_id).copied().unwrap_or(false);
                let role = ui
                    .other_floor_roles
                    .get(fl_id)
                    .copied()
                    .unwrap_or(PresenceRole::OpenToBelow);
                let id_c = fl_id.clone();
                let id_r = fl_id.clone();
                pick_col = pick_col.push(
                    row![
                        checkbox(checked)
                            .label(fl_name.clone())
                            .size(13)
                            .text_size(11)
                            .spacing(5)
                            .style(theme::checkbox_style)
                            .on_toggle(move |v| Message::ToggleOtherFloorCheck(id_c.clone(), v)),
                        space::horizontal(),
                        pick_list(PresenceRole::ALL, Some(role), move |r| {
                            Message::ChangeOtherFloorRole(id_r.clone(), r)
                        })
                        .text_size(10)
                        .padding([3, 6])
                        .width(Length::Fixed(122.0))
                        .style(theme::pick_list_style)
                        .menu_style(theme::pick_list_menu_style),
                    ]
                    .spacing(4)
                    .align_y(alignment::Vertical::Center),
                );
            }
            pick_col = pick_col.push(
                row![
                    button(text("Add to floors").size(11))
                        .padding([5, 10])
                        .style(theme::btn_primary)
                        .on_press(Message::ApplyShowOtherFloors),
                    button(text("Cancel").size(11))
                        .padding([5, 10])
                        .style(theme::btn_secondary)
                        .on_press(Message::ToggleShowOtherFloorsPicker),
                ]
                .spacing(6),
            );
            sec = sec.push(
                container(pick_col)
                    .padding(9)
                    .width(Length::Fill)
                    .style(theme::sub_surface),
            );
        }
    }

    // Duplicate + Split delete actions (v13: split delete lives cleanly here)
    let presence_count = editor.presence_count_for_footprint(&fp.id);
    let can_remove_here = presence_count > 1;

    sec = sec.push(
        button(
            row![
                icons::duplicate(13.0, theme::TEXT_PRIMARY),
                text("Duplicate room (Ctrl+D)").size(11),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([6, 10])
        .width(Length::Fill)
        .style(theme::btn_secondary)
        .on_press(Message::DuplicateRoom),
    );

    if editor.selection.len() > 1 {
        sec = sec.push(
            button(
                row![
                    icons::trash(13.0, theme::DANGER_RED_LIGHT),
                    text(format!(
                        "Remove {} selected from this floor",
                        editor.selection.len()
                    ))
                    .size(11),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(theme::btn_danger)
            .on_press(Message::DeleteSelectedFromFloor),
        );
    } else {
        if ui.confirming_orphan_remove {
            sec = sec.push(
                container(
                    column![
                        text("Removing this room leaves openings on other floors without an occupied room below.")
                            .size(11)
                            .color(theme::DRIFT_AMBER_LIGHT),
                        row![
                            button(text("Remove anyway").size(11))
                                .padding([5, 9])
                                .style(theme::btn_danger)
                                .on_press(Message::ConfirmRemoveFromCurrentFloor),
                            button(text("Cancel").size(11))
                                .padding([5, 9])
                                .style(theme::btn_secondary)
                                .on_press(Message::CancelRemoveFromCurrentFloor),
                        ]
                        .spacing(6),
                    ]
                    .spacing(7),
                )
                .padding(9)
                .width(Length::Fill)
                .style(theme::sub_surface),
            );
        } else {
            let remove_btn = button(text("Remove from this floor").size(11))
                .padding([6, 10])
                .width(Length::Fill)
                .style(theme::btn_secondary)
                .on_press_maybe(can_remove_here.then_some(Message::AskRemoveFromCurrentFloor));
            if can_remove_here {
                sec = sec.push(remove_btn);
            } else {
                sec = sec.push(tooltip(
                    remove_btn,
                    container(text("Only on this floor — use Delete room everywhere").size(10))
                        .padding([4, 8])
                        .style(theme::tooltip_box),
                    tooltip::Position::Top,
                ));
            }
        }

        sec = sec.push(
            button(
                row![
                    icons::trash(13.0, theme::DANGER_RED_LIGHT),
                    text("Delete room everywhere").size(11),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(theme::btn_danger)
            .on_press(Message::DeleteRoomEverywhere),
        );
    }

    sec.into()
}

fn section_heading<'a>(title: &'static str) -> Element<'a, Message> {
    text(title).size(10).color(theme::TEXT_MUTED).into()
}

fn solid_swatch_dot<'a>(color: Color) -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fixed(12.0))
        .height(Length::Fixed(12.0))
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(color)),
            border: iced::Border {
                color: theme::BORDER_HAIRLINE,
                width: 1.0,
                radius: 3.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn hollow_swatch_dot<'a>() -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fixed(12.0))
        .height(Length::Fixed(12.0))
        .style(|_| container::Style {
            background: Some(iced::Background::Color(Color::TRANSPARENT)),
            border: iced::Border {
                color: theme::TEXT_MUTED,
                width: 1.0,
                radius: 3.0.into(),
            },
            ..Default::default()
        })
        .into()
}

// -----------------------------------------------------------------------------
// Per-Floor Annotation Inspector & Tool Options Panel
// -----------------------------------------------------------------------------

fn view_annotation_inspector<'a>(
    editor: &'a EditorState,
    ui: &'a InspectorUiState,
    selected: Option<&'a Annotation>,
) -> Element<'a, Message> {
    let mut col = Column::new().spacing(12).width(Length::Fill);

    let sel_count = editor.selected_annotations.len();
    let (badge_txt, title_txt) = match selected {
        Some(an) if sel_count > 1 => ("MULTI-SELECTED ANNOTATIONS", an.kind_name()),
        Some(an) => ("SELECTED ANNOTATION", an.kind_name()),
        None => ("ANNOTATION TOOL", editor.tool.label()),
    };

    col = col.push(
        column![
            text(badge_txt).size(10).color(theme::ACCENT_HOVER),
            text(title_txt).size(15).color(theme::TEXT_PRIMARY),
            text("Per-floor markup · Ctrl+click for multi-select")
                .size(10)
                .color(theme::TEXT_MUTED),
        ]
        .spacing(2),
    );

    if sel_count > 1 {
        col = col.push(
            container(
                column![
                    text(format!("{sel_count} annotations selected"))
                        .size(12)
                        .color(Color::WHITE),
                    text("Colour, stroke, style, drag-move & delete apply to all selected annotations.")
                        .size(10)
                        .color(theme::TEXT_PRIMARY),
                ]
                .spacing(3),
            )
            .padding(9)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::ACCENT_SOFT)),
                border: iced::Border {
                    color: theme::ACCENT,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    // Determine active colour
    let active_hex = match selected {
        Some(an) => an.color.as_str(),
        None if editor.tool == Tool::AnnotHighlighter => {
            editor.annot_config.highlighter_color.as_str()
        }
        None => editor.annot_config.color.as_str(),
    };

    // Color picker section (9 curated swatches + custom hex)
    let mut sw_row1 = row![].spacing(5);
    let mut sw_row2 = row![].spacing(5);
    for (i, &(name, hex)) in ANNOTATION_SWATCHES.iter().enumerate() {
        let is_active = active_hex.eq_ignore_ascii_case(hex);
        let btn = tooltip(
            button(space::horizontal())
                .width(Length::Fixed(24.0))
                .height(Length::Fixed(22.0))
                .style(theme::btn_swatch(hex_to_color(hex), is_active, false))
                .on_press(Message::SetAnnotColor(hex.to_string())),
            container(text(format!("{name} · {hex}")).size(10))
                .padding([3, 7])
                .style(theme::tooltip_box),
            tooltip::Position::Top,
        );
        if i < 5 {
            sw_row1 = sw_row1.push(btn);
        } else {
            sw_row2 = sw_row2.push(btn);
        }
    }

    col = col.push(
        column![
            section_heading("COLOUR"),
            container(
                column![
                    sw_row1,
                    sw_row2,
                    row![
                        solid_swatch_dot(hex_to_color(active_hex)),
                        text_input("#RRGGBB", &ui.annot_hex_buf)
                            .on_input(Message::AnnotHexChanged)
                            .on_submit(Message::CommitAnnotHex)
                            .padding([4, 7])
                            .size(11)
                            .font(Font::MONOSPACE)
                            .width(Length::Fill)
                            .style(theme::input_style(ui.annot_hex_invalid)),
                        button(text("Set").size(11))
                            .padding([4, 9])
                            .style(theme::btn_secondary)
                            .on_press(Message::CommitAnnotHex),
                    ]
                    .spacing(6)
                    .align_y(alignment::Vertical::Center),
                ]
                .spacing(7),
            )
            .padding(9)
            .width(Length::Fill)
            .style(theme::sub_surface),
        ]
        .spacing(5),
    );

    // Mode-specific controls
    enum Mode {
        Line {
            start_arrow: ArrowEnd,
            end_arrow: ArrowEnd,
            dashed: bool,
            stroke_width: f64,
        },
        Text {
            font_size: f64,
            bold: bool,
            has_leader: bool,
            leader_arrow: ArrowEnd,
            attached_desc: Option<String>,
            is_selected: bool,
        },
        Scribble {
            highlighter: bool,
            stroke_width: f64,
        },
        Symbol {
            symbol: SymbolKind,
            filled: bool,
            stroke_width: f64,
            is_selected: bool,
        },
    }

    let mode = match selected {
        Some(an) => match &an.kind {
            AnnotationKind::Line {
                start_arrow,
                end_arrow,
                dashed,
                ..
            } => Mode::Line {
                start_arrow: *start_arrow,
                end_arrow: *end_arrow,
                dashed: *dashed,
                stroke_width: an.stroke_width,
            },
            AnnotationKind::Text {
                font_size,
                bold,
                has_leader,
                leader_arrow,
                leader_attach,
                ..
            } => {
                let attached_desc = leader_attach.as_ref().map(|att| {
                    let room = editor
                        .project
                        .footprint(&att.fp_id)
                        .map(|fp| fp.label.as_str())
                        .unwrap_or("Room");
                    format!("{room} ({})", att.kind_label())
                });
                Mode::Text {
                    font_size: *font_size,
                    bold: *bold,
                    has_leader: *has_leader,
                    leader_arrow: *leader_arrow,
                    attached_desc,
                    is_selected: true,
                }
            }
            AnnotationKind::Scribble { highlighter, .. } => Mode::Scribble {
                highlighter: *highlighter,
                stroke_width: an.stroke_width,
            },
            AnnotationKind::Symbol { symbol, filled, .. } => Mode::Symbol {
                symbol: *symbol,
                filled: *filled,
                stroke_width: an.stroke_width,
                is_selected: true,
            },
        },
        None => match editor.tool {
            Tool::AnnotLine => Mode::Line {
                start_arrow: editor.annot_config.start_arrow,
                end_arrow: editor.annot_config.end_arrow,
                dashed: editor.annot_config.line_dashed,
                stroke_width: editor.annot_config.stroke_width,
            },
            Tool::AnnotText => Mode::Text {
                font_size: editor.annot_config.text_size,
                bold: editor.annot_config.text_bold,
                has_leader: editor.annot_config.text_has_leader,
                leader_arrow: editor.annot_config.text_leader_arrow,
                attached_desc: None,
                is_selected: false,
            },
            Tool::AnnotScribble => Mode::Scribble {
                highlighter: false,
                stroke_width: editor.annot_config.stroke_width,
            },
            Tool::AnnotHighlighter => Mode::Scribble {
                highlighter: true,
                stroke_width: editor.annot_config.highlighter_width,
            },
            _ => Mode::Symbol {
                symbol: editor.annot_config.symbol,
                filled: editor.annot_config.symbol_filled,
                stroke_width: editor.annot_config.stroke_width,
                is_selected: false,
            },
        },
    };

    let width_selector = |presets: &[f64], cur: f64| -> Element<'a, Message> {
        let mut r = row![].spacing(4);
        for &w in presets {
            let active = (cur - w).abs() < 0.35;
            r = r.push(
                button(text(format!("{w:.0}")).size(11).font(Font::MONOSPACE))
                    .padding([5, 8])
                    .width(Length::Fill)
                    .style(if active {
                        theme::btn_primary
                    } else {
                        theme::btn_secondary
                    })
                    .on_press(Message::SetAnnotStrokeWidth(w)),
            );
        }
        r.into()
    };

    match mode {
        Mode::Line {
            start_arrow,
            end_arrow,
            dashed,
            stroke_width,
        } => {
            col = col.push(
                column![
                    section_heading("LINE ENDS (GOOGLE SLIDES STYLE)"),
                    row![
                        column![
                            text("Start end").size(10).color(theme::TEXT_MUTED),
                            pick_list(
                                ArrowEnd::ALL,
                                Some(start_arrow),
                                Message::SetAnnotLineStartArrow,
                            )
                            .text_size(11)
                            .padding([5, 7])
                            .width(Length::Fill)
                            .style(theme::pick_list_style)
                            .menu_style(theme::pick_list_menu_style),
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                        column![
                            text("End end").size(10).color(theme::TEXT_MUTED),
                            pick_list(
                                ArrowEnd::ALL,
                                Some(end_arrow),
                                Message::SetAnnotLineEndArrow,
                            )
                            .text_size(11)
                            .padding([5, 7])
                            .width(Length::Fill)
                            .style(theme::pick_list_style)
                            .menu_style(theme::pick_list_menu_style),
                        ]
                        .spacing(3)
                        .width(Length::Fill),
                    ]
                    .spacing(6),
                    checkbox(dashed)
                        .label("Dashed stroke")
                        .size(14)
                        .text_size(12)
                        .spacing(6)
                        .style(theme::checkbox_style)
                        .on_toggle(Message::ToggleAnnotLineDashed),
                    section_heading("STROKE WIDTH (PX)"),
                    width_selector(&[2.0, 3.0, 5.0, 7.0], stroke_width),
                ]
                .spacing(7),
            );
        }
        Mode::Text {
            font_size,
            bold,
            has_leader,
            leader_arrow,
            attached_desc,
            is_selected,
        } => {
            if is_selected {
                col = col.push(
                    column![
                        section_heading("TEXT CONTENT"),
                        row![
                            text_input("Note text", &ui.annot_text_buf)
                                .on_input(Message::AnnotTextContentChanged)
                                .on_submit(Message::CommitAnnotTextContent)
                                .padding([5, 8])
                                .size(12)
                                .width(Length::Fill)
                                .style(theme::input_style(false)),
                            button(text("Set").size(11))
                                .padding([5, 9])
                                .style(theme::btn_secondary)
                                .on_press(Message::CommitAnnotTextContent),
                        ]
                        .spacing(5),
                    ]
                    .spacing(5),
                );
            } else {
                col = col.push(
                    text("Click anywhere on the canvas to place a text note.")
                        .size(11)
                        .color(theme::TEXT_SECONDARY),
                );
            }
            let mut sz_row = row![].spacing(4);
            for &sz in &[11.0, 14.0, 18.0, 24.0] {
                let active = (font_size - sz).abs() < 0.5;
                sz_row = sz_row.push(
                    button(text(format!("{sz:.0}")).size(11).font(Font::MONOSPACE))
                        .padding([5, 8])
                        .width(Length::Fill)
                        .style(if active {
                            theme::btn_primary
                        } else {
                            theme::btn_secondary
                        })
                        .on_press(Message::SetAnnotTextSize(sz)),
                );
            }
            let mut text_col = column![
                section_heading("FONT SIZE"),
                sz_row,
                checkbox(bold)
                    .label("Bold text")
                    .size(14)
                    .text_size(12)
                    .spacing(6)
                    .style(theme::checkbox_style)
                    .on_toggle(Message::ToggleAnnotTextBold),
                section_heading("LEADER LINE"),
                checkbox(has_leader)
                    .label("Show leader")
                    .size(14)
                    .text_size(12)
                    .spacing(6)
                    .style(theme::checkbox_style)
                    .on_toggle(Message::ToggleAnnotTextLeader),
            ]
            .spacing(7);

            if has_leader {
                text_col = text_col.push(
                    row![
                        text("Tip end").size(10).color(theme::TEXT_MUTED),
                        space::horizontal(),
                        pick_list(
                            ArrowEnd::ALL,
                            Some(leader_arrow),
                            Message::SetAnnotTextLeaderArrow,
                        )
                        .text_size(11)
                        .padding([4, 7])
                        .width(Length::Fixed(132.0))
                        .style(theme::pick_list_style)
                        .menu_style(theme::pick_list_menu_style),
                    ]
                    .align_y(alignment::Vertical::Center),
                );

                if is_selected {
                    if let Some(desc) = attached_desc {
                        text_col = text_col.push(
                            container(
                                row![
                                    column![
                                        text("ATTACHED TO GEOMETRY")
                                            .size(9)
                                            .font(Font::MONOSPACE)
                                            .color(theme::LOCK_GREEN_LIGHT),
                                        text(desc).size(11).color(theme::TEXT_PRIMARY),
                                    ]
                                    .spacing(2),
                                    space::horizontal(),
                                    button(text("Detach").size(10))
                                        .padding([4, 8])
                                        .style(theme::btn_secondary)
                                        .on_press(Message::DetachAnnotTextLeader),
                                ]
                                .align_y(alignment::Vertical::Center),
                            )
                            .padding([6, 8])
                            .width(Length::Fill)
                            .style(theme::sub_surface),
                        );
                    } else {
                        text_col = text_col.push(
                            text("Drag the leader tip handle onto any room vertex, edge, or interior to snap and stay attached.")
                                .size(10)
                                .color(theme::TEXT_MUTED),
                        );
                    }
                }
            }

            col = col.push(text_col);
        }
        Mode::Scribble {
            highlighter,
            stroke_width,
        } => {
            let presets: &[f64] = if highlighter {
                &[10.0, 16.0, 22.0, 30.0]
            } else {
                &[2.0, 3.0, 5.0, 8.0]
            };
            col = col.push(
                column![
                    text(if highlighter {
                        "Translucent wide highlighter marker — drag freely over the plan."
                    } else {
                        "Freehand pen stroke — drag freely anywhere on the plan."
                    })
                    .size(11)
                    .color(theme::TEXT_SECONDARY),
                    section_heading("STROKE WIDTH (PX)"),
                    width_selector(presets, stroke_width),
                ]
                .spacing(7),
            );
        }
        Mode::Symbol {
            symbol,
            filled,
            stroke_width,
            is_selected,
        } => {
            let mut grid = Column::new().spacing(5).width(Length::Fill);
            for pair in SymbolKind::ALL.chunks(2) {
                let mut r = row![].spacing(5);
                for &sym in pair {
                    let active = sym == symbol;
                    r = r.push(
                        button(text(sym.label()).size(11))
                            .padding([6, 8])
                            .width(Length::Fill)
                            .style(if active {
                                theme::btn_primary
                            } else {
                                theme::btn_secondary
                            })
                            .on_press(Message::SetAnnotSymbolKind(sym)),
                    );
                }
                grid = grid.push(r);
            }

            let fill_ctrl: Element<'a, Message> = if symbol.is_enclosed() {
                checkbox(filled)
                    .label("Filled shape")
                    .size(14)
                    .text_size(12)
                    .spacing(6)
                    .style(theme::checkbox_style)
                    .on_toggle(Message::ToggleAnnotSymbolFilled)
                    .into()
            } else {
                text("Open line symbol (click & drag on canvas to size; rotate with knob)")
                    .size(10)
                    .color(theme::TEXT_MUTED)
                    .into()
            };

            let mut sym_col = column![
                section_heading("SYMBOL"),
                grid,
                fill_ctrl,
                section_heading("STROKE WIDTH (PX)"),
                width_selector(&[2.0, 3.0, 4.0, 6.0], stroke_width),
            ]
            .spacing(7);

            if is_selected {
                sym_col = sym_col.push(
                    column![
                        section_heading("ROTATION (°)"),
                        row![
                            text_input("0", &ui.annot_sym_rot_buf)
                                .on_input(Message::AnnotSymbolRotChanged)
                                .on_submit(Message::CommitAnnotSymbolRot)
                                .padding([5, 7])
                                .size(12)
                                .font(Font::MONOSPACE)
                                .width(Length::Fill)
                                .style(theme::input_style(ui.annot_sym_rot_invalid)),
                            button(text("Set").size(11))
                                .padding([5, 9])
                                .style(theme::btn_secondary)
                                .on_press(Message::CommitAnnotSymbolRot),
                        ]
                        .spacing(5),
                    ]
                    .spacing(4),
                );
            }

            col = col.push(sym_col);
        }
    }

    if selected.is_some() {
        let del_lbl = if sel_count > 1 {
            format!("Delete {sel_count} annotations (Del)")
        } else {
            "Delete annotation (Del)".to_string()
        };
        col = col.push(
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
        );
        col = col.push(
            button(
                row![
                    icons::trash(13.0, theme::DANGER_RED_LIGHT),
                    text(del_lbl).size(11),
                ]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(theme::btn_danger)
            .on_press(Message::DeleteSelectedAnnotation),
        );
    }

    col.into()
}
