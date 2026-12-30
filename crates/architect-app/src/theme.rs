//! "The Drafting Desk" design system for Architect.io.
//!
//! Deep graphite architectural desk chrome surrounding an unbounded warm drafting-paper
//! canvas (`#F7F6F1`) with crisp ink (`#1B2530`), blueprint-blue accent (`#3E6FA8`),
//! lock-exact green (`#2F6B4F`), drift amber (`#9A6410`), and snap teal (`#0F6F7E`).

use architect_core::color::hex_to_rgb;
use architect_core::editor::ToastLevel;
use iced::overlay::menu;
use iced::widget::{button, checkbox, container, pick_list, text_editor, text_input, toggler};
use iced::{Background, Border, Color, Shadow, Theme, Vector};

// --- Graphite Desk Chrome ---
pub const BG_DEEP: Color = Color::from_rgb(0.086, 0.102, 0.125); // #161A20
pub const BG_CHROME: Color = Color::from_rgb(0.106, 0.122, 0.149); // #1B1F26
pub const BG_PANEL: Color = Color::from_rgb(0.133, 0.149, 0.180); // #22262E
pub const BG_SURFACE: Color = Color::from_rgb(0.165, 0.184, 0.220); // #2A2F38
pub const BG_SURFACE_HOVER: Color = Color::from_rgb(0.204, 0.227, 0.271); // #343A45
pub const BORDER_HAIRLINE: Color = Color::from_rgb(0.216, 0.243, 0.290); // #373E4A
pub const BORDER_SUBTLE: Color = Color::from_rgb(0.165, 0.188, 0.227); // #2A303A

// --- Typography on Chrome ---
pub const TEXT_PRIMARY: Color = Color::from_rgb(0.902, 0.918, 0.941); // #E6EAF0
pub const TEXT_SECONDARY: Color = Color::from_rgb(0.627, 0.667, 0.725); // #A0AAB9
pub const TEXT_MUTED: Color = Color::from_rgb(0.459, 0.502, 0.569); // #758091

// --- Drafting Paper & Ink ---
pub const PAPER: Color = Color::from_rgb(0.969, 0.965, 0.945); // #F7F6F1
pub const INK: Color = Color::from_rgb(0.106, 0.145, 0.188); // #1B2530
pub const INK_MUTED: Color = Color::from_rgb(0.322, 0.380, 0.427); // #52616D
pub const GRID_MINOR: Color = Color::from_rgb(0.902, 0.890, 0.855); // #E6E3DA
pub const GRID_MAJOR: Color = Color::from_rgb(0.816, 0.796, 0.753); // #D0CBC0
pub const ORIGIN_CROSS: Color = Color::from_rgb(0.680, 0.665, 0.630);

// --- Blueprint Accent & Semantic Status ---
pub const ACCENT: Color = Color::from_rgb(0.243, 0.435, 0.659); // #3E6FA8
pub const ACCENT_HOVER: Color = Color::from_rgb(0.302, 0.510, 0.753); // #4D82C0
pub const ACCENT_SOFT: Color = Color::from_rgba(0.243, 0.435, 0.659, 0.22);
pub const SELECTION_WASH: Color = Color::from_rgba(0.243, 0.435, 0.659, 0.14);

pub const LOCK_GREEN: Color = Color::from_rgb(0.184, 0.420, 0.310); // #2F6B4F
pub const LOCK_GREEN_LIGHT: Color = Color::from_rgb(0.353, 0.741, 0.553); // #5ABD8D

pub const DRIFT_AMBER: Color = Color::from_rgb(0.604, 0.392, 0.063); // #9A6410
pub const DRIFT_AMBER_LIGHT: Color = Color::from_rgb(0.910, 0.698, 0.290); // #E8B24A

pub const SNAP_TEAL: Color = Color::from_rgb(0.059, 0.435, 0.494); // #0F6F7E

pub const DANGER_RED: Color = Color::from_rgb(0.663, 0.231, 0.165); // #A93B2A
pub const DANGER_RED_HOVER: Color = Color::from_rgb(0.757, 0.275, 0.204); // #C14634
pub const DANGER_RED_LIGHT: Color = Color::from_rgb(0.925, 0.451, 0.388); // #EC7363
pub const DANGER_BG: Color = Color::from_rgb(0.255, 0.125, 0.122);

pub fn hex_to_color(hex: &str) -> Color {
    if let Some((r, g, b)) = hex_to_rgb(hex) {
        Color::from_rgb8(r, g, b)
    } else {
        PAPER
    }
}

pub fn drafting_desk_theme() -> Theme {
    Theme::custom(
        "Drafting Desk".to_string(),
        iced::theme::Palette {
            background: BG_DEEP,
            text: TEXT_PRIMARY,
            primary: ACCENT,
            success: LOCK_GREEN_LIGHT,
            warning: DRIFT_AMBER_LIGHT,
            danger: DANGER_RED_LIGHT,
        },
    )
}

// --- Containers ---

pub fn deep_bg(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_DEEP)),
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn header_bar(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_CHROME)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

pub fn hairline_divider(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BORDER_HAIRLINE)),
        ..Default::default()
    }
}

pub fn tool_rail(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_DEEP)),
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn inspector_panel(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_PANEL)),
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn status_bar(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_CHROME)),
        text_color: Some(TEXT_SECONDARY),
        ..Default::default()
    }
}

pub fn card_surface(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_PANEL)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn sub_surface(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SURFACE)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub fn pill_badge(bg: Color, border_color: Color, text_color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(text_color),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn modal_backdrop(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.04, 0.05, 0.07, 0.72))),
        ..Default::default()
    }
}

pub fn modal_card(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_PANEL)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.55),
            offset: Vector::new(0.0, 12.0),
            blur_radius: 28.0,
        },
        ..Default::default()
    }
}

pub fn empty_floor_card(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.969, 0.965, 0.945, 0.96))),
        text_color: Some(INK),
        border: Border {
            color: GRID_MAJOR,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.106, 0.145, 0.188, 0.12),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 20.0,
        },
        ..Default::default()
    }
}

pub fn toast_card(level: ToastLevel) -> impl Fn(&Theme) -> container::Style {
    move |_theme| {
        let (bg, border, fg) = match level {
            ToastLevel::Info => (BG_CHROME, BORDER_HAIRLINE, TEXT_PRIMARY),
            ToastLevel::Success => (Color::from_rgb(0.118, 0.227, 0.176), LOCK_GREEN_LIGHT, TEXT_PRIMARY),
            ToastLevel::Warning => (Color::from_rgb(0.267, 0.200, 0.082), DRIFT_AMBER_LIGHT, TEXT_PRIMARY),
            ToastLevel::Error => (DANGER_BG, DANGER_RED_LIGHT, TEXT_PRIMARY),
        };
        container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(fg),
            border: Border {
                color: border,
                width: 1.0,
                radius: 8.0.into(),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
                offset: Vector::new(0.0, 4.0),
                blur_radius: 14.0,
            },
            ..Default::default()
        }
    }
}

pub fn tooltip_box(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_DEEP)),
        text_color: Some(TEXT_PRIMARY),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 5.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.4),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
        ..Default::default()
    }
}

// --- Buttons ---

pub fn btn_primary(_theme: &Theme, status: button::Status) -> button::Style {
    let (bg, text) = match status {
        button::Status::Active => (ACCENT, Color::WHITE),
        button::Status::Hovered => (ACCENT_HOVER, Color::WHITE),
        button::Status::Pressed => (Color::from_rgb(0.20, 0.37, 0.57), Color::WHITE),
        button::Status::Disabled => (BG_SURFACE, TEXT_MUTED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border {
            color: if matches!(status, button::Status::Disabled) {
                BORDER_SUBTLE
            } else {
                ACCENT_HOVER
            },
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_secondary(_theme: &Theme, status: button::Status) -> button::Style {
    let (bg, border, text) = match status {
        button::Status::Active => (BG_SURFACE, BORDER_HAIRLINE, TEXT_PRIMARY),
        button::Status::Hovered => (BG_SURFACE_HOVER, ACCENT, TEXT_PRIMARY),
        button::Status::Pressed => (BG_CHROME, ACCENT, TEXT_PRIMARY),
        button::Status::Disabled => (BG_CHROME, BORDER_SUBTLE, TEXT_MUTED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border {
            color: border,
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}

/// Dark slate Properties-panel Apply button matching the Drafting Desk surface button aesthetic.
pub fn btn_apply_panel(_theme: &Theme, status: button::Status) -> button::Style {
    let (bg, border, text) = match status {
        button::Status::Active => (
            Color::from_rgb(0.184, 0.208, 0.247),
            Color::from_rgb(0.302, 0.341, 0.404),
            Color::WHITE,
        ),
        button::Status::Hovered => (
            Color::from_rgb(0.227, 0.255, 0.302),
            ACCENT_HOVER,
            Color::WHITE,
        ),
        button::Status::Pressed => (BG_CHROME, ACCENT, TEXT_PRIMARY),
        button::Status::Disabled => (BG_CHROME, BORDER_SUBTLE, TEXT_MUTED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border {
            color: border,
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_paper_action(_theme: &Theme, status: button::Status) -> button::Style {
    let (bg, border, text) = match status {
        button::Status::Active => (Color::WHITE, GRID_MAJOR, INK),
        button::Status::Hovered => (Color::from_rgb(0.93, 0.96, 1.0), ACCENT, ACCENT),
        button::Status::Pressed => (Color::from_rgb(0.88, 0.93, 0.98), ACCENT, ACCENT),
        button::Status::Disabled => (PAPER, GRID_MINOR, INK_MUTED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border {
            color: border,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_ghost(_theme: &Theme, status: button::Status) -> button::Style {
    let (bg, text) = match status {
        button::Status::Active => (Color::TRANSPARENT, TEXT_SECONDARY),
        button::Status::Hovered => (BG_SURFACE, TEXT_PRIMARY),
        button::Status::Pressed => (BG_SURFACE_HOVER, TEXT_PRIMARY),
        button::Status::Disabled => (Color::TRANSPARENT, TEXT_MUTED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_danger(_theme: &Theme, status: button::Status) -> button::Style {
    let (bg, border, text) = match status {
        button::Status::Active => (DANGER_BG, DANGER_RED, DANGER_RED_LIGHT),
        button::Status::Hovered => (DANGER_RED, DANGER_RED_HOVER, Color::WHITE),
        button::Status::Pressed => (DANGER_RED_HOVER, DANGER_RED_HOVER, Color::WHITE),
        button::Status::Disabled => (BG_CHROME, BORDER_SUBTLE, TEXT_MUTED),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border {
            color: border,
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_tool(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border, text) = if active {
            (ACCENT, ACCENT_HOVER, Color::WHITE)
        } else {
            match status {
                button::Status::Hovered => (BG_SURFACE, BORDER_HAIRLINE, TEXT_PRIMARY),
                button::Status::Pressed => (BG_SURFACE_HOVER, ACCENT, TEXT_PRIMARY),
                _ => (Color::TRANSPARENT, Color::TRANSPARENT, TEXT_SECONDARY),
            }
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: text,
            border: Border {
                color: border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn btn_floor_tab(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border, text) = if active {
            (BG_SURFACE_HOVER, ACCENT, TEXT_PRIMARY)
        } else {
            match status {
                button::Status::Hovered => (BG_SURFACE, BORDER_HAIRLINE, TEXT_PRIMARY),
                _ => (Color::TRANSPARENT, BORDER_SUBTLE, TEXT_SECONDARY),
            }
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: text,
            border: Border {
                color: border,
                width: 1.0,
                radius: 5.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn btn_room_row(selected: bool, hovered: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border) = if selected {
            (ACCENT_SOFT, ACCENT)
        } else if hovered || matches!(status, button::Status::Hovered) {
            (BG_SURFACE, BORDER_HAIRLINE)
        } else {
            (Color::TRANSPARENT, Color::TRANSPARENT)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: TEXT_PRIMARY,
            border: Border {
                color: border,
                width: 1.0,
                radius: 5.0.into(),
            },
            ..Default::default()
        }
    }
}

pub fn btn_swatch(
    fill: Color,
    active: bool,
    dashed_none: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let border_col = if active {
            Color::WHITE
        } else if matches!(status, button::Status::Hovered) {
            ACCENT_HOVER
        } else if dashed_none {
            TEXT_MUTED
        } else {
            BORDER_HAIRLINE
        };
        button::Style {
            background: Some(Background::Color(fill)),
            text_color: INK,
            border: Border {
                color: border_col,
                width: if active { 2.0 } else { 1.0 },
                radius: 4.0.into(),
            },
            ..Default::default()
        }
    }
}

// --- Inputs, Pick Lists, Checkboxes, Togglers ---

pub fn input_style(invalid: bool) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let border_color = if invalid {
            DANGER_RED_LIGHT
        } else {
            match status {
                text_input::Status::Focused { .. } => ACCENT_HOVER,
                text_input::Status::Hovered => TEXT_MUTED,
                text_input::Status::Disabled => BORDER_SUBTLE,
                text_input::Status::Active => BORDER_HAIRLINE,
            }
        };
        text_input::Style {
            background: Background::Color(if matches!(status, text_input::Status::Disabled) {
                BG_CHROME
            } else {
                BG_DEEP
            }),
            border: Border {
                color: border_color,
                width: if invalid || matches!(status, text_input::Status::Focused { .. }) {
                    1.5
                } else {
                    1.0
                },
                radius: 4.0.into(),
            },
            icon: TEXT_SECONDARY,
            placeholder: TEXT_MUTED,
            value: if matches!(status, text_input::Status::Disabled) {
                TEXT_MUTED
            } else {
                TEXT_PRIMARY
            },
            selection: ACCENT_SOFT,
        }
    }
}

pub fn paper_input_style(_theme: &Theme, _status: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::WHITE),
        border: Border {
            color: ACCENT,
            width: 2.0,
            radius: 4.0.into(),
        },
        icon: INK_MUTED,
        placeholder: INK_MUTED,
        value: INK,
        selection: SELECTION_WASH,
    }
}

pub fn text_editor_style(
    _theme: &Theme,
    status: text_editor::Status,
) -> text_editor::Style {
    let border_col = match status {
        text_editor::Status::Focused { .. } => ACCENT_HOVER,
        text_editor::Status::Hovered => TEXT_MUTED,
        _ => BORDER_HAIRLINE,
    };
    text_editor::Style {
        background: Background::Color(BG_DEEP),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 4.0.into(),
        },
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: ACCENT_SOFT,
    }
}

pub fn paper_text_editor_style(
    _theme: &Theme,
    _status: text_editor::Status,
) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(Color::WHITE),
        border: Border {
            color: ACCENT,
            width: 1.5,
            radius: 4.0.into(),
        },
        placeholder: INK_MUTED,
        value: INK,
        selection: SELECTION_WASH,
    }
}

pub fn pick_list_style(_theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let border_color = match status {
        pick_list::Status::Active => BORDER_HAIRLINE,
        pick_list::Status::Hovered | pick_list::Status::Opened { .. } => ACCENT_HOVER,
    };
    pick_list::Style {
        text_color: TEXT_PRIMARY,
        placeholder_color: TEXT_MUTED,
        handle_color: TEXT_SECONDARY,
        background: Background::Color(BG_SURFACE),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 4.0.into(),
        },
    }
}

pub fn pick_list_menu_style(_theme: &Theme) -> menu::Style {
    menu::Style {
        background: Background::Color(BG_PANEL),
        border: Border {
            color: BORDER_HAIRLINE,
            width: 1.0,
            radius: 5.0.into(),
        },
        text_color: TEXT_PRIMARY,
        selected_text_color: Color::WHITE,
        selected_background: Background::Color(ACCENT),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 12.0,
        },
    }
}

pub fn checkbox_style(_theme: &Theme, status: checkbox::Status) -> checkbox::Style {
    let (is_checked, disabled, hovered) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, false, true),
        checkbox::Status::Disabled { is_checked } => (is_checked, true, false),
    };
    checkbox::Style {
        background: Background::Color(if is_checked {
            if disabled { BORDER_HAIRLINE } else { ACCENT }
        } else {
            BG_DEEP
        }),
        icon_color: if disabled { TEXT_MUTED } else { Color::WHITE },
        border: Border {
            color: if is_checked {
                ACCENT_HOVER
            } else if hovered {
                TEXT_SECONDARY
            } else {
                BORDER_HAIRLINE
            },
            width: 1.0,
            radius: 3.0.into(),
        },
        text_color: Some(if disabled { TEXT_MUTED } else { TEXT_PRIMARY }),
    }
}

pub fn toggler_style(_theme: &Theme, status: toggler::Status) -> toggler::Style {
    let (is_toggled, disabled) = match status {
        toggler::Status::Active { is_toggled } | toggler::Status::Hovered { is_toggled } => {
            (is_toggled, false)
        }
        toggler::Status::Disabled { is_toggled } => (is_toggled, true),
    };
    toggler::Style {
        background: Background::Color(if is_toggled {
            LOCK_GREEN
        } else {
            BG_DEEP
        }),
        background_border_width: 1.0,
        background_border_color: if is_toggled {
            LOCK_GREEN_LIGHT
        } else {
            BORDER_HAIRLINE
        },
        foreground: Background::Color(if disabled {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        }),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(if disabled { TEXT_MUTED } else { TEXT_PRIMARY }),
        border_radius: None,
        padding_ratio: 0.14,
    }
}
