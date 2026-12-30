//! Interactive pan-and-zoom Export Preview modal (`PDF`, `PNG`, and `SVG`).
//!
//! Renders WYSIWYG sheets using the exact `ExportSheetLayout` emitted by
//! `architect_core::export::build_export_preview_sheets`, supporting smooth
//! cursor-anchored wheel zoom, drag panning, Fit/100% controls, and multi-page
//! sheet navigation.

use crate::icons;
use crate::messages::Message;
use crate::theme::{self, hex_to_color};
use architect_core::editor::EditorState;
use architect_core::export::{
    analyze_export_layout, build_export_preview_sheets, export_grid_step, format_scale_ratio,
    is_drifted, ExportFormat, ExportOptions, ExportPanelLayout, ExportScope, ExportSheetLayout,
    ExportTitleBlockLayout,
};
use architect_core::geometry::{
    compute_leader_elbow_box, multiline_text_metrics, symbol_primitives, text_lines,
    SymbolPrimitive,
};
use architect_core::model::{
    Annotation, AnnotationKind, AppSettings, ArrowEnd, PresenceRole, Project, ShapeGeometry, Vec2,
};
use architect_core::units::format_area_compact;
use iced::alignment;
use iced::font;
use iced::mouse;
use iced::widget::canvas::{
    self, Action, Event, Frame, Geometry, LineCap, LineDash, LineJoin, Path, Stroke, Text,
};
use iced::widget::{
    button, canvas as canvas_widget, column, container, image, mouse_area, row, space, text,
};
use iced::{Color, Element, Font, Length, Padding, Point, Rectangle, Renderer, Size, Theme};
use std::collections::HashMap;
use std::time::Instant;

const MIN_REL_ZOOM: f64 = 0.25;
const MAX_REL_ZOOM: f64 = 12.0;

#[derive(Debug, Clone)]
pub struct ExportPreviewState {
    pub open: bool,
    pub page_idx: usize,
    /// Relative zoom factor where `1.0` fits the whole sheet cleanly into the preview viewport.
    pub rel_zoom: f64,
    /// Screen-pixel pan offset relative to centered sheet position.
    pub pan_x: f64,
    pub pan_y: f64,
}

impl Default for ExportPreviewState {
    fn default() -> Self {
        Self {
            open: false,
            page_idx: 0,
            rel_zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

impl ExportPreviewState {
    pub fn reset_view(&mut self) {
        self.rel_zoom = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    pub fn fit_scale(canvas_w: f64, canvas_h: f64, sheet_w: f64, sheet_h: f64) -> f64 {
        let pad = 56.0;
        let avail_w = (canvas_w - pad).max(80.0);
        let avail_h = (canvas_h - pad).max(80.0);
        (avail_w / sheet_w.max(1.0)).min(avail_h / sheet_h.max(1.0))
    }

    pub fn sheet_transform(
        &self,
        canvas_w: f64,
        canvas_h: f64,
        sheet_w: f64,
        sheet_h: f64,
    ) -> (f64, f64, f64) {
        let scale = Self::fit_scale(canvas_w, canvas_h, sheet_w, sheet_h) * self.rel_zoom;
        let ox = (canvas_w - sheet_w * scale) * 0.5 + self.pan_x;
        let oy = (canvas_h - sheet_h * scale) * 0.5 + self.pan_y;
        (scale, ox, oy)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn zoom_at_cursor(
        &mut self,
        factor: f64,
        cursor_x: f64,
        cursor_y: f64,
        canvas_w: f64,
        canvas_h: f64,
        sheet_w: f64,
        sheet_h: f64,
    ) {
        let fit = Self::fit_scale(canvas_w, canvas_h, sheet_w, sheet_h);
        let old_scale = fit * self.rel_zoom;
        let old_ox = (canvas_w - sheet_w * old_scale) * 0.5 + self.pan_x;
        let old_oy = (canvas_h - sheet_h * old_scale) * 0.5 + self.pan_y;

        let sx = (cursor_x - old_ox) / old_scale;
        let sy = (cursor_y - old_oy) / old_scale;

        self.rel_zoom = (self.rel_zoom * factor).clamp(MIN_REL_ZOOM, MAX_REL_ZOOM);
        let new_scale = fit * self.rel_zoom;
        let new_ox = cursor_x - sx * new_scale;
        let new_oy = cursor_y - sy * new_scale;

        self.pan_x = new_ox - (canvas_w - sheet_w * new_scale) * 0.5;
        self.pan_y = new_oy - (canvas_h - sheet_h * new_scale) * 0.5;
    }

    pub fn zoom_centered(&mut self, factor: f64) {
        let old_zoom = self.rel_zoom;
        let new_zoom = (old_zoom * factor).clamp(MIN_REL_ZOOM, MAX_REL_ZOOM);
        let ratio = new_zoom / old_zoom;
        self.rel_zoom = new_zoom;
        self.pan_x *= ratio;
        self.pan_y *= ratio;
    }

    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        self.pan_x += dx;
        self.pan_y += dy;
    }
}

pub fn view_export_preview_modal<'a>(
    editor: &'a EditorState,
    settings: &'a AppSettings,
    opts: &'a ExportOptions,
    preview: &'a ExportPreviewState,
    busy: bool,
    media_handles: &'a HashMap<String, image::Handle>,
) -> Element<'a, Message> {
    let sheets_res =
        build_export_preview_sheets(&editor.project, &editor.active_floor_id, settings, opts);
    let report = analyze_export_layout(&editor.project, &editor.active_floor_id, opts);

    let (sheets, err_msg) = match sheets_res {
        Ok(s) if !s.is_empty() => (s, None),
        Ok(_) => (Vec::new(), Some("No floors available to preview.".to_string())),
        Err(e) => (Vec::new(), Some(e)),
    };

    let page_count = sheets.len();
    let clamped_idx = if page_count == 0 {
        0
    } else {
        preview.page_idx.min(page_count - 1)
    };
    let active_sheet = sheets.get(clamped_idx).cloned();

    let fmt_badge_text = match opts.format {
        ExportFormat::Pdf => "PDF",
        ExportFormat::Png => "PNG",
        ExportFormat::Svg => "SVG",
    };

    let header_subtitle = active_sheet
        .as_ref()
        .map(|s| format!("{} · {}", s.sheet_label, s.spec_badge))
        .unwrap_or_else(|| "Preview unavailable".into());

    // Header row: Format badge + title/spec + multi-page switcher + Back/Close
    let mut header_row = row![
        container(
            text(fmt_badge_text)
                .size(11)
                .font(Font::MONOSPACE)
                .color(Color::WHITE),
        )
        .padding([3, 8])
        .style(|_| theme::pill_badge(theme::ACCENT, theme::ACCENT_HOVER, Color::WHITE)),
        column![
            text("Export Preview").size(15).color(theme::text_primary()),
            text(header_subtitle)
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::text_secondary()),
        ]
        .spacing(2),
        space::horizontal(),
    ]
    .spacing(10)
    .align_y(alignment::Vertical::Center);

    if page_count > 1 {
        let can_prev = clamped_idx > 0;
        let can_next = clamped_idx + 1 < page_count;
        header_row = header_row.push(
            row![
                button(text("◀ Prev").size(11))
                    .padding([5, 10])
                    .style(theme::btn_secondary)
                    .on_press_maybe(can_prev.then_some(Message::ExportPreviewPage(clamped_idx - 1))),
                container(
                    text(format!("{} / {}", clamped_idx + 1, page_count))
                        .size(11)
                        .font(Font::MONOSPACE)
                        .color(theme::text_primary()),
                )
                .padding([5, 10])
                .style(theme::sub_surface),
                button(text("Next ▶").size(11))
                    .padding([5, 10])
                    .style(theme::btn_secondary)
                    .on_press_maybe(can_next.then_some(Message::ExportPreviewPage(clamped_idx + 1))),
            ]
            .spacing(5)
            .align_y(alignment::Vertical::Center),
        );
    }

    header_row = header_row.push(
        button(
            row![
                icons::chevron_left(12.0, theme::text_primary()),
                text("Back to Options").size(11.5).color(theme::text_primary()),
            ]
            .spacing(4)
            .align_y(alignment::Vertical::Center),
        )
        .padding([6, 11])
        .style(theme::btn_secondary)
        .on_press(Message::CloseExportPreview),
    );

    // Optional compact overflow notice strip inside preview so user sees exact clip warning
    let overflow_strip: Option<Element<'a, Message>> = if report.has_overflow() {
        let scale_lbl = format_scale_ratio(report.resolved_scale_denom);
        let sug_lbl = format_scale_ratio(report.suggested_fit_scale_denom);
        Some(
            container(
                row![
                    text(format!(
                        "Overflow warning: at {scale_lbl}, {} does not fit inside the printable frame (clipped at border). Suggested fit: {sug_lbl}.",
                        report
                            .overflowing_floors
                            .iter()
                            .map(|f| f.floor_name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .size(11)
                    .color(theme::drift_amber_text()),
                ]
                .align_y(alignment::Vertical::Center),
            )
            .padding([6, 12])
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.55, 0.35, 0.05, 0.28,
                ))),
                border: iced::Border {
                    color: theme::DRIFT_AMBER,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            })
            .into(),
        )
    } else {
        None
    };

    // Optional clickable floor pills when viewing multiple pages/files
    let page_tabs: Option<Element<'a, Message>> = if page_count > 1 {
        let mut r = row![].spacing(5).align_y(alignment::Vertical::Center);
        for (idx, s) in sheets.iter().enumerate() {
            let active = idx == clamped_idx;
            let short_lbl = s
                .panels
                .first()
                .map(|p| format!("{}. {}", idx + 1, p.floor_name))
                .unwrap_or_else(|| format!("Sheet {}", idx + 1));
            r = r.push(
                button(text(short_lbl).size(11))
                    .padding([4, 9])
                    .style(theme::btn_floor_tab(active))
                    .on_press(Message::ExportPreviewPage(idx)),
            );
        }
        Some(r.into())
    } else {
        None
    };

    // Main interactive canvas viewport
    let canvas_area: Element<'a, Message> = if let Some(sheet) = active_sheet {
        canvas_widget(ExportPreviewCanvas {
            project: &editor.project,
            settings,
            options: opts,
            sheet,
            preview: preview.clone(),
            media_handles,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    } else {
        container(
            text(err_msg.unwrap_or_else(|| "Unable to generate preview.".into()))
                .size(13)
                .color(theme::danger_text()),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
    };

    let zoom_pct = (preview.rel_zoom * 100.0).round() as i64;
    let export_cta = if busy {
        "Exporting…".to_string()
    } else if opts.scope == ExportScope::AllFloorsSeparate && editor.project.floors.len() > 1 {
        format!("Export {} files…", editor.project.floors.len())
    } else {
        format!("Export {}…", opts.format.extension().to_ascii_uppercase())
    };
    let can_export = !busy && report.validation_error.is_none();

    // Bottom navigation & export bar
    let footer_row = row![
        text("Drag or Middle-drag to pan · Scroll to zoom · Double-click or F to fit")
            .size(11)
            .color(theme::text_muted()),
        space::horizontal(),
        button(text("−").size(13).font(Font::MONOSPACE))
            .padding([4, 9])
            .style(theme::btn_secondary)
            .on_press(Message::ExportPreviewZoomOut),
        container(
            text(format!("{zoom_pct}%"))
                .size(11)
                .font(Font::MONOSPACE)
                .color(theme::text_primary()),
        )
        .padding([5, 9])
        .style(theme::sub_surface),
        button(text("+").size(13).font(Font::MONOSPACE))
            .padding([4, 9])
            .style(theme::btn_secondary)
            .on_press(Message::ExportPreviewZoomIn),
        button(
            row![
                icons::fit(12.0, theme::text_primary()),
                text("Fit").size(11).color(theme::text_primary()),
            ]
            .spacing(4)
            .align_y(alignment::Vertical::Center),
        )
        .padding([5, 10])
        .style(theme::btn_secondary)
        .on_press(Message::ExportPreviewFit),
        container(space::vertical())
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(18.0))
            .style(theme::hairline_divider),
        button(
            row![
                icons::export(13.0, Color::WHITE),
                text(export_cta).size(12).color(Color::WHITE),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        )
        .padding([6, 14])
        .style(theme::btn_primary)
        .on_press_maybe(can_export.then_some(Message::RunExportDialog)),
    ]
    .spacing(6)
    .align_y(alignment::Vertical::Center);

    let mut card_col = column![
        header_row,
        container(space::horizontal())
            .height(Length::Fixed(1.0))
            .width(Length::Fill)
            .style(theme::hairline_divider),
    ]
    .spacing(10);

    if let Some(tabs) = page_tabs {
        card_col = card_col.push(tabs);
    }
    if let Some(warn) = overflow_strip {
        card_col = card_col.push(warn);
    }

    card_col = card_col
        .push(
            container(canvas_area)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(Color::from_rgb8(24, 28, 34))),
                    border: iced::Border {
                        color: theme::border_hairline(),
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                }),
        )
        .push(footer_row);

    let card = container(card_col)
        .padding(16)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(theme::modal_card);

    mouse_area(
        container(mouse_area(card).on_press(Message::Noop))
            .padding(Padding::from(24))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::modal_backdrop),
    )
    .on_press(Message::CloseExportPreview)
    .into()
}

// =============================================================================
// Interactive Pan/Zoom Canvas Program for WYSIWYG Export Sheet Preview
// =============================================================================

struct ExportPreviewCanvas<'a> {
    project: &'a Project,
    settings: &'a AppSettings,
    options: &'a ExportOptions,
    sheet: ExportSheetLayout,
    preview: ExportPreviewState,
    media_handles: &'a HashMap<String, image::Handle>,
}

#[derive(Default)]
struct PreviewCanvasState {
    dragging: bool,
    last_pos: Option<Point>,
    last_click: Option<(Instant, Point)>,
}

impl<'a> canvas::Program<Message> for ExportPreviewCanvas<'a> {
    type State = PreviewCanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left | mouse::Button::Middle,
            )) => {
                let pos = cursor.position_in(bounds)?;
                // Double-click resets zoom/pan to Fit
                let now = Instant::now();
                if let Some((prev_t, prev_p)) = state.last_click {
                    let dist = (pos.x - prev_p.x).hypot(pos.y - prev_p.y);
                    if now.duration_since(prev_t).as_millis() <= 360 && dist <= 6.0 {
                        state.last_click = None;
                        state.dragging = false;
                        state.last_pos = None;
                        return Some(Action::publish(Message::ExportPreviewFit).and_capture());
                    }
                }
                state.last_click = Some((now, pos));
                state.dragging = true;
                state.last_pos = Some(pos);
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if !state.dragging {
                    return None;
                }
                let pos = cursor.position_in(bounds).or_else(|| {
                    cursor
                        .position()
                        .map(|p| Point::new(p.x - bounds.x, p.y - bounds.y))
                })?;
                if let Some(prev) = state.last_pos {
                    let dx = f64::from(pos.x - prev.x);
                    let dy = f64::from(pos.y - prev.y);
                    state.last_pos = Some(pos);
                    if dx.abs() > 0.01 || dy.abs() > 0.01 {
                        return Some(
                            Action::publish(Message::ExportPreviewPan { dx, dy }).and_capture(),
                        );
                    }
                }
                state.last_pos = Some(pos);
                Some(Action::capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left | mouse::Button::Middle,
            )) => {
                if state.dragging {
                    state.dragging = false;
                    state.last_pos = None;
                    Some(Action::capture())
                } else {
                    None
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let pos = cursor.position_in(bounds)?;
                let dy = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => f64::from(*y),
                    mouse::ScrollDelta::Pixels { y, .. } => f64::from(*y) / 48.0,
                };
                if dy.abs() < 1e-4 {
                    return None;
                }
                let factor = (1.14_f64).powf(dy.clamp(-6.0, 6.0));
                Some(
                    Action::publish(Message::ExportPreviewWheelZoom {
                        factor,
                        cursor_x: f64::from(pos.x),
                        cursor_y: f64::from(pos.y),
                        canvas_w: f64::from(bounds.width),
                        canvas_h: f64::from(bounds.height),
                        sheet_w: self.sheet.sheet_w,
                        sheet_h: self.sheet.sheet_h,
                    })
                    .and_capture(),
                )
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let canvas_rect = Rectangle::new(Point::ORIGIN, bounds.size());

        // Separate frames so Iced never flushes the unclipped paper background ON TOP of
        // `with_clip` pasted meshes (`bg_frame` -> `content_frame` -> `border_frame`).
        let mut bg_frame = Frame::new(renderer, bounds.size());
        let mut content_frame = Frame::new(renderer, bounds.size());
        let mut border_frame = Frame::new(renderer, bounds.size());

        // Matte dark preview desk background
        bg_frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::from_rgb8(24, 28, 34));

        let (scale, ox, oy) = self.preview.sheet_transform(
            f64::from(bounds.width),
            f64::from(bounds.height),
            self.sheet.sheet_w,
            self.sheet.sheet_h,
        );
        let s2p = |sx: f64, sy: f64| -> Point {
            Point::new((sx * scale + ox) as f32, (sy * scale + oy) as f32)
        };
        let sheet_rect = Rectangle::new(
            s2p(0.0, 0.0),
            Size::new(
                (self.sheet.sheet_w * scale) as f32,
                (self.sheet.sheet_h * scale) as f32,
            ),
        );

        // Soft paper drop shadow
        bg_frame.fill_rectangle(
            Point::new(sheet_rect.x + 6.0, sheet_rect.y + 8.0),
            sheet_rect.size(),
            Color::from_rgba(0.0, 0.0, 0.0, 0.42),
        );
        // Warm drafting paper sheet (#F7F6F1)
        bg_frame.fill_rectangle(
            sheet_rect.position(),
            sheet_rect.size(),
            hex_to_color("#F7F6F1"),
        );

        // Render every floor viewport clipped to its exact printable bounds
        for panel in &self.sheet.panels {
            draw_preview_panel(
                &mut content_frame,
                &mut border_frame,
                canvas_rect,
                self.project,
                self.settings,
                self.options,
                panel,
                scale,
                ox,
                oy,
                self.media_handles,
            );
        }

        // Architectural title block & graphic scale bar
        if let Some(tb) = &self.sheet.title_block {
            draw_preview_title_block(&mut content_frame, canvas_rect, tb, scale, ox, oy);
        }

        // Sheet outer border frame (single-floor PDF / SVG / PNG)
        if let Some((bx, by, bw, bh)) = self.sheet.outer_border {
            let tl = s2p(bx, by);
            let sw = ((if self.sheet.panels.first().is_some_and(|p| p.is_pdf_style) {
                1.0
            } else {
                1.3
            }) * scale)
                .max(0.75) as f32;
            border_frame.stroke_rectangle(
                tl,
                Size::new((bw * scale) as f32, (bh * scale) as f32),
                Stroke::default()
                    .with_color(hex_to_color("#1B2530"))
                    .with_width(sw),
            );
        }

        vec![
            bg_frame.into_geometry(),
            content_frame.into_geometry(),
            border_frame.into_geometry(),
        ]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

fn intersect_rect(a: Rectangle, b: Rectangle) -> Option<Rectangle> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    if x1 - x0 > 1.0 && y1 - y0 > 1.0 {
        Some(Rectangle::new(Point::new(x0, y0), Size::new(x1 - x0, y1 - y0)))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_preview_panel(
    frame: &mut Frame,
    border_frame: &mut Frame,
    canvas_rect: Rectangle,
    project: &Project,
    settings: &AppSettings,
    options: &ExportOptions,
    panel: &ExportPanelLayout,
    scale: f64,
    ox: f64,
    oy: f64,
    media_handles: &HashMap<String, image::Handle>,
) {
    let Some(floor) = project.floors.get(panel.floor_idx) else {
        return;
    };

    let s2p = |sx: f64, sy: f64| -> Point {
        Point::new((sx * scale + ox) as f32, (sy * scale + oy) as f32)
    };
    let w2p = |pt: Vec2| -> Point {
        let sx = pt.x * panel.world_scale + panel.pan_x;
        let sy = pt.y * panel.world_scale + panel.pan_y;
        s2p(sx, sy)
    };

    let vp_screen_rect = Rectangle::new(
        s2p(panel.view_x, panel.view_y),
        Size::new(
            (panel.view_w * scale) as f32,
            (panel.view_h * scale) as f32,
        ),
    );

    if let Some(clip_rect) = intersect_rect(vp_screen_rect, canvas_rect) {
        let ink = hex_to_color("#1B2530");
        let muted = hex_to_color("#52616D");
        let minor_grid = hex_to_color("#E6E3DA");
        let major_grid = hex_to_color("#D0CBC0");
        let px_per_m = panel.world_scale * scale;

        let ts = settings.text_size_scale();

        frame.with_clip(clip_rect, |f| {
            // 1. Drafting grid
            if options.include_grid
                && let Some(step) =
                    export_grid_step(settings.grid_step_m, panel.world_scale, panel.min_grid_cell)
            {
                let tl_w = Vec2::new(
                    (panel.view_x - panel.pan_x) / panel.world_scale,
                    (panel.view_y - panel.pan_y) / panel.world_scale,
                );
                let br_w = Vec2::new(
                    (panel.view_x + panel.view_w - panel.pan_x) / panel.world_scale,
                    (panel.view_y + panel.view_h - panel.pan_y) / panel.world_scale,
                );
                let ix0 = (tl_w.x / step).floor() as i64 - 1;
                let ix1 = (br_w.x / step).ceil() as i64 + 1;
                let iy0 = (tl_w.y / step).floor() as i64 - 1;
                let iy1 = (br_w.y / step).ceil() as i64 + 1;
                if (ix1 - ix0) <= 1500 && (iy1 - iy0) <= 1500 {
                    let minor_w = ((if panel.is_pdf_style { 0.45 } else { 0.75 }) * scale)
                        .max(0.5) as f32;
                    let major_w = ((if panel.is_pdf_style { 0.7 } else { 1.0 }) * scale)
                        .max(0.7) as f32;
                    let top_p = s2p(0.0, panel.view_y).y;
                    let bot_p = s2p(0.0, panel.view_y + panel.view_h).y;
                    for ix in ix0..=ix1 {
                        let x = w2p(Vec2::new(ix as f64 * step, 0.0)).x;
                        let major = ix.rem_euclid(5) == 0;
                        f.stroke(
                            &Path::line(Point::new(x, top_p), Point::new(x, bot_p)),
                            Stroke::default()
                                .with_color(if major { major_grid } else { minor_grid })
                                .with_width(if major { major_w } else { minor_w }),
                        );
                    }
                    let left_p = s2p(panel.view_x, 0.0).x;
                    let right_p = s2p(panel.view_x + panel.view_w, 0.0).x;
                    for iy in iy0..=iy1 {
                        let y = w2p(Vec2::new(0.0, iy as f64 * step)).y;
                        let major = iy.rem_euclid(5) == 0;
                        f.stroke(
                            &Path::line(Point::new(left_p, y), Point::new(right_p, y)),
                            Stroke::default()
                                .with_color(if major { major_grid } else { minor_grid })
                                .with_width(if major { major_w } else { minor_w }),
                        );
                    }
                }
            }

            // 2. Optional lower-floor alignment trace
            if options.include_trace_below
                && let Some(below) = project.floor_below(&floor.id)
            {
                let trace_col = Color::from_rgba(0.106, 0.145, 0.188, 0.28);
                let dash_len = (if panel.is_pdf_style { 3.0 } else { 4.0 } * scale).max(2.0) as f32;
                let dash = [dash_len, dash_len];
                let stroke = Stroke {
                    width: ((if panel.is_pdf_style { 0.75 } else { 1.1 }) * scale).max(0.6) as f32,
                    style: canvas::Style::Solid(trace_col),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                };
                let t_sz = (((if panel.is_pdf_style { 8.0 } else { 11.0 }) * ts) * scale) as f32;
                for pr in &below.rooms {
                    if let Some(fp) = project.footprint(&pr.fp_id) {
                        let path = preview_shape_path(&fp.geometry, &w2p, px_per_m);
                        f.stroke(&path, stroke);
                        if t_sz >= 5.0 {
                            let c = w2p(fp.geometry.center());
                            f.fill_text(Text {
                                content: fp.label.clone(),
                                position: c,
                                color: trace_col,
                                size: iced::Pixels(t_sz),
                                align_x: iced::widget::text::Alignment::Center,
                                align_y: alignment::Vertical::Center,
                                ..Text::default()
                            });
                        }
                    }
                }
            }

            // 2b. Background imported Media (rendered behind rooms)
            if options.include_annotations {
                for an in &floor.annotations {
                    if an.is_background_media() {
                        draw_preview_annotation(
                            f,
                            project,
                            &panel.floor_id,
                            an,
                            &w2p,
                            px_per_m,
                            scale,
                            panel.is_pdf_style,
                            ts,
                            media_handles,
                        );
                    }
                }
            }

            // 3. Rooms (occupied + open-to-below)
            let room_sw = ((if panel.is_pdf_style { 1.1 } else { 1.6 }) * scale).max(0.75) as f32;
            let open_sw = ((if panel.is_pdf_style { 1.05 } else { 1.5 }) * scale).max(0.75) as f32;
            let open_d1 = ((if panel.is_pdf_style { 5.0 } else { 7.0 }) * scale).max(2.5) as f32;
            let open_d2 = ((if panel.is_pdf_style { 3.5 } else { 4.5 }) * scale).max(2.0) as f32;
            let open_dash = [open_d1, open_d2];
            for pr in &floor.rooms {
                let Some(fp) = project.footprint(&pr.fp_id) else {
                    continue;
                };
                let path = preview_shape_path(&fp.geometry, &w2p, px_per_m);
                match pr.role {
                    PresenceRole::Occupied => {
                        let eff = project.effective_fill(fp);
                        f.fill(&path, hex_to_color(eff.hex()));
                        f.stroke(&path, Stroke::default().with_color(ink).with_width(room_sw));
                    }
                    PresenceRole::OpenToBelow => {
                        f.stroke(
                            &path,
                            Stroke {
                                width: open_sw,
                                style: canvas::Style::Solid(ink),
                                line_dash: LineDash {
                                    segments: &open_dash,
                                    offset: 0,
                                },
                                ..Stroke::default()
                            },
                        );
                    }
                }
            }

            // 4. Room labels, dimensions, and area (respecting independent visibility toggles & annotative text size)
            let lbl_sz = (((if panel.is_pdf_style { 9.0 } else { 13.0 }) * ts) * scale) as f32;
            let dim_sz = (((if panel.is_pdf_style { 7.8 } else { 11.0 }) * ts) * scale) as f32;
            let open_sz = (((if panel.is_pdf_style { 8.5 } else { 12.0 }) * ts) * scale) as f32;
            let line_h = (((if panel.is_pdf_style { 11.0 } else { 15.5 }) * ts) * scale) as f32;
            let bold_sans = Font {
                weight: font::Weight::Semibold,
                ..Font::DEFAULT
            };
            let bold_mono = Font {
                weight: font::Weight::Bold,
                ..Font::MONOSPACE
            };

            for pr in &floor.rooms {
                let Some(fp) = project.footprint(&pr.fp_id) else {
                    continue;
                };
                let show_label = settings.show_labels && fp.show_label;
                let show_dims =
                    settings.show_dims && fp.show_dims && pr.role == PresenceRole::Occupied;
                let show_area =
                    settings.show_area && fp.show_area && pr.role == PresenceRole::Occupied;
                let center = w2p(fp.label_anchor());

                if pr.role == PresenceRole::OpenToBelow {
                    if show_label && open_sz >= 4.5 {
                        f.fill_text(Text {
                            content: format!("{} (opening)", fp.label),
                            position: center,
                            color: muted,
                            size: iced::Pixels(open_sz),
                            align_x: iced::widget::text::Alignment::Center,
                            align_y: alignment::Vertical::Center,
                            ..Text::default()
                        });
                    }
                    continue;
                }

                let dims_str = fp.geometry.dims_readout_compact(settings.unit);
                let has_dims = show_dims && !dims_str.is_empty();
                if show_label || has_dims || show_area {
                    let mut lines: Vec<(String, f32, Font, Color)> = Vec::new();
                    if show_label {
                        lines.push((fp.label.clone(), lbl_sz, bold_sans, ink));
                    }
                    if has_dims {
                        lines.push((dims_str, dim_sz, Font::MONOSPACE, muted));
                    }
                    if show_area {
                        let (a_font, a_col) = if fp.area_lock && options.include_lock_badges {
                            if is_drifted(fp) {
                                (bold_mono, hex_to_color("#9A6410"))
                            } else {
                                (bold_mono, hex_to_color("#2F6B4F"))
                            }
                        } else {
                            (Font::MONOSPACE, muted)
                        };
                        lines.push((
                            format_area_compact(fp.geometry.area(), settings.unit),
                            dim_sz,
                            a_font,
                            a_col,
                        ));
                    }
                    let total_h = lines.len() as f32 * line_h;
                    let start_y = center.y - total_h * 0.5 + line_h * 0.5;
                    for (idx, (content, sz, font, col)) in lines.into_iter().enumerate() {
                        if sz >= 4.5 {
                            f.fill_text(Text {
                                content,
                                position: Point::new(center.x, start_y + idx as f32 * line_h),
                                color: col,
                                size: iced::Pixels(sz),
                                font,
                                align_x: iced::widget::text::Alignment::Center,
                                align_y: alignment::Vertical::Center,
                                ..Text::default()
                            });
                        }
                    }
                }
            }

            // 5. Per-floor foreground markup annotations
            if options.include_annotations {
                for an in &floor.annotations {
                    if !an.is_background_media() {
                        draw_preview_annotation(
                            f,
                            project,
                            &panel.floor_id,
                            an,
                            &w2p,
                            px_per_m,
                            scale,
                            panel.is_pdf_style,
                            ts,
                            media_handles,
                        );
                    }
                }
            }
        });
    }

    // Combined-board panel header bar
    if let Some(hdr) = &panel.header {
        let h_rect = Rectangle::new(
            s2p(hdr.x, hdr.y),
            Size::new((hdr.w * scale) as f32, (hdr.h * scale) as f32),
        );
        if let Some(h_clip) = intersect_rect(h_rect, canvas_rect) {
            let sw = (1.2 * scale).max(0.75) as f32;
            frame.with_clip(h_clip, |f| {
                f.fill_rectangle(h_rect.position(), h_rect.size(), hex_to_color("#F2F0E8"));
                f.stroke_rectangle(
                    h_rect.position(),
                    h_rect.size(),
                    Stroke::default()
                        .with_color(hex_to_color("#1B2530"))
                        .with_width(sw),
                );
                let title_sz = (13.5 * scale) as f32;
                let stat_sz = (11.5 * scale) as f32;
                let mid_y = h_rect.y + h_rect.height * 0.5;
                if title_sz >= 5.0 {
                    f.fill_text(Text {
                        content: hdr.title.clone(),
                        position: Point::new(h_rect.x + (14.0 * scale) as f32, mid_y),
                        color: hex_to_color("#1B2530"),
                        size: iced::Pixels(title_sz),
                        font: Font {
                            weight: font::Weight::Bold,
                            ..Font::DEFAULT
                        },
                        align_x: iced::widget::text::Alignment::Left,
                        align_y: alignment::Vertical::Center,
                        ..Text::default()
                    });
                }
                if stat_sz >= 4.5 {
                    f.fill_text(Text {
                        content: hdr.stats_line.clone(),
                        position: Point::new(
                            h_rect.x + h_rect.width - (14.0 * scale) as f32,
                            mid_y,
                        ),
                        color: hex_to_color("#52616D"),
                        size: iced::Pixels(stat_sz),
                        font: Font::MONOSPACE,
                        align_x: iced::widget::text::Alignment::Right,
                        align_y: alignment::Vertical::Center,
                        ..Text::default()
                    });
                }
            });
        }
    }

    // Combined-board outer panel border
    if let Some((bx, by, bw, bh)) = panel.panel_border {
        let tl = s2p(bx, by);
        let sw = (1.2 * scale).max(0.75) as f32;
        border_frame.stroke_rectangle(
            tl,
            Size::new((bw * scale) as f32, (bh * scale) as f32),
            Stroke::default()
                .with_color(hex_to_color("#1B2530"))
                .with_width(sw),
        );
    }
}

fn draw_preview_title_block(
    frame: &mut Frame,
    canvas_rect: Rectangle,
    tb: &ExportTitleBlockLayout,
    scale: f64,
    ox: f64,
    oy: f64,
) {
    let tb_rect = Rectangle::new(
        Point::new((tb.x * scale + ox) as f32, (tb.y * scale + oy) as f32),
        Size::new((tb.w * scale) as f32, (tb.h * scale) as f32),
    );
    let Some(clip_rect) = intersect_rect(tb_rect, canvas_rect) else {
        return;
    };

    let ink = hex_to_color("#1B2530");
    let muted = hex_to_color("#52616D");
    let paper = hex_to_color("#F7F6F1");
    let border_sw = ((if tb.is_pdf_style { 1.0 } else { 1.3 }) * scale).max(0.75) as f32;

    frame.with_clip(clip_rect, |f| {
        f.fill_rectangle(tb_rect.position(), tb_rect.size(), hex_to_color("#F2F0E8"));
        f.stroke_rectangle(
            tb_rect.position(),
            tb_rect.size(),
            Stroke::default().with_color(ink).with_width(border_sw),
        );

        let pad_x = ((if tb.is_pdf_style { 12.0 } else { 18.0 }) * scale) as f32;
        let lx = tb_rect.x + pad_x;
        let rx = tb_rect.x + tb_rect.width - pad_x;
        let row1_y = tb_rect.y + tb_rect.height * (if tb.is_pdf_style { 0.36 } else { 0.38 });
        let row2_y = tb_rect.y + tb_rect.height * 0.70;

        let title_sz = ((if tb.is_pdf_style { 11.5 } else { 16.0 }) * scale) as f32;
        let sub_sz = ((if tb.is_pdf_style { 8.5 } else { 12.0 }) * scale) as f32;
        let stat_sz = ((if tb.is_pdf_style { 8.8 } else { 12.5 }) * scale) as f32;
        let foot_sz = ((if tb.is_pdf_style { 7.8 } else { 11.0 }) * scale) as f32;
        let bar_txt_sz = ((if tb.is_pdf_style { 7.2 } else { 10.0 }) * scale) as f32;

        if title_sz >= 4.5 {
            f.fill_text(Text {
                content: tb.title.clone(),
                position: Point::new(lx, row1_y),
                color: ink,
                size: iced::Pixels(title_sz),
                font: Font {
                    weight: font::Weight::Bold,
                    ..Font::DEFAULT
                },
                align_x: iced::widget::text::Alignment::Left,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
        if sub_sz >= 4.0 {
            f.fill_text(Text {
                content: tb.subtitle.clone(),
                position: Point::new(lx, row2_y),
                color: muted,
                size: iced::Pixels(sub_sz),
                align_x: iced::widget::text::Alignment::Left,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }

        // Graphic scale bar + exact scale caption (SCALE above bar, 0 & length below bar — zero overlap!)
        let mid_x = tb_rect.x + tb_rect.width * 0.5;
        if tb.show_bar {
            let bar_w = (tb.bar_units * scale) as f32;
            let bar_h = ((if tb.is_pdf_style { 4.5 } else { 6.0 }) * scale).max(2.0) as f32;
            let bar_x = mid_x - bar_w * 0.5;
            let bar_y = tb_rect.y + tb_rect.height * 0.46;
            let half_w = bar_w * 0.5;

            f.fill_rectangle(Point::new(bar_x, bar_y), Size::new(half_w, bar_h), ink);
            f.fill_rectangle(
                Point::new(bar_x + half_w, bar_y),
                Size::new(half_w, bar_h),
                paper,
            );
            f.stroke_rectangle(
                Point::new(bar_x + half_w, bar_y),
                Size::new(half_w, bar_h),
                Stroke::default()
                    .with_color(ink)
                    .with_width((0.8 * scale).max(0.6) as f32),
            );

            if bar_txt_sz >= 4.0 {
                let top_txt_y = bar_y - (6.5 * scale).max(4.5) as f32;
                let bot_txt_y = bar_y + bar_h + (6.5 * scale).max(4.5) as f32;
                f.fill_text(Text {
                    content: tb.scale_caption.clone(),
                    position: Point::new(mid_x, top_txt_y),
                    color: muted,
                    size: iced::Pixels(bar_txt_sz),
                    font: Font::MONOSPACE,
                    align_x: iced::widget::text::Alignment::Center,
                    align_y: alignment::Vertical::Center,
                    ..Text::default()
                });
                f.fill_text(Text {
                    content: "0".into(),
                    position: Point::new(bar_x, bot_txt_y),
                    color: muted,
                    size: iced::Pixels(bar_txt_sz),
                    font: Font::MONOSPACE,
                    align_x: iced::widget::text::Alignment::Left,
                    align_y: alignment::Vertical::Center,
                    ..Text::default()
                });
                f.fill_text(Text {
                    content: tb.bar_label.clone(),
                    position: Point::new(bar_x + bar_w, bot_txt_y),
                    color: ink,
                    size: iced::Pixels(bar_txt_sz),
                    font: Font::MONOSPACE,
                    align_x: iced::widget::text::Alignment::Right,
                    align_y: alignment::Vertical::Center,
                    ..Text::default()
                });
            }
        } else if bar_txt_sz >= 4.0 {
            f.fill_text(Text {
                content: tb.scale_caption.clone(),
                position: Point::new(mid_x, tb_rect.y + tb_rect.height * 0.54),
                color: ink,
                size: iced::Pixels(bar_txt_sz),
                font: Font::MONOSPACE,
                align_x: iced::widget::text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }

        if stat_sz >= 4.0 {
            f.fill_text(Text {
                content: tb.stats_line.clone(),
                position: Point::new(rx, row1_y),
                color: ink,
                size: iced::Pixels(stat_sz),
                font: Font::MONOSPACE,
                align_x: iced::widget::text::Alignment::Right,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
        if foot_sz >= 4.0 {
            f.fill_text(Text {
                content: tb.footer_meta.clone(),
                position: Point::new(rx, row2_y),
                color: muted,
                size: iced::Pixels(foot_sz),
                align_x: iced::widget::text::Alignment::Right,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
    });
}

fn preview_shape_path(
    geom: &ShapeGeometry,
    w2p: &impl Fn(Vec2) -> Point,
    px_per_m: f64,
) -> Path {
    match geom {
        ShapeGeometry::Rect {
            x,
            y,
            w,
            h,
            rotation,
        } if rotation.abs() <= 1e-12 => {
            let tl = w2p(Vec2::new(*x, *y));
            Path::rectangle(tl, Size::new((*w * px_per_m) as f32, (*h * px_per_m) as f32))
        }
        ShapeGeometry::Circle { cx, cy, r } => {
            Path::circle(w2p(Vec2::new(*cx, *cy)), (*r * px_per_m) as f32)
        }
        _ => {
            let pts = geom.outline_polygon().unwrap_or_default();
            Path::new(|b| {
                if let Some(&first) = pts.first() {
                    b.move_to(w2p(first));
                    for &p in &pts[1..] {
                        b.line_to(w2p(p));
                    }
                    b.close();
                }
            })
        }
    }
}

fn draw_preview_arrow_end(
    frame: &mut Frame,
    tip: Point,
    from: Point,
    end_style: ArrowEnd,
    color: Color,
    sw: f32,
) {
    if end_style == ArrowEnd::None {
        return;
    }
    let dx = tip.x - from.x;
    let dy = tip.y - from.y;
    let len = dx.hypot(dy);
    if len < 1e-3 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;
    let size = (sw * 4.2).clamp(5.0, 26.0);
    match end_style {
        ArrowEnd::None => {}
        ArrowEnd::FilledArrow => {
            let bx = tip.x - ux * size;
            let by = tip.y - uy * size;
            let hw = size * 0.45;
            let tri = Path::new(|b| {
                b.move_to(tip);
                b.line_to(Point::new(bx + px * hw, by + py * hw));
                b.line_to(Point::new(bx - px * hw, by - py * hw));
                b.close();
            });
            frame.fill(&tri, color);
        }
        ArrowEnd::OpenArrow => {
            let bx = tip.x - ux * size;
            let by = tip.y - uy * size;
            let hw = size * 0.48;
            let v = Path::new(|b| {
                b.move_to(Point::new(bx + px * hw, by + py * hw));
                b.line_to(tip);
                b.line_to(Point::new(bx - px * hw, by - py * hw));
            });
            frame.stroke(
                &v,
                Stroke {
                    width: sw,
                    style: canvas::Style::Solid(color),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                },
            );
        }
        ArrowEnd::Dot => {
            let r = (sw * 1.85).clamp(2.5, 11.0);
            frame.fill(&Path::circle(tip, r), color);
        }
        ArrowEnd::Tick => {
            let half = size * 0.55;
            frame.stroke(
                &Path::line(
                    Point::new(tip.x + px * half, tip.y + py * half),
                    Point::new(tip.x - px * half, tip.y - py * half),
                ),
                Stroke {
                    width: sw,
                    style: canvas::Style::Solid(color),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_preview_annotation(
    frame: &mut Frame,
    project: &Project,
    floor_id: &str,
    an: &Annotation,
    w2p: &impl Fn(Vec2) -> Point,
    px_per_m: f64,
    scale: f64,
    is_pdf_style: bool,
    text_scale: f64,
    media_handles: &HashMap<String, image::Handle>,
) {
    let base_col = hex_to_color(&an.color);
    let factor = if is_pdf_style { 0.72 } else { 1.0 };
    let sw = ((an.stroke_width * factor) * scale).max(0.6) as f32;

    match &an.kind {
        AnnotationKind::Line {
            pts,
            start_arrow,
            end_arrow,
            dashed,
        } => {
            if pts.len() < 2 {
                return;
            }
            let screen_pts: Vec<Point> = pts.iter().map(|p| w2p(*p)).collect();
            let d1 = ((if is_pdf_style { 5.0 } else { 7.0 }) * scale).max(2.5) as f32;
            let d2 = ((if is_pdf_style { 3.5 } else { 4.5 }) * scale).max(2.0) as f32;
            let dash = [d1, d2];
            let mut stroke = Stroke {
                width: sw,
                style: canvas::Style::Solid(base_col),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            if *dashed {
                stroke.line_dash = LineDash {
                    segments: &dash,
                    offset: 0,
                };
            }
            let path = Path::new(|b| {
                b.move_to(screen_pts[0]);
                for &pt in &screen_pts[1..] {
                    b.line_to(pt);
                }
            });
            frame.stroke(&path, stroke);
            let n = screen_pts.len();
            draw_preview_arrow_end(
                frame,
                screen_pts[0],
                screen_pts[1],
                *start_arrow,
                base_col,
                sw,
            );
            draw_preview_arrow_end(
                frame,
                screen_pts[n - 1],
                screen_pts[n - 2],
                *end_arrow,
                base_col,
                sw,
            );
        }
        AnnotationKind::Text {
            pos,
            content,
            font_size,
            bold,
            has_leader,
            leader_arrow,
            leader_gap,
            leader_text_attach,
            ..
        } => {
            let eff_sheet_fs = (*font_size * factor * text_scale).clamp(4.0, 120.0);
            let sz = (eff_sheet_fs * scale) as f32;
            let p = w2p(*pos);
            let m = multiline_text_metrics(content, f64::from(sz), *bold, *leader_text_attach);
            if *has_leader
                && let Some(tip_w) = an.resolved_leader_tip(project, floor_id)
            {
                let tip_p = w2p(tip_w);
                let shoulder = (if is_pdf_style { 10.0 } else { 14.0 }) * scale;
                let gap = leader_gap.clamp(0.0, 200.0) * factor * scale;
                let (p0, elbow, p_tip) = compute_leader_elbow_box(
                    (f64::from(p.x), f64::from(p.y)),
                    m.attach_half_w,
                    m.half_h,
                    m.attach_dy,
                    (f64::from(tip_p.x), f64::from(tip_p.y)),
                    shoulder,
                    gap,
                );
                let leader_sw = (sw * 0.85).max(0.65);
                let stroke = Stroke {
                    width: leader_sw,
                    style: canvas::Style::Solid(base_col),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                let pt0 = Point::new(p0.0 as f32, p0.1 as f32);
                let pt_tip = Point::new(p_tip.0 as f32, p_tip.1 as f32);
                if let Some(el) = elbow {
                    let pt_el = Point::new(el.0 as f32, el.1 as f32);
                    let path = Path::new(|b| {
                        b.move_to(pt0);
                        b.line_to(pt_el);
                        b.line_to(pt_tip);
                    });
                    frame.stroke(&path, stroke);
                    draw_preview_arrow_end(frame, pt_tip, pt_el, *leader_arrow, base_col, leader_sw);
                } else {
                    frame.stroke(&Path::line(pt0, pt_tip), stroke);
                    draw_preview_arrow_end(frame, pt_tip, pt0, *leader_arrow, base_col, leader_sw);
                }
            }
            if sz >= 4.0 {
                let font = if *bold {
                    Font {
                        weight: font::Weight::Bold,
                        ..Font::DEFAULT
                    }
                } else {
                    Font::DEFAULT
                };
                let lines = text_lines(content);
                let start_y = p.y + m.first_line_dy as f32;
                for (idx, line) in lines.into_iter().enumerate() {
                    if line.is_empty() {
                        continue;
                    }
                    frame.fill_text(Text {
                        content: line.to_string(),
                        position: Point::new(p.x, start_y + idx as f32 * m.line_h as f32),
                        color: base_col,
                        size: iced::Pixels(sz),
                        font,
                        align_x: iced::widget::text::Alignment::Center,
                        align_y: alignment::Vertical::Center,
                        ..Text::default()
                    });
                }
            }
        }
        AnnotationKind::Scribble { pts, highlighter } => {
            if pts.len() < 2 {
                return;
            }
            let col = if *highlighter {
                Color {
                    a: 0.37,
                    ..base_col
                }
            } else {
                base_col
            };
            let path = Path::new(|b| {
                b.move_to(w2p(pts[0]));
                for &p in &pts[1..] {
                    b.line_to(w2p(p));
                }
            });
            frame.stroke(
                &path,
                Stroke {
                    width: sw,
                    style: canvas::Style::Solid(col),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                },
            );
        }
        AnnotationKind::Symbol {
            symbol,
            cx,
            cy,
            w,
            h,
            rotation,
            filled,
        } => {
            let prims = symbol_primitives(*symbol, *cx, *cy, *w, *h, *rotation);
            let stroke = Stroke {
                width: sw,
                style: canvas::Style::Solid(base_col),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            for prim in prims {
                match prim {
                    SymbolPrimitive::Polygon { pts, always_filled } => {
                        if let Some(&first) = pts.first() {
                            let path = Path::new(|b| {
                                b.move_to(w2p(first));
                                for &p in &pts[1..] {
                                    b.line_to(w2p(p));
                                }
                                b.close();
                            });
                            if always_filled || *filled {
                                frame.fill(&path, base_col);
                            }
                            frame.stroke(&path, stroke);
                        }
                    }
                    SymbolPrimitive::Polyline { pts } => {
                        if let Some(&first) = pts.first() {
                            let path = Path::new(|b| {
                                b.move_to(w2p(first));
                                for &p in &pts[1..] {
                                    b.line_to(w2p(p));
                                }
                            });
                            frame.stroke(&path, stroke);
                        }
                    }
                }
            }
        }
        AnnotationKind::Media {
            x,
            y,
            w,
            h,
            opacity,
            ..
        } => {
            if let Some(handle) = media_handles.get(&an.id) {
                let tl = w2p(Vec2::new(*x, *y));
                let rect = Rectangle::new(
                    tl,
                    Size::new((*w * px_per_m) as f32, (*h * px_per_m) as f32),
                );
                frame.draw_image(
                    rect,
                    canvas::Image::new(handle.clone()).opacity(*opacity as f32),
                );
            }
        }
    }
}
