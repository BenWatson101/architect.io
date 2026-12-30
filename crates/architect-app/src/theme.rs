//! "The Drafting Desk" design system for Architect.io.
//!
//! Supports multiple dynamic UI themes (Graphite Dark, Studio Light, Midnight Slate, Warm Linen)
//! plus customizable drafting canvas colours with automatic grid/ink contrast adaptation.

use architect_core::color::{hex_to_rgb, relative_luminance};
use architect_core::editor::ToastLevel;
use architect_core::model::UiTheme;
use iced::overlay::menu;
use iced::widget::{button, checkbox, container, pick_list, text_editor, text_input, toggler};
use iced::{Background, Border, Color, Shadow, Theme, Vector};
use std::sync::atomic::{AtomicU8, Ordering};

// --- Default Drafting Paper & Semantic Constants (used by Canvas / Export / Thumbnails) ---
pub const PAPER: Color = Color::from_rgb(0.969, 0.965, 0.945); // #F7F6F1
pub const INK: Color = Color::from_rgb(0.106, 0.145, 0.188); // #1B2530
pub const INK_MUTED: Color = Color::from_rgb(0.322, 0.380, 0.427); // #52616D
pub const GRID_MINOR: Color = Color::from_rgb(0.902, 0.890, 0.855); // #E6E3DA
pub const GRID_MAJOR: Color = Color::from_rgb(0.816, 0.796, 0.753); // #D0CBC0
pub const ORIGIN_CROSS: Color = Color::from_rgb(0.680, 0.665, 0.630);

pub const ACCENT: Color = Color::from_rgb(0.243, 0.435, 0.659); // #3E6FA8
pub const ACCENT_HOVER: Color = Color::from_rgb(0.302, 0.510, 0.753); // #4D82C0
pub const SELECTION_WASH: Color = Color::from_rgba(0.243, 0.435, 0.659, 0.14);

pub const LOCK_GREEN: Color = Color::from_rgb(0.184, 0.420, 0.310); // #2F6B4F
pub const DRIFT_AMBER: Color = Color::from_rgb(0.604, 0.392, 0.063); // #9A6410
pub const SNAP_TEAL: Color = Color::from_rgb(0.059, 0.435, 0.494); // #0F6F7E

pub const DANGER_RED: Color = Color::from_rgb(0.663, 0.231, 0.165); // #A93B2A

#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub bg_deep: Color,
    pub bg_chrome: Color,
    pub bg_panel: Color,
    pub bg_surface: Color,
    pub bg_surface_hover: Color,
    pub border_hairline: Color,
    pub border_subtle: Color,

    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,

    pub accent: Color,
    pub accent_hover: Color,
    pub accent_pressed: Color,
    pub accent_soft: Color,

    pub lock_green: Color,
    pub lock_green_text: Color,
    pub lock_green_bg: Color,

    pub drift_amber: Color,
    pub drift_amber_text: Color,
    pub drift_amber_bg: Color,

    pub danger_red: Color,
    pub danger_red_hover: Color,
    pub danger_text: Color,
    pub danger_bg: Color,

    pub osnap_amber: Color,
    pub backdrop: Color,
    pub shadow_alpha: f32,

    pub apply_bg: Color,
    pub apply_hover: Color,
    pub apply_border: Color,
    pub apply_text: Color,

    pub is_light: bool,
}

const DARK_PALETTE: UiPalette = UiPalette {
    bg_deep: Color::from_rgb(0.086, 0.102, 0.125),          // #161A20
    bg_chrome: Color::from_rgb(0.106, 0.122, 0.149),        // #1B1F26
    bg_panel: Color::from_rgb(0.133, 0.149, 0.180),         // #22262E
    bg_surface: Color::from_rgb(0.165, 0.184, 0.220),       // #2A2F38
    bg_surface_hover: Color::from_rgb(0.204, 0.227, 0.271), // #343A45
    border_hairline: Color::from_rgb(0.216, 0.243, 0.290),  // #373E4A
    border_subtle: Color::from_rgb(0.165, 0.188, 0.227),    // #2A303A

    text_primary: Color::from_rgb(0.902, 0.918, 0.941),     // #E6EAF0
    text_secondary: Color::from_rgb(0.627, 0.667, 0.725),   // #A0AAB9
    text_muted: Color::from_rgb(0.459, 0.502, 0.569),       // #758091

    accent: Color::from_rgb(0.243, 0.435, 0.659),           // #3E6FA8
    accent_hover: Color::from_rgb(0.302, 0.510, 0.753),     // #4D82C0
    accent_pressed: Color::from_rgb(0.200, 0.370, 0.570),
    accent_soft: Color::from_rgba(0.243, 0.435, 0.659, 0.22),

    lock_green: Color::from_rgb(0.184, 0.420, 0.310),
    lock_green_text: Color::from_rgb(0.353, 0.741, 0.553),
    lock_green_bg: Color::from_rgb(0.110, 0.215, 0.165),

    drift_amber: Color::from_rgb(0.604, 0.392, 0.063),
    drift_amber_text: Color::from_rgb(0.910, 0.698, 0.290),
    drift_amber_bg: Color::from_rgb(0.255, 0.195, 0.085),

    danger_red: Color::from_rgb(0.663, 0.231, 0.165),
    danger_red_hover: Color::from_rgb(0.757, 0.275, 0.204),
    danger_text: Color::from_rgb(0.925, 0.451, 0.388),
    danger_bg: Color::from_rgb(0.255, 0.125, 0.122),

    osnap_amber: Color::from_rgb(0.910, 0.698, 0.290),
    backdrop: Color::from_rgba(0.04, 0.05, 0.07, 0.72),
    shadow_alpha: 0.50,

    apply_bg: Color::from_rgb(0.184, 0.208, 0.247),
    apply_hover: Color::from_rgb(0.227, 0.255, 0.302),
    apply_border: Color::from_rgb(0.302, 0.341, 0.404),
    apply_text: Color::WHITE,

    is_light: false,
};

const LIGHT_PALETTE: UiPalette = UiPalette {
    bg_deep: Color::from_rgb(0.898, 0.914, 0.937),          // #E5E9EF
    bg_chrome: Color::from_rgb(0.953, 0.961, 0.976),        // #F3F5F9
    bg_panel: Color::from_rgb(0.980, 0.984, 0.992),         // #FAFBFD
    bg_surface: Color::from_rgb(0.918, 0.929, 0.949),       // #EAEDF2
    bg_surface_hover: Color::from_rgb(0.867, 0.886, 0.922), // #DDE2EB
    border_hairline: Color::from_rgb(0.788, 0.816, 0.863),  // #C9D0DC
    border_subtle: Color::from_rgb(0.863, 0.882, 0.914),    // #DCE1E9

    text_primary: Color::from_rgb(0.098, 0.133, 0.180),     // #19222E
    text_secondary: Color::from_rgb(0.278, 0.333, 0.412),   // #475569
    text_muted: Color::from_rgb(0.416, 0.471, 0.549),       // #6A788C

    accent: Color::from_rgb(0.180, 0.376, 0.608),           // #2E609B
    accent_hover: Color::from_rgb(0.227, 0.443, 0.690),     // #3A71B0
    accent_pressed: Color::from_rgb(0.145, 0.314, 0.514),
    accent_soft: Color::from_rgba(0.180, 0.376, 0.608, 0.14),

    lock_green: Color::from_rgb(0.165, 0.435, 0.306),
    lock_green_text: Color::from_rgb(0.118, 0.408, 0.275),
    lock_green_bg: Color::from_rgb(0.875, 0.949, 0.910),

    drift_amber: Color::from_rgb(0.686, 0.435, 0.055),
    drift_amber_text: Color::from_rgb(0.588, 0.353, 0.024),
    drift_amber_bg: Color::from_rgb(0.988, 0.949, 0.867),

    danger_red: Color::from_rgb(0.718, 0.216, 0.165),
    danger_red_hover: Color::from_rgb(0.804, 0.251, 0.196),
    danger_text: Color::from_rgb(0.690, 0.165, 0.125),
    danger_bg: Color::from_rgb(0.984, 0.914, 0.906),

    osnap_amber: Color::from_rgb(0.710, 0.435, 0.035),
    backdrop: Color::from_rgba(0.08, 0.11, 0.15, 0.45),
    shadow_alpha: 0.18,

    apply_bg: Color::from_rgb(0.180, 0.376, 0.608),
    apply_hover: Color::from_rgb(0.227, 0.443, 0.690),
    apply_border: Color::from_rgb(0.145, 0.314, 0.514),
    apply_text: Color::WHITE,

    is_light: true,
};

const MIDNIGHT_PALETTE: UiPalette = UiPalette {
    bg_deep: Color::from_rgb(0.051, 0.063, 0.090),          // #0D1017
    bg_chrome: Color::from_rgb(0.071, 0.090, 0.133),        // #121722
    bg_panel: Color::from_rgb(0.090, 0.118, 0.173),         // #171E2C
    bg_surface: Color::from_rgb(0.118, 0.153, 0.220),       // #1E2738
    bg_surface_hover: Color::from_rgb(0.157, 0.200, 0.282), // #283348
    border_hairline: Color::from_rgb(0.176, 0.224, 0.310),  // #2D394F
    border_subtle: Color::from_rgb(0.125, 0.161, 0.231),    // #20293B

    text_primary: Color::from_rgb(0.933, 0.949, 0.973),     // #EEF2F8
    text_secondary: Color::from_rgb(0.624, 0.690, 0.788),   // #9FB0C9
    text_muted: Color::from_rgb(0.431, 0.494, 0.588),       // #6E7E96

    accent: Color::from_rgb(0.267, 0.525, 0.859),           // #4486DB
    accent_hover: Color::from_rgb(0.341, 0.600, 0.929),     // #5799ED
    accent_pressed: Color::from_rgb(0.208, 0.435, 0.741),
    accent_soft: Color::from_rgba(0.267, 0.525, 0.859, 0.24),

    lock_green: Color::from_rgb(0.173, 0.447, 0.329),
    lock_green_text: Color::from_rgb(0.369, 0.796, 0.604),
    lock_green_bg: Color::from_rgb(0.082, 0.204, 0.157),

    drift_amber: Color::from_rgb(0.635, 0.420, 0.071),
    drift_amber_text: Color::from_rgb(0.949, 0.737, 0.319),
    drift_amber_bg: Color::from_rgb(0.243, 0.180, 0.075),

    danger_red: Color::from_rgb(0.706, 0.235, 0.184),
    danger_red_hover: Color::from_rgb(0.808, 0.282, 0.224),
    danger_text: Color::from_rgb(0.957, 0.486, 0.431),
    danger_bg: Color::from_rgb(0.255, 0.110, 0.118),

    osnap_amber: Color::from_rgb(0.949, 0.737, 0.319),
    backdrop: Color::from_rgba(0.02, 0.03, 0.05, 0.76),
    shadow_alpha: 0.60,

    apply_bg: Color::from_rgb(0.145, 0.192, 0.278),
    apply_hover: Color::from_rgb(0.192, 0.247, 0.349),
    apply_border: Color::from_rgb(0.267, 0.337, 0.459),
    apply_text: Color::WHITE,

    is_light: false,
};

const WARM_SAND_PALETTE: UiPalette = UiPalette {
    bg_deep: Color::from_rgb(0.910, 0.890, 0.855),          // #E8E3DA
    bg_chrome: Color::from_rgb(0.957, 0.945, 0.918),        // #F4F1EA
    bg_panel: Color::from_rgb(0.984, 0.976, 0.957),         // #FBF9F4
    bg_surface: Color::from_rgb(0.925, 0.906, 0.867),       // #ECE7DD
    bg_surface_hover: Color::from_rgb(0.878, 0.855, 0.808), // #E0DACE
    border_hairline: Color::from_rgb(0.800, 0.773, 0.722),  // #CCC5B8
    border_subtle: Color::from_rgb(0.875, 0.851, 0.808),    // #DFD9CE

    text_primary: Color::from_rgb(0.149, 0.133, 0.114),     // #26221D
    text_secondary: Color::from_rgb(0.349, 0.319, 0.278),   // #595147
    text_muted: Color::from_rgb(0.494, 0.459, 0.412),       // #7E7569

    accent: Color::from_rgb(0.200, 0.388, 0.569),           // #336391
    accent_hover: Color::from_rgb(0.251, 0.455, 0.651),     // #4074A6
    accent_pressed: Color::from_rgb(0.161, 0.322, 0.478),
    accent_soft: Color::from_rgba(0.200, 0.388, 0.569, 0.15),

    lock_green: Color::from_rgb(0.180, 0.427, 0.302),
    lock_green_text: Color::from_rgb(0.133, 0.388, 0.263),
    lock_green_bg: Color::from_rgb(0.882, 0.941, 0.902),

    drift_amber: Color::from_rgb(0.651, 0.408, 0.055),
    drift_amber_text: Color::from_rgb(0.561, 0.333, 0.024),
    drift_amber_bg: Color::from_rgb(0.984, 0.941, 0.847),

    danger_red: Color::from_rgb(0.690, 0.220, 0.165),
    danger_red_hover: Color::from_rgb(0.776, 0.255, 0.196),
    danger_text: Color::from_rgb(0.659, 0.173, 0.125),
    danger_bg: Color::from_rgb(0.976, 0.906, 0.894),

    osnap_amber: Color::from_rgb(0.678, 0.412, 0.035),
    backdrop: Color::from_rgba(0.12, 0.10, 0.08, 0.44),
    shadow_alpha: 0.18,

    apply_bg: Color::from_rgb(0.200, 0.388, 0.569),
    apply_hover: Color::from_rgb(0.251, 0.455, 0.651),
    apply_border: Color::from_rgb(0.161, 0.322, 0.478),
    apply_text: Color::WHITE,

    is_light: true,
};

static ACTIVE_UI_THEME: AtomicU8 = AtomicU8::new(0);

pub fn set_active_theme(t: UiTheme) {
    ACTIVE_UI_THEME.store(t.to_u8(), Ordering::Relaxed);
}

pub fn active_theme() -> UiTheme {
    UiTheme::from_u8(ACTIVE_UI_THEME.load(Ordering::Relaxed))
}

pub fn palette_for(t: UiTheme) -> &'static UiPalette {
    match t {
        UiTheme::Dark => &DARK_PALETTE,
        UiTheme::Light => &LIGHT_PALETTE,
        UiTheme::Midnight => &MIDNIGHT_PALETTE,
        UiTheme::WarmSand => &WARM_SAND_PALETTE,
    }
}

pub fn palette() -> &'static UiPalette {
    palette_for(active_theme())
}

// --- Live Dynamic Chrome Color Accessors ---
pub fn bg_deep() -> Color { palette().bg_deep }
pub fn bg_chrome() -> Color { palette().bg_chrome }
pub fn bg_surface() -> Color { palette().bg_surface }
pub fn border_hairline() -> Color { palette().border_hairline }
pub fn text_primary() -> Color { palette().text_primary }
pub fn text_secondary() -> Color { palette().text_secondary }
pub fn text_muted() -> Color { palette().text_muted }
pub fn accent() -> Color { palette().accent }
pub fn accent_hover() -> Color { palette().accent_hover }
pub fn lock_green_text() -> Color { palette().lock_green_text }
pub fn lock_green_bg() -> Color { palette().lock_green_bg }
pub fn drift_amber_text() -> Color { palette().drift_amber_text }
pub fn drift_amber_bg() -> Color { palette().drift_amber_bg }
pub fn danger_text() -> Color { palette().danger_text }
pub fn osnap_amber() -> Color { palette().osnap_amber }

pub fn hex_to_color(hex: &str) -> Color {
    if let Some((r, g, b)) = hex_to_rgb(hex) {
        Color::from_rgb8(r, g, b)
    } else {
        PAPER
    }
}

fn mix_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color::from_rgb(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
    )
}

/// Contrast-aware drafting canvas colour set derived from the user's chosen canvas background hex.
#[derive(Debug, Clone, Copy)]
pub struct CanvasPalette {
    pub bg: Color,
    pub grid_minor: Color,
    pub grid_major: Color,
    pub origin_cross: Color,
    pub ink: Color,
    pub ink_muted: Color,
    pub trace_stroke: Color,
    pub trace_text: Color,
}

impl CanvasPalette {
    pub fn from_hex(hex: &str) -> Self {
        let (r, g, b) = hex_to_rgb(hex).unwrap_or((247, 246, 241));
        let bg = Color::from_rgb8(r, g, b);
        let lum = relative_luminance(r, g, b);
        let is_dark = lum < 0.25;

        if is_dark {
            let ink = Color::from_rgb(0.898, 0.925, 0.961); // #E5ECF5
            let ink_muted = Color::from_rgb(0.663, 0.722, 0.796); // #A9B8CB
            Self {
                bg,
                grid_minor: mix_color(bg, Color::WHITE, 0.075),
                grid_major: mix_color(bg, Color::WHITE, 0.165),
                origin_cross: mix_color(bg, Color::WHITE, 0.34),
                ink,
                ink_muted,
                trace_stroke: Color::from_rgba(ink.r, ink.g, ink.b, 0.28),
                trace_text: Color::from_rgba(ink.r, ink.g, ink.b, 0.34),
            }
        } else {
            // Preserve the exact classic Warm Drafting Paper grid tones when default `#F7F6F1` is active.
            if (r, g, b) == (247, 246, 241) {
                Self {
                    bg: PAPER,
                    grid_minor: GRID_MINOR,
                    grid_major: GRID_MAJOR,
                    origin_cross: ORIGIN_CROSS,
                    ink: INK,
                    ink_muted: INK_MUTED,
                    trace_stroke: Color::from_rgba(0.106, 0.145, 0.188, 0.24),
                    trace_text: Color::from_rgba(0.106, 0.145, 0.188, 0.28),
                }
            } else {
                Self {
                    bg,
                    grid_minor: mix_color(bg, INK, 0.075),
                    grid_major: mix_color(bg, INK, 0.165),
                    origin_cross: mix_color(bg, INK, 0.32),
                    ink: INK,
                    ink_muted: INK_MUTED,
                    trace_stroke: Color::from_rgba(0.106, 0.145, 0.188, 0.24),
                    trace_text: Color::from_rgba(0.106, 0.145, 0.188, 0.28),
                }
            }
        }
    }
}

/// Choose high-contrast ink & muted text colors for text rendered INSIDE a filled room.
pub fn room_text_colors(fill_hex: &str) -> (Color, Color) {
    let (r, g, b) = hex_to_rgb(fill_hex).unwrap_or((255, 255, 255));
    if relative_luminance(r, g, b) < 0.22 {
        (
            Color::from_rgb(0.941, 0.957, 0.976),
            Color::from_rgb(0.753, 0.796, 0.851),
        )
    } else {
        (INK, INK_MUTED)
    }
}

pub fn iced_theme(t: UiTheme) -> Theme {
    let p = palette_for(t);
    Theme::custom(
        t.label().to_string(),
        iced::theme::Palette {
            background: p.bg_deep,
            text: p.text_primary,
            primary: p.accent,
            success: p.lock_green_text,
            warning: p.drift_amber_text,
            danger: p.danger_text,
        },
    )
}

// --- Containers ---

pub fn deep_bg(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_deep)),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn header_bar(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_chrome)),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border_hairline,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    }
}

pub fn hairline_divider(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.border_hairline)),
        ..Default::default()
    }
}

pub fn tool_rail(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_deep)),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn inspector_panel(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_panel)),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn status_bar(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_chrome)),
        text_color: Some(p.text_secondary),
        ..Default::default()
    }
}

pub fn card_surface(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_panel)),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border_hairline,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn sub_surface(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_surface)),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border_hairline,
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
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.backdrop)),
        ..Default::default()
    }
}

pub fn modal_card(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(p.bg_panel)),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border_hairline,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, p.shadow_alpha),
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
            color: Color::from_rgba(0.106, 0.145, 0.188, 0.14),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 20.0,
        },
        ..Default::default()
    }
}

pub fn toast_card(level: ToastLevel) -> impl Fn(&Theme) -> container::Style {
    move |_theme| {
        let p = palette();
        let (bg, border, fg) = match level {
            ToastLevel::Info => (p.bg_chrome, p.border_hairline, p.text_primary),
            ToastLevel::Success => (p.lock_green_bg, p.lock_green_text, p.text_primary),
            ToastLevel::Warning => (p.drift_amber_bg, p.drift_amber_text, p.text_primary),
            ToastLevel::Error => (p.danger_bg, p.danger_text, p.text_primary),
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
                color: Color::from_rgba(0.0, 0.0, 0.0, p.shadow_alpha * 0.8),
                offset: Vector::new(0.0, 4.0),
                blur_radius: 14.0,
            },
            ..Default::default()
        }
    }
}

pub fn tooltip_box(_theme: &Theme) -> container::Style {
    let p = palette();
    container::Style {
        background: Some(Background::Color(if p.is_light {
            p.bg_panel
        } else {
            p.bg_deep
        })),
        text_color: Some(p.text_primary),
        border: Border {
            color: p.border_hairline,
            width: 1.0,
            radius: 5.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, p.shadow_alpha * 0.7),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
        ..Default::default()
    }
}

// --- Buttons ---

pub fn btn_primary(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let (bg, text) = match status {
        button::Status::Active => (p.accent, Color::WHITE),
        button::Status::Hovered => (p.accent_hover, Color::WHITE),
        button::Status::Pressed => (p.accent_pressed, Color::WHITE),
        button::Status::Disabled => (p.bg_surface, p.text_muted),
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: text,
        border: Border {
            color: if matches!(status, button::Status::Disabled) {
                p.border_subtle
            } else {
                p.accent_hover
            },
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_secondary(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let (bg, border, text) = match status {
        button::Status::Active => (p.bg_surface, p.border_hairline, p.text_primary),
        button::Status::Hovered => (p.bg_surface_hover, p.accent, p.text_primary),
        button::Status::Pressed => (p.bg_chrome, p.accent, p.text_primary),
        button::Status::Disabled => (p.bg_chrome, p.border_subtle, p.text_muted),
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

/// Properties-panel Apply button adapted cleanly to dark & light themes.
pub fn btn_apply_panel(_theme: &Theme, status: button::Status) -> button::Style {
    let p = palette();
    let (bg, border, text) = match status {
        button::Status::Active => (p.apply_bg, p.apply_border, p.apply_text),
        button::Status::Hovered => (p.apply_hover, p.accent_hover, p.apply_text),
        button::Status::Pressed => (p.bg_chrome, p.accent, p.text_primary),
        button::Status::Disabled => (p.bg_chrome, p.border_subtle, p.text_muted),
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
    let p = palette();
    let (bg, text) = match status {
        button::Status::Active => (Color::TRANSPARENT, p.text_secondary),
        button::Status::Hovered => (p.bg_surface, p.text_primary),
        button::Status::Pressed => (p.bg_surface_hover, p.text_primary),
        button::Status::Disabled => (Color::TRANSPARENT, p.text_muted),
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
    let p = palette();
    let (bg, border, text) = match status {
        button::Status::Active => (p.danger_bg, p.danger_red, p.danger_text),
        button::Status::Hovered => (p.danger_red, p.danger_red_hover, Color::WHITE),
        button::Status::Pressed => (p.danger_red_hover, p.danger_red_hover, Color::WHITE),
        button::Status::Disabled => (p.bg_chrome, p.border_subtle, p.text_muted),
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
        let p = palette();
        let (bg, border, text) = if active {
            (p.accent, p.accent_hover, Color::WHITE)
        } else {
            match status {
                button::Status::Hovered => (p.bg_surface, p.border_hairline, p.text_primary),
                button::Status::Pressed => (p.bg_surface_hover, p.accent, p.text_primary),
                _ => (Color::TRANSPARENT, Color::TRANSPARENT, p.text_secondary),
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
        let p = palette();
        let (bg, border, text) = if active {
            (p.bg_surface_hover, p.accent, p.text_primary)
        } else {
            match status {
                button::Status::Hovered => (p.bg_surface, p.border_hairline, p.text_primary),
                _ => (Color::TRANSPARENT, p.border_subtle, p.text_secondary),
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

pub fn btn_room_row(
    selected: bool,
    hovered: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let p = palette();
        let (bg, border) = if selected {
            (p.accent_soft, p.accent)
        } else if hovered || matches!(status, button::Status::Hovered) {
            (p.bg_surface, p.border_hairline)
        } else {
            (Color::TRANSPARENT, Color::TRANSPARENT)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: p.text_primary,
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
        let p = palette();
        let border_col = if active {
            if p.is_light {
                p.accent
            } else {
                Color::WHITE
            }
        } else if matches!(status, button::Status::Hovered) {
            p.accent_hover
        } else if dashed_none {
            p.text_muted
        } else {
            p.border_hairline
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
        let p = palette();
        let border_color = if invalid {
            p.danger_text
        } else {
            match status {
                text_input::Status::Focused { .. } => p.accent_hover,
                text_input::Status::Hovered => p.text_muted,
                text_input::Status::Disabled => p.border_subtle,
                text_input::Status::Active => p.border_hairline,
            }
        };
        text_input::Style {
            background: Background::Color(if matches!(status, text_input::Status::Disabled) {
                p.bg_chrome
            } else if p.is_light {
                Color::WHITE
            } else {
                p.bg_deep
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
            icon: p.text_secondary,
            placeholder: p.text_muted,
            value: if matches!(status, text_input::Status::Disabled) {
                p.text_muted
            } else {
                p.text_primary
            },
            selection: p.accent_soft,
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
    let p = palette();
    let border_col = match status {
        text_editor::Status::Focused { .. } => p.accent_hover,
        text_editor::Status::Hovered => p.text_muted,
        _ => p.border_hairline,
    };
    text_editor::Style {
        background: Background::Color(if p.is_light { Color::WHITE } else { p.bg_deep }),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 4.0.into(),
        },
        placeholder: p.text_muted,
        value: p.text_primary,
        selection: p.accent_soft,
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
    let p = palette();
    let border_color = match status {
        pick_list::Status::Active => p.border_hairline,
        pick_list::Status::Hovered | pick_list::Status::Opened { .. } => p.accent_hover,
    };
    pick_list::Style {
        text_color: p.text_primary,
        placeholder_color: p.text_muted,
        handle_color: p.text_secondary,
        background: Background::Color(p.bg_surface),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 4.0.into(),
        },
    }
}

pub fn pick_list_menu_style(_theme: &Theme) -> menu::Style {
    let p = palette();
    menu::Style {
        background: Background::Color(p.bg_panel),
        border: Border {
            color: p.border_hairline,
            width: 1.0,
            radius: 5.0.into(),
        },
        text_color: p.text_primary,
        selected_text_color: Color::WHITE,
        selected_background: Background::Color(p.accent),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, p.shadow_alpha * 0.8),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 12.0,
        },
    }
}

pub fn checkbox_style(_theme: &Theme, status: checkbox::Status) -> checkbox::Style {
    let p = palette();
    let (is_checked, disabled, hovered) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, false, true),
        checkbox::Status::Disabled { is_checked } => (is_checked, true, false),
    };
    checkbox::Style {
        background: Background::Color(if is_checked {
            if disabled {
                p.border_hairline
            } else {
                p.accent
            }
        } else if p.is_light {
            Color::WHITE
        } else {
            p.bg_deep
        }),
        icon_color: if disabled { p.text_muted } else { Color::WHITE },
        border: Border {
            color: if is_checked {
                p.accent_hover
            } else if hovered {
                p.text_secondary
            } else {
                p.border_hairline
            },
            width: 1.0,
            radius: 3.0.into(),
        },
        text_color: Some(if disabled {
            p.text_muted
        } else {
            p.text_primary
        }),
    }
}

pub fn toggler_style(_theme: &Theme, status: toggler::Status) -> toggler::Style {
    let p = palette();
    let (is_toggled, disabled) = match status {
        toggler::Status::Active { is_toggled } | toggler::Status::Hovered { is_toggled } => {
            (is_toggled, false)
        }
        toggler::Status::Disabled { is_toggled } => (is_toggled, true),
    };
    toggler::Style {
        background: Background::Color(if is_toggled {
            p.lock_green
        } else if p.is_light {
            p.border_hairline
        } else {
            p.bg_deep
        }),
        background_border_width: 1.0,
        background_border_color: if is_toggled {
            p.lock_green_text
        } else {
            p.border_hairline
        },
        foreground: Background::Color(if disabled {
            p.text_muted
        } else {
            Color::WHITE
        }),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(if disabled {
            p.text_muted
        } else {
            p.text_primary
        }),
        border_radius: None,
        padding_ratio: 0.14,
    }
}
