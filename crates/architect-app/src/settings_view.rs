//! Application Settings modal: General & Auto-Save, UI Theme & Canvas Colour,
//! and searchable multi-column Keyboard Shortcuts customization.

use crate::icons;
use crate::messages::{KeybindFilter, Message, SettingsTab};
use crate::theme::{self, hex_to_color};
use architect_core::color::normalize_hex;
use architect_core::model::{
    AppSettings, AutosaveInterval, Keybind, ShortcutAction, UiTheme, CANVAS_BG_PRESETS,
};
use architect_core::units::UnitSystem;
use iced::alignment;
use iced::widget::{
    button, column, container, mouse_area, pick_list, row, scrollable, space, text, text_input,
    toggler,
};
use iced::{Background, Border, Color, Element, Font, Length, Padding};

#[derive(Debug, Clone)]
pub struct SettingsUiState {
    pub tab: SettingsTab,
    pub custom_autosave_buf: String,
    pub custom_autosave_invalid: bool,
    pub canvas_hex_buf: String,
    pub canvas_hex_invalid: bool,

    // Keyboard Shortcuts state
    pub keybind_search: String,
    pub keybind_filter: KeybindFilter,
    pub selected_action: ShortcutAction,
    pub selected_chip: Option<Keybind>,
    pub capturing_keybind: bool,
    pub pending_keybind: Option<Keybind>,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            tab: SettingsTab::General,
            custom_autosave_buf: "45".into(),
            custom_autosave_invalid: false,
            canvas_hex_buf: "#F7F6F1".into(),
            canvas_hex_invalid: false,
            keybind_search: String::new(),
            keybind_filter: KeybindFilter::All,
            selected_action: ShortcutAction::ToolSelect,
            selected_chip: None,
            capturing_keybind: false,
            pending_keybind: None,
        }
    }
}

impl SettingsUiState {
    pub fn sync_from_settings(&mut self, settings: &AppSettings) {
        if let AutosaveInterval::Custom { seconds } = settings.autosave_interval {
            self.custom_autosave_buf = seconds.to_string();
        }
        self.custom_autosave_invalid = false;
        self.canvas_hex_buf = settings.canvas_bg_hex.clone();
        self.canvas_hex_invalid = false;
        // Keep selected_chip valid for selected_action
        let cur = settings.keybinds.bindings_for(self.selected_action);
        if self
            .selected_chip
            .as_ref()
            .is_some_and(|c| !cur.contains(c))
        {
            self.selected_chip = cur.first().cloned();
        }
    }
}

pub fn view_settings_modal<'a>(
    settings: &'a AppSettings,
    ui: &'a SettingsUiState,
) -> Element<'a, Message> {
    let nav_btn = |tab: SettingsTab, title: &'static str, desc: &'static str| {
        let active = ui.tab == tab;
        button(
            column![
                text(title).size(12.5).color(if active {
                    Color::WHITE
                } else {
                    theme::text_primary()
                }),
                text(desc).size(10).color(if active {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.80)
                } else {
                    theme::text_muted()
                }),
            ]
            .spacing(2),
        )
        .width(Length::Fill)
        .padding([9, 11])
        .style(if active {
            theme::btn_primary
        } else {
            theme::btn_ghost
        })
        .on_press(Message::SelectSettingsTab(tab))
    };

    let nav_rail = container(
        column![
            nav_btn(
                SettingsTab::General,
                "General & Saving",
                "Auto-save & intervals"
            ),
            nav_btn(
                SettingsTab::Appearance,
                "Appearance",
                "UI theme & canvas colour"
            ),
            nav_btn(
                SettingsTab::Keybinds,
                "Keyboard Shortcuts",
                "Customize keybinds"
            ),
        ]
        .spacing(5),
    )
    .width(Length::Fixed(186.0))
    .height(Length::Fill)
    .padding(Padding::from([6, 8]))
    .style(theme::sub_surface);

    let tab_body: Element<'a, Message> = match ui.tab {
        SettingsTab::General => view_general_tab(settings, ui),
        SettingsTab::Appearance => view_appearance_tab(settings, ui),
        SettingsTab::Keybinds => view_keybinds_tab(settings, ui),
    };

    let card = container(
        column![
            // Modal header
            row![
                icons::settings(18.0, theme::accent()),
                column![
                    text("Settings").size(16).color(theme::text_primary()),
                    text("Auto-save behaviour, interface theme, canvas colour, and keyboard shortcuts")
                        .size(11)
                        .color(theme::text_muted()),
                ]
                .spacing(1),
                space::horizontal(),
                button(text("✕").size(13))
                    .padding([5, 10])
                    .style(theme::btn_secondary)
                    .on_press(Message::ToggleSettingsModal(false)),
            ]
            .spacing(10)
            .align_y(alignment::Vertical::Center),
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            // Main split body
            row![
                nav_rail,
                container(tab_body)
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .spacing(14)
            .height(Length::Fixed(430.0)),
            container(space::horizontal())
                .height(Length::Fixed(1.0))
                .width(Length::Fill)
                .style(theme::hairline_divider),
            // Footer
            row![
                text("All settings apply immediately and are stored locally.")
                    .size(11)
                    .color(theme::text_muted()),
                space::horizontal(),
                button(text("Done").size(12).color(Color::WHITE))
                    .padding([7, 18])
                    .style(theme::btn_primary)
                    .on_press(Message::ToggleSettingsModal(false)),
            ]
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(12),
    )
    .padding(18)
    .width(Length::Fixed(800.0))
    .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::ToggleSettingsModal(false))
    .into()
}

fn view_general_tab<'a>(
    settings: &'a AppSettings,
    ui: &'a SettingsUiState,
) -> Element<'a, Message> {
    let save_key = settings.keybinds.primary_label(ShortcutAction::Save);
    let save_key_str = if save_key.is_empty() {
        "the Save button".to_string()
    } else {
        format!("{save_key} or the Save button")
    };

    let interval_btn = |label: &'static str, target: AutosaveInterval, active: bool| {
        button(text(label).size(11.5).color(if active {
            Color::WHITE
        } else {
            theme::text_primary()
        }))
        .padding([6, 11])
        .style(if active {
            theme::btn_primary
        } else {
            theme::btn_secondary
        })
        .on_press_maybe(
            settings
                .autosave_enabled
                .then_some(Message::SetAutosaveInterval(target)),
        )
    };

    let is_custom = matches!(settings.autosave_interval, AutosaveInterval::Custom { .. });
    let custom_secs_seed = ui
        .custom_autosave_buf
        .trim()
        .parse::<u64>()
        .unwrap_or(45)
        .clamp(1, 3600);

    let mut autosave_col = column![
        row![
            column![
                text("AUTO-SAVE").size(10).color(theme::text_muted()),
                text("Automatically persist project edits to local storage")
                    .size(12.5)
                    .color(theme::text_primary()),
            ]
            .spacing(2),
            space::horizontal(),
            toggler(settings.autosave_enabled)
                .label(if settings.autosave_enabled {
                    "Enabled"
                } else {
                    "Off"
                })
                .size(18)
                .text_size(12)
                .style(theme::toggler_style)
                .on_toggle(Message::ToggleAutosave),
        ]
        .align_y(alignment::Vertical::Center),
        text(if settings.autosave_enabled {
            format!(
                "Active schedule: {}. You can also save immediately at any time with {save_key_str}.",
                settings.autosave_interval.label()
            )
        } else {
            format!(
                "Auto-save is off. Unsaved edits will be highlighted in the header — press {save_key_str} to save."
            )
        })
        .size(11.5)
        .color(theme::text_secondary()),
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
        text("AUTO-SAVE INTERVAL")
            .size(10)
            .color(theme::text_muted()),
        row![
            interval_btn(
                "Instant",
                AutosaveInterval::Instant,
                matches!(settings.autosave_interval, AutosaveInterval::Instant)
            ),
            interval_btn(
                "Every 10s",
                AutosaveInterval::Seconds10,
                matches!(settings.autosave_interval, AutosaveInterval::Seconds10)
            ),
            interval_btn(
                "Every 30s",
                AutosaveInterval::Seconds30,
                matches!(settings.autosave_interval, AutosaveInterval::Seconds30)
            ),
            interval_btn(
                "Every 1 min",
                AutosaveInterval::Minute1,
                matches!(settings.autosave_interval, AutosaveInterval::Minute1)
            ),
            interval_btn(
                "Every 5 min",
                AutosaveInterval::Minutes5,
                matches!(settings.autosave_interval, AutosaveInterval::Minutes5)
            ),
            interval_btn(
                "Custom…",
                AutosaveInterval::Custom {
                    seconds: custom_secs_seed
                },
                is_custom
            ),
        ]
        .spacing(6)
        .wrap(),
    ]
    .spacing(10);

    if is_custom && settings.autosave_enabled {
        autosave_col = autosave_col.push(
            row![
                text("Custom interval:")
                    .size(12)
                    .color(theme::text_secondary()),
                text_input("e.g. 45", &ui.custom_autosave_buf)
                    .on_input(Message::CustomAutosaveSecsChanged)
                    .on_submit(Message::CommitCustomAutosaveSecs)
                    .padding([5, 8])
                    .size(12)
                    .width(Length::Fixed(86.0))
                    .style(theme::input_style(ui.custom_autosave_invalid)),
                text("seconds (1 – 3600)")
                    .size(11.5)
                    .color(theme::text_muted()),
                button(text("Set").size(11.5))
                    .padding([5, 12])
                    .style(theme::btn_secondary)
                    .on_press(Message::CommitCustomAutosaveSecs),
            ]
            .spacing(8)
            .align_y(alignment::Vertical::Center),
        );
        if ui.custom_autosave_invalid {
            autosave_col = autosave_col.push(
                text("Enter a whole number between 1 and 3600 seconds.")
                    .size(11)
                    .color(theme::danger_text()),
            );
        }
    }

    let autosave_card = container(autosave_col)
        .padding(14)
        .width(Length::Fill)
        .style(theme::sub_surface);

    let units_card = container(
        column![
            text("DEFAULT MEASUREMENT UNITS")
                .size(10)
                .color(theme::text_muted()),
            row![
                text("Display and parse dimensions using:")
                    .size(12)
                    .color(theme::text_secondary()),
                space::horizontal(),
                pick_list(UnitSystem::ALL, Some(settings.unit), Message::ChangeUnit)
                    .text_size(12)
                    .padding([6, 10])
                    .width(Length::Fixed(164.0))
                    .style(theme::pick_list_style)
                    .menu_style(theme::pick_list_menu_style),
            ]
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(8),
    )
    .padding(14)
    .width(Length::Fill)
    .style(theme::sub_surface);

    scrollable(
        column![autosave_card, units_card]
            .spacing(12)
            .padding(Padding::from([2, 6])),
    )
    .height(Length::Fill)
    .into()
}

fn view_appearance_tab<'a>(
    settings: &'a AppSettings,
    ui: &'a SettingsUiState,
) -> Element<'a, Message> {
    // 1. UI Theme 2×2 visual cards
    let theme_card = |t: UiTheme| {
        let active = settings.ui_theme == t;
        let pal = theme::palette_for(t);
        let swatch_bar = row![
            container(space::horizontal())
                .width(Length::Fixed(18.0))
                .height(Length::Fixed(14.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(pal.bg_chrome)),
                    border: Border {
                        color: pal.border_hairline,
                        width: 1.0,
                        radius: 3.0.into(),
                    },
                    ..Default::default()
                }),
            container(space::horizontal())
                .width(Length::Fixed(18.0))
                .height(Length::Fixed(14.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(pal.bg_panel)),
                    border: Border {
                        color: pal.border_hairline,
                        width: 1.0,
                        radius: 3.0.into(),
                    },
                    ..Default::default()
                }),
            container(space::horizontal())
                .width(Length::Fixed(18.0))
                .height(Length::Fixed(14.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(pal.accent)),
                    border: Border {
                        color: pal.accent_hover,
                        width: 1.0,
                        radius: 3.0.into(),
                    },
                    ..Default::default()
                }),
        ]
        .spacing(4);

        let header = row![
            swatch_bar,
            space::horizontal(),
            if active {
                Element::from(
                    container(text("Active").size(9.5).color(Color::WHITE))
                        .padding([2, 7])
                        .style(|_| {
                            theme::pill_badge(theme::accent(), theme::accent_hover(), Color::WHITE)
                        }),
                )
            } else {
                space::horizontal().width(Length::Shrink).into()
            }
        ]
        .align_y(alignment::Vertical::Center);

        button(
            column![
                header,
                text(t.label()).size(12.5).color(theme::text_primary()),
                text(t.subtitle()).size(10.5).color(theme::text_muted()),
            ]
            .spacing(4),
        )
        .width(Length::Fill)
        .padding([10, 12])
        .style(move |_th, status| {
            let p = theme::palette();
            let bg = if active {
                p.accent_soft
            } else if matches!(status, button::Status::Hovered) {
                p.bg_surface_hover
            } else {
                p.bg_panel
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: p.text_primary,
                border: Border {
                    color: if active {
                        p.accent
                    } else if matches!(status, button::Status::Hovered) {
                        p.accent_hover
                    } else {
                        p.border_hairline
                    },
                    width: if active { 1.6 } else { 1.0 },
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        })
        .on_press(Message::SetUiTheme(t))
    };

    let ui_theme_section = container(
        column![
            text("INTERFACE THEME").size(10).color(theme::text_muted()),
            row![theme_card(UiTheme::Dark), theme_card(UiTheme::Light)].spacing(8),
            row![theme_card(UiTheme::Midnight), theme_card(UiTheme::WarmSand)].spacing(8),
        ]
        .spacing(8),
    )
    .padding(14)
    .width(Length::Fill)
    .style(theme::sub_surface);

    // 2. Canvas colour presets + custom hex
    let preset_btn = |name: &'static str, hex: &'static str| {
        let active = settings.canvas_bg_hex.eq_ignore_ascii_case(hex);
        let sw_col = hex_to_color(hex);
        button(
            row![
                container(space::horizontal())
                    .width(Length::Fixed(18.0))
                    .height(Length::Fixed(18.0))
                    .style(move |_| container::Style {
                        background: Some(Background::Color(sw_col)),
                        border: Border {
                            color: theme::border_hairline(),
                            width: 1.0,
                            radius: 3.0.into(),
                        },
                        ..Default::default()
                    }),
                text(name).size(11).color(theme::text_primary()),
            ]
            .spacing(7)
            .align_y(alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .padding([7, 8])
        .style(move |_th, status| {
            let p = theme::palette();
            button::Style {
                background: Some(Background::Color(if active {
                    p.accent_soft
                } else if matches!(status, button::Status::Hovered) {
                    p.bg_surface_hover
                } else {
                    p.bg_panel
                })),
                text_color: p.text_primary,
                border: Border {
                    color: if active {
                        p.accent
                    } else if matches!(status, button::Status::Hovered) {
                        p.accent_hover
                    } else {
                        p.border_hairline
                    },
                    width: if active { 1.6 } else { 1.0 },
                    radius: 5.0.into(),
                },
                ..Default::default()
            }
        })
        .on_press(Message::SetCanvasBgPreset(hex.to_string()))
    };

    let mut preset_row1 = row![].spacing(6);
    let mut preset_row2 = row![].spacing(6);
    for (idx, &(name, hex)) in CANVAS_BG_PRESETS.iter().enumerate() {
        if idx < 4 {
            preset_row1 = preset_row1.push(preset_btn(name, hex));
        } else {
            preset_row2 = preset_row2.push(preset_btn(name, hex));
        }
    }

    let live_canvas_col = normalize_hex(&ui.canvas_hex_buf)
        .as_deref()
        .map(hex_to_color)
        .unwrap_or_else(|| hex_to_color(&settings.canvas_bg_hex));

    let mut canvas_col = column![
        text("DRAFTING CANVAS COLOUR")
            .size(10)
            .color(theme::text_muted()),
        preset_row1,
        preset_row2,
        row![
            text("Custom hex:").size(12).color(theme::text_secondary()),
            container(space::horizontal())
                .width(Length::Fixed(24.0))
                .height(Length::Fixed(24.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(live_canvas_col)),
                    border: Border {
                        color: theme::border_hairline(),
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    ..Default::default()
                }),
            text_input("#F7F6F1", &ui.canvas_hex_buf)
                .on_input(Message::CanvasBgHexChanged)
                .padding([5, 8])
                .size(12)
                .width(Length::Fixed(108.0))
                .style(theme::input_style(ui.canvas_hex_invalid)),
            space::horizontal(),
            button(text("Reset to Warm Paper").size(11.5))
                .padding([6, 10])
                .style(theme::btn_secondary)
                .on_press(Message::ResetCanvasBg),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    ]
    .spacing(8);

    if ui.canvas_hex_invalid {
        canvas_col = canvas_col.push(
            text("Enter a 3- or 6-digit hex colour such as #16324F or #F7F6F1.")
                .size(11)
                .color(theme::danger_text()),
        );
    } else {
        canvas_col = canvas_col.push(
            text("Grid lines, origin crosshair, and wall outlines automatically adapt contrast for light or dark canvases. PDF, PNG, and SVG exports always render on clean print paper.")
                .size(10.5)
                .color(theme::text_muted()),
        );
    }

    let canvas_section = container(canvas_col)
        .padding(14)
        .width(Length::Fill)
        .style(theme::sub_surface);

    scrollable(
        column![ui_theme_section, canvas_section]
            .spacing(12)
            .padding(Padding::from([2, 6])),
    )
    .height(Length::Fill)
    .into()
}

fn view_keybinds_tab<'a>(
    settings: &'a AppSettings,
    ui: &'a SettingsUiState,
) -> Element<'a, Message> {
    let q = ui.keybind_search.trim().to_ascii_lowercase();

    // 1. Top Search + Filter row
    let top_bar = row![
        text("Search:").size(11.5).color(theme::text_secondary()),
        text_input("Filter commands or shortcuts…", &ui.keybind_search)
            .on_input(Message::KeybindSearchChanged)
            .padding([5, 8])
            .size(12)
            .width(Length::Fill)
            .style(theme::input_style(false)),
        text("Filter:").size(11.5).color(theme::text_secondary()),
        pick_list(
            KeybindFilter::ALL,
            Some(ui.keybind_filter),
            Message::KeybindFilterChanged,
        )
        .text_size(11.5)
        .padding([5, 8])
        .width(Length::Fixed(148.0))
        .style(theme::pick_list_style)
        .menu_style(theme::pick_list_menu_style),
    ]
    .spacing(8)
    .align_y(alignment::Vertical::Center);

    // 2. Table header
    let table_header = container(
        row![
            text("COMMAND")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::text_muted())
                .width(Length::Fill),
            text("SHORTCUTS")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::text_muted())
                .width(Length::Fixed(165.0)),
            text("CATEGORY")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::text_muted())
                .width(Length::Fixed(118.0)),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    )
    .padding([6, 10])
    .width(Length::Fill)
    .style(|_| container::Style {
        background: Some(Background::Color(theme::bg_chrome())),
        border: Border {
            color: theme::border_hairline(),
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    });

    // 3. Filtered command rows
    let mut rows_col = column![].spacing(2);
    let mut visible_count = 0usize;
    for &action in ShortcutAction::ALL {
        let bindings = settings.keybinds.bindings_for(action);
        let filter_ok = match ui.keybind_filter {
            KeybindFilter::All => true,
            KeybindFilter::Assigned => !bindings.is_empty(),
            KeybindFilter::NotDefined => bindings.is_empty(),
            KeybindFilter::Category(cat) => action.category() == cat,
        };
        if !filter_ok {
            continue;
        }
        let joined = settings.keybinds.joined_labels(action);
        if !q.is_empty() {
            let name_hit = action.label().to_ascii_lowercase().contains(&q);
            let cat_hit = action.category().label().to_ascii_lowercase().contains(&q);
            let sc_hit = joined.to_ascii_lowercase().contains(&q);
            if !name_hit && !cat_hit && !sc_hit {
                continue;
            }
        }
        visible_count += 1;
        let selected = ui.selected_action == action;
        let sc_display = if joined.is_empty() {
            "—".to_string()
        } else {
            joined
        };

        let row_btn = button(
            row![
                text(action.label())
                    .size(12)
                    .color(theme::text_primary())
                    .width(Length::Fill),
                text(sc_display)
                    .size(11.5)
                    .font(Font::MONOSPACE)
                    .color(if bindings.is_empty() {
                        theme::text_muted()
                    } else if selected {
                        theme::accent_hover()
                    } else {
                        theme::text_primary()
                    })
                    .width(Length::Fixed(165.0)),
                text(action.category().label())
                    .size(11)
                    .color(theme::text_muted())
                    .width(Length::Fixed(118.0)),
            ]
            .spacing(8)
            .align_y(alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .padding([6, 10])
        .style(theme::btn_room_row(selected, false))
        .on_press(Message::SelectKeybindAction(action));

        rows_col = rows_col.push(row_btn);
    }

    if visible_count == 0 {
        rows_col = rows_col.push(
            container(
                text("No commands match the current search or filter.")
                    .size(12)
                    .color(theme::text_muted()),
            )
            .padding(18)
            .width(Length::Fill)
            .center_x(Length::Fill),
        );
    }

    let table_body = container(scrollable(rows_col).height(Length::Fixed(218.0)))
        .padding(4)
        .width(Length::Fill)
        .style(theme::sub_surface);

    // 4. Bottom Assignment Panel (Command chips + Press new keys + Assign / Remove / Reset)
    let cur_bindings = settings.keybinds.bindings_for(ui.selected_action);
    let mut chips_row = row![
        text(ui.selected_action.label())
            .size(12)
            .color(theme::text_primary()),
        text("·").size(12).color(theme::text_muted()),
    ]
    .spacing(6)
    .align_y(alignment::Vertical::Center);

    if cur_bindings.is_empty() {
        chips_row = chips_row.push(
            text("No shortcuts assigned")
                .size(11)
                .color(theme::text_muted()),
        );
    } else {
        for kb in cur_bindings {
            let chip_sel = ui.selected_chip.as_ref() == Some(kb);
            chips_row = chips_row.push(
                button(
                    text(kb.display())
                        .size(11)
                        .font(Font::MONOSPACE)
                        .color(if chip_sel {
                            Color::WHITE
                        } else {
                            theme::text_primary()
                        }),
                )
                .padding([3, 8])
                .style(if chip_sel {
                    theme::btn_primary
                } else {
                    theme::btn_secondary
                })
                .on_press(Message::SelectKeybindChip(kb.clone())),
            );
        }
    }

    let capture_label = if ui.capturing_keybind {
        match &ui.pending_keybind {
            Some(kb) => format!("{}  (press 2nd letter or click Assign)", kb.display()),
            None => "Listening… press key, 2-letter sequence, or Ctrl+Key (Esc stops)".into(),
        }
    } else if let Some(kb) = &ui.pending_keybind {
        kb.display()
    } else {
        "Click here, then press new keys…".into()
    };

    let capture_btn = button(
        text(capture_label)
            .size(12)
            .font(if ui.pending_keybind.is_some() {
                Font::MONOSPACE
            } else {
                Font::DEFAULT
            })
            .color(if ui.capturing_keybind {
                theme::accent_hover()
            } else if ui.pending_keybind.is_some() {
                theme::text_primary()
            } else {
                theme::text_muted()
            }),
    )
    .width(Length::Fill)
    .padding([7, 10])
    .style(move |_th, status| {
        let p = theme::palette();
        button::Style {
            background: Some(Background::Color(if p.is_light {
                Color::WHITE
            } else {
                p.bg_deep
            })),
            text_color: p.text_primary,
            border: Border {
                color: if ui.capturing_keybind {
                    p.accent_hover
                } else if matches!(status, button::Status::Hovered) {
                    p.text_secondary
                } else {
                    p.border_hairline
                },
                width: if ui.capturing_keybind { 1.8 } else { 1.0 },
                radius: 4.0.into(),
            },
            ..Default::default()
        }
    })
    .on_press(Message::ToggleKeybindCapture);

    let can_assign = ui
        .pending_keybind
        .as_ref()
        .is_some_and(Keybind::is_valid);
    let can_remove = !cur_bindings.is_empty();

    let conflicts: Vec<ShortcutAction> = ui
        .pending_keybind
        .as_ref()
        .map(|kb| settings.keybinds.conflicts_for(kb, ui.selected_action))
        .unwrap_or_default();

    let mut assign_box = column![
        chips_row,
        row![
            text("Press new keys:")
                .size(11.5)
                .color(theme::text_secondary()),
            capture_btn,
            button(text("Clear").size(11))
                .padding([6, 9])
                .style(theme::btn_ghost)
                .on_press_maybe(
                    (ui.pending_keybind.is_some() || ui.capturing_keybind)
                        .then_some(Message::ClearCapturedKeybind)
                ),
            button(text("Assign").size(11.5).color(if can_assign {
                Color::WHITE
            } else {
                theme::text_muted()
            }))
            .padding([6, 14])
            .style(theme::btn_primary)
            .on_press_maybe(can_assign.then_some(Message::AssignCapturedKeybind)),
        ]
        .spacing(7)
        .align_y(alignment::Vertical::Center),
    ]
    .spacing(7);

    if !conflicts.is_empty() {
        let names: Vec<&str> = conflicts.iter().map(|a| a.label()).collect();
        assign_box = assign_box.push(
            text(format!(
                "Already assigned to: {} — clicking Assign will move it here.",
                names.join(", ")
            ))
            .size(11)
            .color(theme::drift_amber_text()),
        );
    }

    assign_box = assign_box.push(
        row![
            button(text("Remove Shortcut").size(11.5))
                .padding([5, 11])
                .style(theme::btn_danger)
                .on_press_maybe(can_remove.then_some(Message::RemoveSelectedKeybind)),
            button(text("Reset Command").size(11.5))
                .padding([5, 11])
                .style(theme::btn_secondary)
                .on_press(Message::ResetSelectedKeybind),
            space::horizontal(),
            button(text("Reset All Defaults").size(11.5))
                .padding([5, 11])
                .style(theme::btn_secondary)
                .on_press(Message::ResetAllKeybinds),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center),
    );

    column![
        top_bar,
        table_header,
        table_body,
        container(assign_box)
            .padding(10)
            .width(Length::Fill)
            .style(theme::sub_surface),
    ]
    .spacing(7)
    .height(Length::Fill)
    .into()
}
