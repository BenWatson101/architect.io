//! GPU-accelerated infinite CAD drafting canvas (`iced::widget::canvas::Program`).
//!
//! Coordinates are strictly canvas-local via `cursor.position_in(bounds)`, eliminating
//! any screen-offset drift between hit testing, handles, marquee, grid, and painted shapes.

use crate::messages::Message;
use crate::theme::{self, hex_to_color};
use architect_core::editor::{DragGesture, EditorState, Tool, Viewport};
use architect_core::geometry::{HandleDir, AREA_EPS};
use architect_core::model::{AppSettings, BBox, Footprint, PresenceRole, ShapeGeometry, Vec2};
use architect_core::snap::{effective_grid_step, SnapKind};
use architect_core::units::{format_area, format_length};
use iced::alignment;
use iced::keyboard;
use iced::mouse;
use iced::widget::canvas::{self, Action, Event, Frame, Geometry, LineDash, Path, Stroke, Text};
use iced::widget::text;
use iced::{Color, Font, Point, Rectangle, Renderer, Size, Theme};
use std::time::Instant;

pub struct DraftingCanvas<'a> {
    pub editor: &'a EditorState,
    pub settings: &'a AppSettings,
    pub ctrl_held: bool,
    pub modal_open: bool,
}

#[derive(Default)]
pub struct CanvasLocalState {
    last_click: Option<(Instant, Point)>,
    last_bounds: Option<(f32, f32)>,
    local_ctrl: bool,
    dragging_here: bool,
}

impl<'a> canvas::Program<Message> for DraftingCanvas<'a> {
    type State = CanvasLocalState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        if self.modal_open {
            return None;
        }

        // Notify app once bounds are known or resized so Fit / Zoom In/Out use true dimensions.
        let b_dim = (bounds.width, bounds.height);
        let bounds_changed = state
            .last_bounds
            .is_none_or(|(w, h)| (w - b_dim.0).abs() > 1.0 || (h - b_dim.1).abs() > 1.0);
        if bounds_changed && b_dim.0 > 40.0 && b_dim.1 > 40.0 {
            state.last_bounds = Some(b_dim);
            if matches!(event, Event::Window(iced::window::Event::RedrawRequested(_))) {
                return Some(Action::publish(Message::CanvasBoundsObserved {
                    w: b_dim.0,
                    h: b_dim.1,
                }));
            }
        }

        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                state.local_ctrl = mods.control() || mods.logo();
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(btn @ (mouse::Button::Left | mouse::Button::Middle))) => {
                let pos = cursor.position_in(bounds)?;
                let middle = matches!(btn, mouse::Button::Middle);

                // Detect double-click on Left button (within 360 ms and 6 px) for inline room rename.
                if !middle && self.editor.tool == Tool::Select && !self.editor.space_held {
                    let now = Instant::now();
                    if let Some((prev_t, prev_p)) = state.last_click {
                        let dist = (pos.x - prev_p.x).hypot(pos.y - prev_p.y);
                        if now.duration_since(prev_t).as_millis() <= 360 && dist <= 6.0 {
                            state.last_click = None;
                            state.dragging_here = false;
                            return Some(
                                Action::publish(Message::CanvasDoubleClick {
                                    x: pos.x,
                                    y: pos.y,
                                    canvas_w: bounds.width,
                                    canvas_h: bounds.height,
                                })
                                .and_capture(),
                            );
                        }
                    }
                    state.last_click = Some((now, pos));
                }

                state.dragging_here = true;
                Some(
                    Action::publish(Message::CanvasPointerDown {
                        x: pos.x,
                        y: pos.y,
                        ctrl: self.ctrl_held || state.local_ctrl,
                        middle,
                        canvas_w: bounds.width,
                        canvas_h: bounds.height,
                    })
                    .and_capture(),
                )
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.dragging_here || self.editor.is_dragging() {
                    if let Some(abs) = cursor.position() {
                        let local_x = abs.x - bounds.x;
                        let local_y = abs.y - bounds.y;
                        return Some(
                            Action::publish(Message::CanvasPointerMove {
                                x: local_x,
                                y: local_y,
                                canvas_w: bounds.width,
                                canvas_h: bounds.height,
                            })
                            .and_capture(),
                        );
                    }
                } else if let Some(pos) = cursor.position_in(bounds) {
                    return Some(Action::publish(Message::CanvasPointerMove {
                        x: pos.x,
                        y: pos.y,
                        canvas_w: bounds.width,
                        canvas_h: bounds.height,
                    }));
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left | mouse::Button::Middle)) => {
                if state.dragging_here || self.editor.is_dragging() {
                    state.dragging_here = false;
                    return Some(Action::publish(Message::CanvasPointerUp).and_capture());
                }
                None
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if !state.dragging_here && !self.editor.is_dragging() {
                    return Some(Action::publish(Message::CanvasCursorLeft));
                }
                None
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let pos = cursor.position_in(bounds)?;
                let dy = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / 36.0,
                };
                if dy.abs() > 1e-4 {
                    return Some(
                        Action::publish(Message::CanvasScroll {
                            x: pos.x,
                            y: pos.y,
                            delta_y: dy,
                            canvas_w: bounds.width,
                            canvas_h: bounds.height,
                        })
                        .and_capture(),
                    );
                }
                None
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
        let mut frame = Frame::new(renderer, bounds.size());
        let vp = self.editor.viewport();

        // 1. Edge-to-edge unbounded warm drafting paper (v11: no paper sheet frame or margins).
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), theme::PAPER);

        // 2. Adaptive full-viewport drafting grid + subtle origin crosshair.
        if self.settings.grid {
            draw_grid(&mut frame, bounds.size(), vp, self.settings.grid_step_m);
        }
        draw_origin_crosshair(&mut frame, bounds.size(), vp);

        // 3. Optional faint non-interactive lower-floor alignment trace ("Below" toggle).
        if self.editor.trace_below
            && let Some(below_floor) = self.editor.project.floor_below(&self.editor.active_floor_id) {
                for pr in &below_floor.rooms {
                    if let Some(fp) = self.editor.project.footprint(&pr.fp_id) {
                        draw_trace_room(&mut frame, fp, vp);
                    }
                }
            }

        // 4. Current floor rooms in canonical back-to-front order (`floor.rooms`).
        let mut room_screen_boxes: Vec<(String, Rectangle)> = Vec::new();
        if let Some(floor) = self.editor.active_floor() {
            for pr in &floor.rooms {
                let Some(fp) = self.editor.project.footprint(&pr.fp_id) else {
                    continue;
                };
                let selected = self.editor.is_presence_selected(&pr.id);
                let hovered = self.editor.hovered_presence_id.as_deref() == Some(pr.id.as_str());
                draw_room(&mut frame, self.editor, fp, pr.role, selected, hovered, vp);

                let bb = fp.geometry.bbox();
                let (x0, y0) = vp.w2s(Vec2::new(bb.x, bb.y));
                let (x1, y1) = vp.w2s(Vec2::new(bb.max_x(), bb.max_y()));
                room_screen_boxes.push((
                    pr.id.clone(),
                    Rectangle::new(Point::new(x0, y0), Size::new((x1 - x0).max(1.0), (y1 - y0).max(1.0))),
                ));
            }

            // 5. Collision-aware labels, derived dimensions/areas, and lock chips.
            for pr in &floor.rooms {
                let Some(fp) = self.editor.project.footprint(&pr.fp_id) else {
                    continue;
                };
                draw_room_annotations(
                    &mut frame,
                    self.editor,
                    self.settings,
                    fp,
                    &pr.id,
                    pr.role,
                    &room_screen_boxes,
                    vp,
                );
            }
        }

        // 6. Single-room resize handles (multi-resize intentionally out of scope).
        for h in self.editor.active_handles() {
            let (hx, hy) = vp.w2s(h.pos);
            let is_hovered = self.editor.hovered_handle.is_some_and(|hh| hh.id == h.id);
            let half = if is_hovered { 5.2 } else { 4.2 };
            let rect = Path::rectangle(
                Point::new(hx - half, hy - half),
                Size::new(half * 2.0, half * 2.0),
            );
            if h.rejected {
                frame.fill(&rect, Color::from_rgb(0.84, 0.85, 0.87));
                frame.stroke(
                    &rect,
                    Stroke::default().with_color(theme::INK_MUTED).with_width(1.4),
                );
            } else {
                frame.fill(&rect, Color::WHITE);
                frame.stroke(
                    &rect,
                    Stroke::default()
                        .with_color(if is_hovered { theme::ACCENT_HOVER } else { theme::ACCENT })
                        .with_width(if is_hovered { 2.0 } else { 1.6 }),
                );
            }
        }

        // 7. Transient gestures: draw preview & marquee rectangle.
        if let Some(gesture) = &self.editor.gesture {
            match gesture {
                DragGesture::Draw { current, .. } => {
                    draw_draft_preview(&mut frame, current, vp);
                }
                DragGesture::Marquee { start, current, dragged, .. } if *dragged => {
                    let bb = BBox::from_points(*start, *current);
                    let (x0, y0) = vp.w2s(Vec2::new(bb.x, bb.y));
                    let (x1, y1) = vp.w2s(Vec2::new(bb.max_x(), bb.max_y()));
                    let path = Path::rectangle(
                        Point::new(x0, y0),
                        Size::new((x1 - x0).max(1.0), (y1 - y0).max(1.0)),
                    );
                    frame.fill(&path, Color::from_rgba(0.243, 0.435, 0.659, 0.10));
                    let dash = [5.0_f32, 3.5_f32];
                    frame.stroke(
                        &path,
                        Stroke {
                            width: 1.4,
                            style: canvas::Style::Solid(theme::ACCENT),
                            line_dash: LineDash { segments: &dash, offset: 0 },
                            ..Stroke::default()
                        },
                    );
                }
                _ => {}
            }
        }

        // 8. CAD Snap overlays: dashed teal guides + distinct markers + kind pill.
        draw_snap_overlays(&mut frame, self.editor, vp);

        // 9. Live cursor measurement chip during drag or rejected-handle hover.
        draw_measurement_chip(&mut frame, bounds.size(), self.editor, self.settings);

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.modal_open || !cursor.is_over(bounds) {
            return mouse::Interaction::default();
        }
        if matches!(self.editor.gesture, Some(DragGesture::Pan { .. })) {
            return mouse::Interaction::Grabbing;
        }
        if self.editor.space_held {
            return mouse::Interaction::Grab;
        }
        if self.editor.tool != Tool::Select {
            return mouse::Interaction::Crosshair;
        }
        if let Some(h) = self.editor.hovered_handle {
            if h.rejected {
                return mouse::Interaction::NotAllowed;
            }
            return match h.dir {
                HandleDir::EW => mouse::Interaction::ResizingHorizontally,
                HandleDir::NS => mouse::Interaction::ResizingVertically,
                HandleDir::NWSE => mouse::Interaction::ResizingDiagonallyDown,
                HandleDir::NESW => mouse::Interaction::ResizingDiagonallyUp,
                HandleDir::Move => mouse::Interaction::Grab,
            };
        }
        if matches!(self.editor.gesture, Some(DragGesture::Move { .. })) {
            return mouse::Interaction::Grabbing;
        }
        if self.editor.hovered_presence_id.is_some() {
            return mouse::Interaction::Pointer;
        }
        mouse::Interaction::default()
    }
}

fn shape_to_path(geom: &ShapeGeometry, vp: Viewport) -> Path {
    match *geom {
        ShapeGeometry::Rect { x, y, w, h } => {
            let (sx, sy) = vp.w2s(Vec2::new(x, y));
            Path::rectangle(
                Point::new(sx, sy),
                Size::new((w * vp.zoom) as f32, (h * vp.zoom) as f32),
            )
        }
        ShapeGeometry::Circle { cx, cy, r } => {
            let (sx, sy) = vp.w2s(Vec2::new(cx, cy));
            Path::circle(Point::new(sx, sy), (r * vp.zoom) as f32)
        }
        ShapeGeometry::Tri { .. } | ShapeGeometry::L { .. } => {
            let pts = geom.outline_polygon().unwrap_or_default();
            Path::new(|b| {
                if let Some(first) = pts.first() {
                    let (fx, fy) = vp.w2s(*first);
                    b.move_to(Point::new(fx, fy));
                    for p in &pts[1..] {
                        let (px, py) = vp.w2s(*p);
                        b.line_to(Point::new(px, py));
                    }
                    b.close();
                }
            })
        }
    }
}

fn draw_grid(frame: &mut Frame, size: Size, vp: Viewport, base_step_m: f64) {
    let Some(step) = effective_grid_step(base_step_m, vp.zoom) else {
        return;
    };
    let top_left = vp.s2w(0.0, 0.0);
    let bottom_right = vp.s2w(f64::from(size.width), f64::from(size.height));

    let ix0 = (top_left.x / step).floor() as i64 - 1;
    let ix1 = (bottom_right.x / step).ceil() as i64 + 1;
    let iy0 = (top_left.y / step).floor() as i64 - 1;
    let iy1 = (bottom_right.y / step).ceil() as i64 + 1;

    // Safety cap against pathological inputs.
    if (ix1 - ix0) > 600 || (iy1 - iy0) > 600 {
        return;
    }

    let minor_stroke = Stroke::default().with_color(theme::GRID_MINOR).with_width(1.0);
    let major_stroke = Stroke::default().with_color(theme::GRID_MAJOR).with_width(1.1);

    for ix in ix0..=ix1 {
        let wx = ix as f64 * step;
        let (sx, _) = vp.w2s(Vec2::new(wx, 0.0));
        let is_major = ix.rem_euclid(5) == 0;
        frame.stroke(
            &Path::line(Point::new(sx, 0.0), Point::new(sx, size.height)),
            if is_major { major_stroke } else { minor_stroke },
        );
    }

    for iy in iy0..=iy1 {
        let wy = iy as f64 * step;
        let (_, sy) = vp.w2s(Vec2::new(0.0, wy));
        let is_major = iy.rem_euclid(5) == 0;
        frame.stroke(
            &Path::line(Point::new(0.0, sy), Point::new(size.width, sy)),
            if is_major { major_stroke } else { minor_stroke },
        );
    }
}

fn draw_origin_crosshair(frame: &mut Frame, size: Size, vp: Viewport) {
    let (ox, oy) = vp.w2s(Vec2::ZERO);
    if ox >= -20.0 && ox <= size.width + 20.0 && oy >= -20.0 && oy <= size.height + 20.0 {
        let s = Stroke::default().with_color(theme::ORIGIN_CROSS).with_width(1.2);
        frame.stroke(&Path::line(Point::new(ox - 9.0, oy), Point::new(ox + 9.0, oy)), s);
        frame.stroke(&Path::line(Point::new(ox, oy - 9.0), Point::new(ox, oy + 9.0)), s);
    }
}

fn draw_trace_room(frame: &mut Frame, fp: &Footprint, vp: Viewport) {
    let path = shape_to_path(&fp.geometry, vp);
    let trace_color = Color::from_rgba(0.106, 0.145, 0.188, 0.24);
    let dash = [4.0_f32, 4.0_f32];
    frame.stroke(
        &path,
        Stroke {
            width: 1.1,
            style: canvas::Style::Solid(trace_color),
            line_dash: LineDash { segments: &dash, offset: 0 },
            ..Stroke::default()
        },
    );
    let (cx, cy) = vp.w2s(fp.geometry.center());
    frame.fill_text(Text {
        content: fp.label.clone(),
        position: Point::new(cx, cy),
        color: Color::from_rgba(0.106, 0.145, 0.188, 0.28),
        size: iced::Pixels(11.0),
        align_x: text::Alignment::Center,
        align_y: alignment::Vertical::Center,
        ..Text::default()
    });
}

fn draw_room(
    frame: &mut Frame,
    editor: &EditorState,
    fp: &Footprint,
    role: PresenceRole,
    selected: bool,
    hovered: bool,
    vp: Viewport,
) {
    let path = shape_to_path(&fp.geometry, vp);

    match role {
        PresenceRole::Occupied => {
            // Live colour preview overrides selected rooms while custom picker is open.
            let eff = editor.project.effective_fill(fp);
            let fill_hex = if selected {
                editor.preview_fill_hex.as_deref().unwrap_or(eff.hex())
            } else {
                eff.hex()
            };
            frame.fill(&path, hex_to_color(fill_hex));

            if selected {
                frame.fill(&path, theme::SELECTION_WASH);
            }

            let stroke_col = if selected { theme::ACCENT } else { theme::INK };
            let stroke_w = if selected {
                2.1
            } else if hovered {
                2.0
            } else {
                1.35
            };
            frame.stroke(
                &path,
                Stroke::default().with_color(stroke_col).with_width(stroke_w),
            );
        }
        PresenceRole::OpenToBelow => {
            // Opening to below: unfilled dashed outline, selectable and resizable.
            if selected {
                frame.fill(&path, Color::from_rgba(0.243, 0.435, 0.659, 0.08));
            }
            let dash = [6.5_f32, 4.5_f32];
            let stroke_col = if selected { theme::ACCENT } else { theme::INK };
            frame.stroke(
                &path,
                Stroke {
                    width: if selected || hovered { 2.0 } else { 1.4 },
                    style: canvas::Style::Solid(stroke_col),
                    line_dash: LineDash { segments: &dash, offset: 0 },
                    ..Stroke::default()
                },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_room_annotations(
    frame: &mut Frame,
    editor: &EditorState,
    settings: &AppSettings,
    fp: &Footprint,
    presence_id: &str,
    role: PresenceRole,
    all_boxes: &[(String, Rectangle)],
    vp: Viewport,
) {
    let show_label = settings.show_labels && fp.show_label;
    let show_dims = settings.show_dims && fp.show_dims && role == PresenceRole::Occupied;

    let (cx, cy) = vp.w2s(fp.geometry.center());
    let bb = fp.geometry.bbox();
    let (_, top_y) = vp.w2s(Vec2::new(bb.x, bb.y));
    let (_, bot_y) = vp.w2s(Vec2::new(bb.x, bb.max_y()));

    // Openings show name label only (no dims/area/lock chip).
    if role == PresenceRole::OpenToBelow {
        if show_label {
            frame.fill_text(Text {
                content: format!("{} (opening)", fp.label),
                position: Point::new(cx, cy),
                color: theme::INK_MUTED,
                size: iced::Pixels(11.5),
                align_x: text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
        return;
    }

    // Build stacked 3-line block: Room Name / Dims / Area (v6 design).
    let dims_str = fp.geometry.dims_readout(settings.unit);
    let area_str = format_area(fp.geometry.area(), settings.unit);

    if show_label || show_dims {
        let mut lines: Vec<(String, f32, Font, Color)> = Vec::new();
        if show_label {
            lines.push((fp.label.clone(), 12.5, Font::DEFAULT, theme::INK));
        }
        if show_dims {
            lines.push((dims_str, 10.5, Font::MONOSPACE, theme::INK_MUTED));
            lines.push((area_str, 10.5, Font::MONOSPACE, theme::INK_MUTED));
        }

        let max_chars = lines.iter().map(|(s, ..)| s.chars().count()).max().unwrap_or(4);
        let block_w = (max_chars as f32 * 6.8).max(46.0);
        let line_h = 14.5_f32;
        let block_h = lines.len() as f32 * line_h;

        // If label is hidden, dims+area fall back cleanly below the shape.
        let (anchor_x, anchor_y, needs_leader) = if !show_label {
            (cx, bot_y + block_h * 0.5 + 8.0, false)
        } else {
            // Collision-aware placement: center -> above -> below -> center with leader line.
            let candidates = [
                (cx, cy),
                (cx, top_y - block_h * 0.5 - 10.0),
                (cx, bot_y + block_h * 0.5 + 10.0),
            ];
            let overlaps_other = |ax: f32, ay: f32| {
                let r = Rectangle::new(
                    Point::new(ax - block_w * 0.5, ay - block_h * 0.5),
                    Size::new(block_w, block_h),
                );
                all_boxes.iter().any(|(id, ob)| {
                    id != presence_id
                        && r.x < ob.x + ob.width
                        && r.x + r.width > ob.x
                        && r.y < ob.y + ob.height
                        && r.y + r.height > ob.y
                })
            };

            if let Some(&(ax, ay)) = candidates.iter().find(|&&(ax, ay)| !overlaps_other(ax, ay)) {
                (ax, ay, false)
            } else {
                (cx, top_y - block_h * 0.5 - 12.0, true)
            }
        };

        if needs_leader {
            frame.stroke(
                &Path::line(Point::new(cx, cy), Point::new(anchor_x, anchor_y + block_h * 0.5)),
                Stroke::default()
                    .with_color(Color::from_rgba(0.106, 0.145, 0.188, 0.45))
                    .with_width(1.0),
            );
        }

        let start_y = anchor_y - block_h * 0.5 + line_h * 0.5;
        for (idx, (content, sz, font, color)) in lines.into_iter().enumerate() {
            frame.fill_text(Text {
                content,
                position: Point::new(anchor_x, start_y + idx as f32 * line_h),
                color,
                size: iced::Pixels(sz),
                font,
                align_x: text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
    }

    // Lock badge chip pinned above locked occupied room (green exact / amber drifted).
    if fp.area_lock {
        let drifted = editor.is_footprint_drifted(fp);
        let text_content = if drifted {
            format!("LOCK {} · not exact", format_area(fp.geometry.area(), settings.unit))
        } else {
            format!("LOCK {}", format_area(fp.geometry.area(), settings.unit))
        };
        let chip_w = (text_content.chars().count() as f32 * 6.5 + 14.0).max(86.0);
        let chip_h = 18.0_f32;
        let chip_x = cx - chip_w * 0.5;
        let chip_y = top_y - chip_h - 6.0;
        let bg = if drifted { theme::DRIFT_AMBER_BG } else { theme::LOCK_GREEN_BG };
        let fg = if drifted { theme::DRIFT_AMBER } else { theme::LOCK_GREEN };

        let pill = Path::rectangle(Point::new(chip_x, chip_y), Size::new(chip_w, chip_h));
        frame.fill(&pill, bg);
        frame.stroke(&pill, Stroke::default().with_color(fg).with_width(1.1));
        frame.fill_text(Text {
            content: text_content,
            position: Point::new(cx, chip_y + chip_h * 0.5),
            color: fg,
            size: iced::Pixels(10.0),
            font: Font::MONOSPACE,
            align_x: text::Alignment::Center,
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
    }
}

fn draw_draft_preview(frame: &mut Frame, geom: &ShapeGeometry, vp: Viewport) {
    let path = shape_to_path(geom, vp);
    frame.fill(&path, Color::from_rgba(0.243, 0.435, 0.659, 0.12));
    let dash = [6.0_f32, 4.0_f32];
    frame.stroke(
        &path,
        Stroke {
            width: 1.7,
            style: canvas::Style::Solid(theme::ACCENT),
            line_dash: LineDash { segments: &dash, offset: 0 },
            ..Stroke::default()
        },
    );
}

fn draw_snap_overlays(frame: &mut Frame, editor: &EditorState, vp: Viewport) {
    if editor.active_snaps.is_empty() {
        return;
    }
    let dash = [4.0_f32, 3.0_f32];
    let guide_stroke = Stroke {
        width: 1.2,
        style: canvas::Style::Solid(theme::SNAP_TEAL),
        line_dash: LineDash { segments: &dash, offset: 0 },
        ..Stroke::default()
    };
    let marker_stroke = Stroke::default().with_color(theme::SNAP_TEAL).with_width(1.6);

    for hit in &editor.active_snaps {
        for g in &hit.guides {
            let (x0, y0) = vp.w2s(g.from);
            let (x1, y1) = vp.w2s(g.to);
            frame.stroke(&Path::line(Point::new(x0, y0), Point::new(x1, y1)), guide_stroke);
        }

        let (sx, sy) = vp.w2s(hit.point);
        match hit.kind {
            SnapKind::Vertex => {
                let r = Path::rectangle(Point::new(sx - 4.0, sy - 4.0), Size::new(8.0, 8.0));
                frame.fill(&r, Color::WHITE);
                frame.stroke(&r, marker_stroke);
            }
            SnapKind::Midpoint => {
                let tri = Path::new(|b| {
                    b.move_to(Point::new(sx, sy - 5.0));
                    b.line_to(Point::new(sx + 5.0, sy + 4.0));
                    b.line_to(Point::new(sx - 5.0, sy + 4.0));
                    b.close();
                });
                frame.fill(&tri, Color::WHITE);
                frame.stroke(&tri, marker_stroke);
            }
            SnapKind::Center => {
                frame.stroke(&Path::circle(Point::new(sx, sy), 4.5), marker_stroke);
                frame.stroke(&Path::line(Point::new(sx - 6.0, sy), Point::new(sx + 6.0, sy)), marker_stroke);
                frame.stroke(&Path::line(Point::new(sx, sy - 6.0), Point::new(sx, sy + 6.0)), marker_stroke);
            }
            SnapKind::Grid | SnapKind::AlignX | SnapKind::AlignY => {
                frame.stroke(&Path::line(Point::new(sx - 5.0, sy), Point::new(sx + 5.0, sy)), marker_stroke);
                frame.stroke(&Path::line(Point::new(sx, sy - 5.0), Point::new(sx, sy + 5.0)), marker_stroke);
            }
        }
    }

    if let Some(first) = editor.active_snaps.first() {
        let (sx, sy) = vp.w2s(first.point);
        let label = first.kind.label();
        let w = (label.len() as f32 * 6.5 + 10.0).max(40.0);
        let pill = Path::rectangle(Point::new(sx + 8.0, sy - 18.0), Size::new(w, 16.0));
        frame.fill(&pill, theme::SNAP_TEAL);
        frame.fill_text(Text {
            content: label.to_string(),
            position: Point::new(sx + 8.0 + w * 0.5, sy - 10.0),
            color: Color::WHITE,
            size: iced::Pixels(9.5),
            font: Font::MONOSPACE,
            align_x: text::Alignment::Center,
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
    }
}

fn draw_measurement_chip(
    frame: &mut Frame,
    bounds_size: Size,
    editor: &EditorState,
    settings: &AppSettings,
) {
    let Some((cx, cy)) = editor.cursor_screen else {
        return;
    };

    let alt_prefix = if editor.alt_held && settings.snap {
        "ALT (snap off) · "
    } else {
        ""
    };

    enum ChipTone {
        Neutral,
        LockedExact,
        Drift,
    }

    let chip: Option<(String, ChipTone)> = if let Some(gesture) = &editor.gesture {
        match gesture {
            DragGesture::Move {
                anchor_fp_id,
                orig_geoms,
                moved,
                ..
            } if *moved => {
                let fp = editor.project.footprint(anchor_fp_id);
                let bb = fp.map(|f| f.geometry.bbox());
                bb.map(|b| {
                    let count_str = if orig_geoms.len() > 1 {
                        format!(" · {} rooms", orig_geoms.len())
                    } else {
                        String::new()
                    };
                    (
                        format!(
                            "{alt_prefix}X {}  Y {}{count_str}",
                            format_length(b.x, settings.unit),
                            format_length(b.y, settings.unit)
                        ),
                        ChipTone::Neutral,
                    )
                })
            }
            DragGesture::Resize { fp_id, moved, .. } if *moved => {
                editor.project.footprint(fp_id).map(|fp| {
                    let dims = fp.geometry.dims_readout(settings.unit);
                    let area = format_area(fp.geometry.area(), settings.unit);
                    if fp.area_lock {
                        let drifted = editor.live_drift.is_some()
                            || fp
                                .area_target
                                .is_some_and(|t| (fp.geometry.area() - t).abs() > AREA_EPS);
                        if drifted {
                            (
                                format!("{alt_prefix}{dims} · {area} (not exact)"),
                                ChipTone::Drift,
                            )
                        } else {
                            (
                                format!("{alt_prefix}{dims} · {area} (locked)"),
                                ChipTone::LockedExact,
                            )
                        }
                    } else {
                        (format!("{alt_prefix}{dims} · {area}"), ChipTone::Neutral)
                    }
                })
            }
            DragGesture::Draw { current, .. } => {
                let detail = match *current {
                    ShapeGeometry::Circle { r, .. } => {
                        format!(
                            "{alt_prefix}R {} · {}",
                            format_length(r, settings.unit),
                            format_area(current.area(), settings.unit)
                        )
                    }
                    _ => format!(
                        "{alt_prefix}{} · {}",
                        current.dims_readout(settings.unit),
                        format_area(current.area(), settings.unit)
                    ),
                };
                Some((detail, ChipTone::Neutral))
            }
            _ => None,
        }
    } else if editor.hovered_handle.is_some_and(|h| h.rejected) {
        Some((
            "Circle radius locked (1 DOF — unlock to resize)".to_string(),
            ChipTone::Drift,
        ))
    } else {
        None
    };

    let Some((label, tone)) = chip else {
        return;
    };

    let w = (label.chars().count() as f32 * 6.8 + 18.0).max(90.0);
    let h = 24.0_f32;
    let x = (cx + 16.0).min((bounds_size.width - w - 8.0).max(4.0));
    let y = (cy - 30.0).max(8.0);

    let (bg, border, fg) = match tone {
        ChipTone::Neutral => (theme::BG_CHROME, theme::BORDER_HAIRLINE, theme::TEXT_PRIMARY),
        ChipTone::LockedExact => (theme::LOCK_GREEN, theme::LOCK_GREEN_LIGHT, Color::WHITE),
        ChipTone::Drift => (theme::DRIFT_AMBER, theme::DRIFT_AMBER_LIGHT, Color::WHITE),
    };

    let rect = Path::rectangle(Point::new(x, y), Size::new(w, h));
    frame.fill(&rect, bg);
    frame.stroke(&rect, Stroke::default().with_color(border).with_width(1.2));
    frame.fill_text(Text {
        content: label,
        position: Point::new(x + w * 0.5, y + h * 0.5),
        color: fg,
        size: iced::Pixels(11.0),
        font: Font::MONOSPACE,
        align_x: text::Alignment::Center,
        align_y: alignment::Vertical::Center,
        ..Text::default()
    });
}
