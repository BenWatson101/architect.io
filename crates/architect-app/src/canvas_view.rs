//! GPU-accelerated infinite CAD drafting canvas (`iced::widget::canvas::Program`).
//!
//! Coordinates are strictly canvas-local via `cursor.position_in(bounds)`, eliminating
//! any screen-offset drift between hit testing, handles, marquee, grid, and painted shapes.

use crate::messages::Message;
use crate::theme::{self, hex_to_color, CanvasPalette};
use architect_core::editor::{
    AnnotHandle, ClipboardContent, DragGesture, EditorState, FreeDrawSnapOverride,
    MediaPlacePreview, MediaScaleDraft, RotateToolStage, Tool, Viewport,
};
use architect_core::geometry::{
    compute_leader_elbow_box, multiline_text_metrics, rotate_pt, symbol_primitives, text_lines,
    HandleDir, HandleId, SymbolPrimitive, AREA_EPS,
};
use architect_core::model::{
    Annotation, AnnotationKind, AppSettings, ArrowEnd, BBox, Footprint, PresenceRole,
    ShapeGeometry, SymbolKind, Vec2, VertexLock,
};
use architect_core::snap::{effective_grid_step, SnapKind};
use architect_core::units::{format_area_compact, format_length_compact};
use iced::alignment;
use iced::font;
use iced::keyboard;
use iced::mouse;
use iced::widget::canvas::{
    self, Action, Event, Frame, Geometry, LineCap, LineDash, LineJoin, Path, Stroke, Text,
};
use iced::widget::{image, text};
use iced::{Color, Font, Point, Rectangle, Renderer, Size, Theme};
use std::collections::HashMap;
use std::time::Instant;

/// Layer 0 (passive underlay): drafting paper, grid, origin crosshair, lower-floor trace,
/// and background imported Media (`behind_rooms == true`). Rendered in its own Iced layer
/// strictly behind rooms so images never bleed over vector room walls or fills.
pub struct DraftingUnderlayCanvas<'a> {
    pub editor: &'a EditorState,
    pub settings: &'a AppSettings,
    pub media_handles: &'a HashMap<String, image::Handle>,
}

impl<'a> canvas::Program<Message> for DraftingUnderlayCanvas<'a> {
    type State = ();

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
        let text_scale = self.settings.text_size_scale() as f32;
        let cp = CanvasPalette::from_hex(&self.settings.canvas_bg_hex);

        // 1. Edge-to-edge unbounded drafting canvas background (customizable in Settings).
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), cp.bg);

        // 2. Adaptive full-viewport drafting grid + subtle origin crosshair.
        if self.settings.grid {
            draw_grid(&mut frame, bounds.size(), vp, self.settings.grid_step_m, cp);
        }
        draw_origin_crosshair(&mut frame, bounds.size(), vp, cp);

        // 3. Optional faint non-interactive lower-floor alignment trace ("Below" toggle).
        if self.editor.trace_below
            && let Some(below_floor) = self.editor.project.floor_below(&self.editor.active_floor_id)
        {
            for pr in &below_floor.rooms {
                if let Some(fp) = self.editor.project.footprint(&pr.fp_id) {
                    draw_trace_room(&mut frame, fp, vp, text_scale, cp);
                }
            }
        }

        // 4. Background imported Media images (strictly behind Layer 1 rooms).
        if self.settings.show_annotations
            && let Some(floor) = self.editor.active_floor()
        {
            for an in &floor.annotations {
                if an.is_background_media() {
                    draw_media_image_only(&mut frame, self.media_handles, an, vp);
                }
            }
        }

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        mouse::Interaction::None
    }
}

/// Layer 2 (passive top overlay): foreground vector annotations above media, crisp Media borders,
/// handles, vertex lock badges, active drafts, Media placement/2-point scale overlays, CAD snaps,
/// and live cursor measurement chip. Rendered in its own top Iced layer so strokes/lines NEVER
/// underlap imported Media images!
pub struct DraftingOverlayCanvas<'a> {
    pub editor: &'a EditorState,
    pub settings: &'a AppSettings,
    pub media_handles: &'a HashMap<String, image::Handle>,
}

impl<'a> canvas::Program<Message> for DraftingOverlayCanvas<'a> {
    type State = ();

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
        let text_scale = self.settings.text_size_scale() as f32;

        // 1. Foreground non-media annotations positioned above the top foreground Media (or all
        //    foreground non-media annotations if no foreground Media exists), plus crisp borders
        //    for every Media annotation so borders sit cleanly above image pixels.
        if self.settings.show_annotations
            && let Some(floor) = self.editor.active_floor()
        {
            let last_fg_media_idx = floor.annotations.iter().rposition(|a| {
                matches!(
                    a.kind,
                    AnnotationKind::Media {
                        behind_rooms: false,
                        ..
                    }
                )
            });
            for (idx, an) in floor.annotations.iter().enumerate() {
                let is_sel = self.editor.is_annotation_selected(&an.id);
                let is_hov =
                    self.editor.hovered_annotation_id.as_deref() == Some(an.id.as_str());
                if matches!(an.kind, AnnotationKind::Media { .. }) {
                    draw_media_border_only(&mut frame, an, is_sel, is_hov, vp);
                } else if last_fg_media_idx.is_none_or(|m_idx| idx > m_idx) {
                    draw_annotation(
                        &mut frame,
                        self.editor,
                        self.media_handles,
                        an,
                        is_sel,
                        is_hov,
                        vp,
                        text_scale,
                    );
                }
            }
        }

        // 2. Single-room resize / rotation / room-label / polygon-vertex handles & vertex lock badges.
        draw_room_handles(&mut frame, self.editor, self.settings, vp);
        draw_vertex_lock_badges(&mut frame, self.editor, vp);

        // 2b. Selected annotation handles (Line vertices, Symbol resize/rotate, Media corners, Text leader).
        if self.settings.show_annotations {
            draw_annotation_handles(&mut frame, self.editor, vp, self.settings.text_size_scale());
        }

        // 3. Free-Draw sketch preview, M2P override preview, & N-click detail line preview.
        if let Some(draft) = &self.editor.free_draw_draft {
            draw_free_draw_draft(&mut frame, draft, vp);
        }
        if let Some(FreeDrawSnapOverride::MidBetweenTwoPoints {
            first_pt: Some(p1),
            preview_pt,
        }) = &self.editor.free_draw_snap_override
        {
            draw_m2p_preview(&mut frame, self.editor, *p1, *preview_pt, vp);
        }
        if let Some(draft) = &self.editor.annot_line_draft {
            draw_annot_line_draft(&mut frame, self.editor, draft, vp);
        }

        // 3b. Ctrl+V ghost outline preview following cursor (bottom-left bbox anchor).
        if let Some(preview) = self.editor.paste_preview {
            draw_paste_preview(
                &mut frame,
                self.editor,
                self.media_handles,
                preview.anchor,
                vp,
                text_scale,
            );
        }

        // 3c. Imported media placement outline preview (dashed box + dashed corner-to-corner X diagonals).
        if let Some(preview) = &self.editor.media_place_preview {
            draw_media_place_preview(&mut frame, preview, vp, self.settings);
        }

        // 3d. Imported media 2-point calibration overlay (strictly ABOVE every Media image!).
        if let Some(scale_draft) = &self.editor.media_scale_draft {
            draw_media_scale_overlay(&mut frame, scale_draft, vp, self.settings);
        }

        // 3e. 3-click Rotate tool pivot, reference ray, live rotated ray, & angle arc.
        if self.editor.rotate_draft.is_some() {
            draw_rotate_tool_overlay(&mut frame, self.editor, vp);
        }

        // 4. Transient gestures: room draw preview, annotation drafts, & marquee rectangle.
        if let Some(gesture) = &self.editor.gesture {
            match gesture {
                DragGesture::Draw { current, .. } => {
                    draw_draft_preview(&mut frame, current, vp);
                }
                DragGesture::Marquee {
                    start,
                    current,
                    dragged,
                    ..
                } if *dragged => {
                    let bb = BBox::from_points(*start, *current);
                    let (x0, y0) = vp.w2s(Vec2::new(bb.x, bb.y));
                    let (x1, y1) = vp.w2s(Vec2::new(bb.max_x(), bb.max_y()));
                    let path = Path::rectangle(
                        Point::new(x0, y0),
                        Size::new((x1 - x0).max(1.0), (y1 - y0).max(1.0)),
                    );
                    let left_to_right = current.x >= start.x;
                    if left_to_right {
                        frame.fill(&path, Color::from_rgba(0.243, 0.435, 0.659, 0.12));
                        frame.stroke(
                            &path,
                            Stroke::default().with_color(theme::ACCENT).with_width(1.4),
                        );
                    } else {
                        frame.fill(&path, Color::from_rgba(0.184, 0.420, 0.310, 0.14));
                        let dash = [6.0_f32, 4.0_f32];
                        frame.stroke(
                            &path,
                            Stroke {
                                width: 1.4,
                                style: canvas::Style::Solid(theme::LOCK_GREEN),
                                line_dash: LineDash {
                                    segments: &dash,
                                    offset: 0,
                                },
                                ..Stroke::default()
                            },
                        );
                    }
                }
                DragGesture::AnnotDrawScribble { pts, highlighter } => {
                    let (col, sw) = if *highlighter {
                        (
                            self.editor.annot_config.highlighter_color.clone(),
                            self.editor.annot_config.highlighter_width,
                        )
                    } else {
                        (
                            self.editor.annot_config.color.clone(),
                            self.editor.annot_config.stroke_width,
                        )
                    };
                    let preview = Annotation::new(
                        col,
                        sw,
                        AnnotationKind::Scribble {
                            pts: pts.clone(),
                            highlighter: *highlighter,
                        },
                    );
                    draw_annotation(
                        &mut frame,
                        self.editor,
                        self.media_handles,
                        &preview,
                        false,
                        false,
                        vp,
                        text_scale,
                    );
                }
                DragGesture::AnnotDrawSymbol {
                    start,
                    current,
                    dragged,
                } => {
                    let sym = self.editor.annot_config.symbol;
                    let (cx, cy, w, h) = if *dragged {
                        let bb = BBox::from_points(*start, *current);
                        (bb.center().x, bb.center().y, bb.w.max(0.3), bb.h.max(0.3))
                    } else {
                        let (dw, dh) = match sym {
                            SymbolKind::BreakArrow => (2.0, 0.9),
                            SymbolKind::NorthArrow => (0.9, 1.5),
                            _ => (1.1, 1.1),
                        };
                        (start.x, start.y, dw, dh)
                    };
                    let preview = Annotation::new(
                        self.editor.annot_config.color.clone(),
                        self.editor.annot_config.stroke_width,
                        AnnotationKind::Symbol {
                            symbol: sym,
                            cx,
                            cy,
                            w,
                            h,
                            rotation: 0.0,
                            filled: sym.is_enclosed() && self.editor.annot_config.symbol_filled,
                        },
                    );
                    draw_annotation(
                        &mut frame,
                        self.editor,
                        self.media_handles,
                        &preview,
                        false,
                        false,
                        vp,
                        text_scale,
                    );
                }
                _ => {}
            }
        }

        // 5. Live constraint rail, CAD Snap overlays, & Live cursor measurement chip.
        draw_active_vertex_constraint_guide(&mut frame, bounds.size(), self.editor, vp);
        draw_snap_overlays(&mut frame, self.editor, vp);
        draw_measurement_chip(&mut frame, bounds.size(), self.editor, self.settings);

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        mouse::Interaction::None
    }
}

pub struct DraftingCanvas<'a> {
    pub editor: &'a EditorState,
    pub settings: &'a AppSettings,
    pub media_handles: &'a HashMap<String, image::Handle>,
    pub ctrl_held: bool,
    pub shift_held: bool,
    pub modal_open: bool,
}

#[derive(Default)]
pub struct CanvasLocalState {
    last_click: Option<(Instant, Point)>,
    last_bounds: Option<(f32, f32)>,
    local_ctrl: bool,
    local_shift: bool,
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
                state.local_shift = mods.shift();
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                let pos = cursor.position_in(bounds)?;
                let shift = self.shift_held || state.local_shift;
                if shift {
                    state.dragging_here = false;
                }
                Some(
                    Action::publish(Message::CanvasRightClick {
                        x: pos.x,
                        y: pos.y,
                        shift,
                        canvas_w: bounds.width,
                        canvas_h: bounds.height,
                    })
                    .and_capture(),
                )
            }
            Event::Mouse(mouse::Event::ButtonPressed(
                btn @ (mouse::Button::Left | mouse::Button::Middle),
            )) => {
                let pos = cursor.position_in(bounds)?;
                let middle = matches!(btn, mouse::Button::Middle);

                // Detect double-click on Left button (within 360 ms and 6 px):
                // - Free-draw polygon room -> enter vertex-edit mode
                // - Text annotation -> edit text inline
                // - Standard room -> rename room inline
                // Skip while a gesture/click-move vertex is already active so quick drops never trigger double-click.
                if !middle
                    && self.editor.tool == Tool::Select
                    && !self.editor.space_held
                    && !self.editor.is_dragging()
                {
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

                // 2-click room tools (Rect/Circle/Tri/L), Free-draw, Glue, Rotate, Text placement,
                // Media placement/scaling, & active click-move vertex drops are click-based.
                let click_only = !middle
                    && !self.editor.space_held
                    && (self.editor.tool.draw_kind().is_some()
                        || self.editor.tool == Tool::FreeDraw
                        || self.editor.tool == Tool::Glue
                        || self.editor.tool == Tool::Rotate
                        || self.editor.is_click_moving_vertex()
                        || self.editor.media_place_preview.is_some()
                        || self.editor.media_scale_draft.is_some()
                        || (self.editor.tool == Tool::AnnotText
                            && self.editor.hovered_annot_handle.is_none()));
                state.dragging_here = !click_only;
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
            Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left | mouse::Button::Middle,
            )) => {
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
        let text_scale = self.settings.text_size_scale() as f32;
        let cp = CanvasPalette::from_hex(&self.settings.canvas_bg_hex);

        // Layer 1 (interactive middle layer): rooms, room annotations, glue seams, any foreground
        // non-media annotations stacked beneath foreground Media, and foreground Media images!
        // (Paper, grid, trace, & background Media live in Layer 0; borders, handles, overlays,
        //  Media scale calibration line, & snaps live in Layer 2 strictly ON TOP!)
        let mut other_geoms: Vec<(String, PresenceRole, &ShapeGeometry)> = Vec::new();
        if let Some(floor) = self.editor.active_floor() {
            for pr in &floor.rooms {
                let Some(fp) = self.editor.project.footprint(&pr.fp_id) else {
                    continue;
                };
                let selected = self.editor.is_presence_selected(&pr.id);
                let hovered = self.editor.hovered_presence_id.as_deref() == Some(pr.id.as_str());
                draw_room(&mut frame, self.editor, fp, pr.role, selected, hovered, vp, cp);
                other_geoms.push((pr.id.clone(), pr.role, &fp.geometry));
            }

            // Highlight hovered edge when in Free-Draw polygon vertex-edit mode.
            if let Some(edit_fp_id) = &self.editor.editing_poly_fp_id
                && let Some(fp) = self.editor.project.footprint(edit_fp_id)
                && let ShapeGeometry::Poly { pts } = &fp.geometry
                && let Some(edge_i) = self.editor.hovered_poly_edge
                && edge_i < pts.len()
            {
                let (x0, y0) = vp.w2s(pts[edge_i]);
                let (x1, y1) = vp.w2s(pts[(edge_i + 1) % pts.len()]);
                frame.stroke(
                    &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
                    Stroke::default()
                        .with_color(theme::ACCENT_HOVER)
                        .with_width(3.4),
                );
            }

            // Exact-geometry collision-aware labels, dims, and bold-green locked area text.
            for (my_idx, pr) in floor.rooms.iter().enumerate() {
                let Some(fp) = self.editor.project.footprint(&pr.fp_id) else {
                    continue;
                };
                draw_room_annotations(
                    &mut frame,
                    self.editor,
                    self.settings,
                    fp,
                    my_idx,
                    pr.role,
                    &other_geoms,
                    vp,
                    cp,
                );
            }

            // Glued wall seam indicators, padlock badges, & Glue-tool hover preview.
            draw_glue_overlays(&mut frame, self.editor, vp);

            // Foreground non-media annotations below the topmost foreground Media + foreground Media images.
            if self.settings.show_annotations {
                let last_fg_media_idx = floor.annotations.iter().rposition(|a| {
                    matches!(
                        a.kind,
                        AnnotationKind::Media {
                            behind_rooms: false,
                            ..
                        }
                    )
                });
                if let Some(m_idx) = last_fg_media_idx {
                    for (idx, an) in floor.annotations.iter().enumerate() {
                        if matches!(
                            an.kind,
                            AnnotationKind::Media {
                                behind_rooms: false,
                                ..
                            }
                        ) {
                            draw_media_image_only(&mut frame, self.media_handles, an, vp);
                        } else if !an.is_background_media() && idx < m_idx {
                            let is_sel = self.editor.is_annotation_selected(&an.id);
                            let is_hov = self.editor.hovered_annotation_id.as_deref()
                                == Some(an.id.as_str());
                            draw_annotation(
                                &mut frame,
                                self.editor,
                                self.media_handles,
                                an,
                                is_sel,
                                is_hov,
                                vp,
                                text_scale,
                            );
                        }
                    }
                }
            }
        }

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
        if self.editor.is_click_moving_vertex() {
            return mouse::Interaction::Grabbing;
        }
        if self.editor.paste_preview.is_some()
            || self.editor.media_place_preview.is_some()
            || self.editor.media_scale_draft.is_some()
        {
            return mouse::Interaction::Crosshair;
        }
        if let Some(ah) = self.editor.hovered_annot_handle {
            return match ah {
                AnnotHandle::TextMoveOnly => mouse::Interaction::Move,
                AnnotHandle::MediaCorner(0 | 2) => mouse::Interaction::ResizingDiagonallyDown,
                AnnotHandle::MediaCorner(1 | 3) => mouse::Interaction::ResizingDiagonallyUp,
                _ => mouse::Interaction::Grab,
            };
        }
        if self.editor.pending_custom_axis_lock.is_some() {
            return if self.editor.hovered_custom_axis_edge.is_some() {
                mouse::Interaction::Pointer
            } else {
                mouse::Interaction::Crosshair
            };
        }
        if self.editor.hovered_vertex_lock_idx.is_some() {
            return mouse::Interaction::Pointer;
        }
        if self.editor.tool == Tool::Glue {
            return if self.editor.hovered_glue_seam.is_some() {
                mouse::Interaction::Pointer
            } else {
                mouse::Interaction::Crosshair
            };
        }
        if self.editor.tool == Tool::Rotate {
            return if matches!(
                self.editor.rotate_draft.as_ref().map(|d| &d.stage),
                Some(RotateToolStage::Rotating { .. })
            ) {
                mouse::Interaction::Grabbing
            } else {
                mouse::Interaction::Crosshair
            };
        }
        if self.editor.tool != Tool::Select {
            return mouse::Interaction::Crosshair;
        }
        if let Some(h) = self.editor.hovered_handle {
            if h.rejected {
                return mouse::Interaction::NotAllowed;
            }
            if h.id == HandleId::RoomLabel {
                return mouse::Interaction::Move;
            }
            return match h.dir {
                HandleDir::EW => mouse::Interaction::ResizingHorizontally,
                HandleDir::NS => mouse::Interaction::ResizingVertically,
                HandleDir::NWSE => mouse::Interaction::ResizingDiagonallyDown,
                HandleDir::NESW => mouse::Interaction::ResizingDiagonallyUp,
                HandleDir::Move | HandleDir::Rotate => mouse::Interaction::Grab,
            };
        }
        if let Some(seam) = &self.editor.hovered_glue_seam {
            let dx = (seam.seg_b.x - seam.seg_a.x).abs();
            let dy = (seam.seg_b.y - seam.seg_a.y).abs();
            return if dy > dx * 1.5 {
                mouse::Interaction::ResizingHorizontally
            } else if dx > dy * 1.5 {
                mouse::Interaction::ResizingVertically
            } else {
                mouse::Interaction::Grab
            };
        }
        if matches!(
            self.editor.gesture,
            Some(DragGesture::Move { .. })
                | Some(DragGesture::GlueWallDrag { .. })
                | Some(DragGesture::Rotate { .. })
                | Some(DragGesture::MoveRoomLabel { .. })
                | Some(DragGesture::AnnotMove { .. })
                | Some(DragGesture::AnnotHandleDrag { .. })
        ) {
            return mouse::Interaction::Grabbing;
        }
        if self.editor.hovered_presence_id.is_some()
            || self.editor.hovered_annotation_id.is_some()
            || self.editor.hovered_poly_edge.is_some()
        {
            return mouse::Interaction::Pointer;
        }
        mouse::Interaction::default()
    }
}

fn shape_to_path(geom: &ShapeGeometry, vp: Viewport) -> Path {
    match geom {
        ShapeGeometry::Rect {
            x,
            y,
            w,
            h,
            rotation,
        } if rotation.abs() <= 1e-12 => {
            let (sx, sy) = vp.w2s(Vec2::new(*x, *y));
            Path::rectangle(
                Point::new(sx, sy),
                Size::new((w * vp.zoom) as f32, (h * vp.zoom) as f32),
            )
        }
        ShapeGeometry::Circle { cx, cy, r } => {
            let (sx, sy) = vp.w2s(Vec2::new(*cx, *cy));
            Path::circle(Point::new(sx, sy), (r * vp.zoom) as f32)
        }
        _ => {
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

/// Shared crisp 4-way drag-icon badge used for BOTH unattached Text leader move handles
/// and selected room label drag handles (`HandleId::RoomLabel`).
fn draw_move_badge(frame: &mut Frame, hx: f32, hy: f32, hovered: bool) {
    let half = if hovered { 9.5 } else { 8.5 };
    let badge = Path::rounded_rectangle(
        Point::new(hx - half, hy - half),
        Size::new(half * 2.0, half * 2.0),
        4.0.into(),
    );
    let bg = if hovered { theme::ACCENT } else { Color::WHITE };
    let fg = if hovered { Color::WHITE } else { theme::ACCENT };
    frame.fill(&badge, bg);
    frame.stroke(
        &badge,
        Stroke::default()
            .with_color(if hovered {
                theme::ACCENT_HOVER
            } else {
                theme::ACCENT
            })
            .with_width(1.5),
    );
    let arm = half - 3.2;
    let arrow = 2.2_f32;
    let icon_stroke = Stroke {
        width: 1.35,
        style: canvas::Style::Solid(fg),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    frame.stroke(
        &Path::line(Point::new(hx - arm, hy), Point::new(hx + arm, hy)),
        icon_stroke,
    );
    frame.stroke(
        &Path::line(Point::new(hx, hy - arm), Point::new(hx, hy + arm)),
        icon_stroke,
    );
    let tips = Path::new(|b| {
        b.move_to(Point::new(hx - arm + arrow, hy - arrow));
        b.line_to(Point::new(hx - arm, hy));
        b.line_to(Point::new(hx - arm + arrow, hy + arrow));
        b.move_to(Point::new(hx + arm - arrow, hy - arrow));
        b.line_to(Point::new(hx + arm, hy));
        b.line_to(Point::new(hx + arm - arrow, hy + arrow));
        b.move_to(Point::new(hx - arrow, hy - arm + arrow));
        b.line_to(Point::new(hx, hy - arm));
        b.line_to(Point::new(hx + arrow, hy - arm + arrow));
        b.move_to(Point::new(hx - arrow, hy + arm - arrow));
        b.line_to(Point::new(hx, hy + arm));
        b.line_to(Point::new(hx + arrow, hy + arm - arrow));
    });
    frame.stroke(&tips, icon_stroke);
}

fn draw_vertex_lock_badges(frame: &mut Frame, editor: &EditorState, vp: Viewport) {
    // 1. If actively picking a custom axis reference wall, highlight the hovered wall in bright teal!
    if let Some((a, b)) = editor.hovered_custom_axis_edge {
        let (x0, y0) = vp.w2s(a);
        let (x1, y1) = vp.w2s(b);
        frame.stroke(
            &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
            Stroke {
                width: 4.2,
                style: canvas::Style::Solid(theme::SNAP_TEAL),
                line_cap: LineCap::Round,
                ..Stroke::default()
            },
        );
    }

    let badges = editor.active_vertex_lock_badges();
    if badges.is_empty() {
        return;
    }

    let axis_dash = [4.5_f32, 3.0_f32];
    for b in badges {
        let (vx, vy) = vp.w2s(b.vertex_pos);
        let (bx, by) = vp.w2s(b.badge_pos);
        let hovered = editor.hovered_vertex_lock_idx == Some(b.vertex_idx);
        let picking_this = editor
            .pending_custom_axis_lock
            .as_ref()
            .is_some_and(|(id, idx)| id == &b.fp_id && *idx == b.vertex_idx);

        // Subtle dashed slide-axis rail through axis-locked vertices so constraints are unmistakable
        if let Some(u) = b.lock.axis_unit() {
            let half_len = if hovered || picking_this { 42.0_f32 } else { 22.0_f32 };
            let ux = u.x as f32;
            let uy = u.y as f32;
            let col = if hovered {
                theme::SNAP_TEAL
            } else {
                Color::from_rgba(0.051, 0.580, 0.533, 0.58)
            };
            frame.stroke(
                &Path::line(
                    Point::new(vx - ux * half_len, vy - uy * half_len),
                    Point::new(vx + ux * half_len, vy + uy * half_len),
                ),
                Stroke {
                    width: if hovered { 1.7 } else { 1.2 },
                    style: canvas::Style::Solid(col),
                    line_dash: LineDash {
                        segments: &axis_dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                },
            );
        }

        // Hairline tether from vertex corner to floating lock badge
        frame.stroke(
            &Path::line(Point::new(vx, vy), Point::new(bx, by)),
            Stroke::default()
                .with_color(Color::from_rgba(0.243, 0.435, 0.659, 0.42))
                .with_width(1.0),
        );

        let r = if hovered || picking_this { 9.2_f32 } else { 8.0_f32 };
        let circle = Path::circle(Point::new(bx, by), r);
        match b.lock {
            VertexLock::Unlocked => {
                frame.fill(&circle, Color::from_rgba(1.0, 1.0, 1.0, 0.94));
                frame.stroke(
                    &circle,
                    Stroke::default()
                        .with_color(if hovered || picking_this {
                            theme::ACCENT
                        } else {
                            Color::from_rgb8(0x94, 0xA3, 0xB8)
                        })
                        .with_width(1.4),
                );
                let fg = if hovered || picking_this {
                    theme::ACCENT
                } else {
                    Color::from_rgb8(0x64, 0x74, 0x8B)
                };
                // Open padlock body + lifted shackle (unlocked vertex icon)
                let body = Path::rectangle(Point::new(bx - 3.3, by - 0.5), Size::new(6.6, 4.6));
                frame.stroke(&body, Stroke::default().with_color(fg).with_width(1.2));
                let shackle = Path::new(|p| {
                    p.move_to(Point::new(bx - 2.1, by - 0.5));
                    p.line_to(Point::new(bx - 2.1, by - 3.3));
                    p.line_to(Point::new(bx + 2.1, by - 3.3));
                    p.line_to(Point::new(bx + 2.1, by - 2.2));
                });
                frame.stroke(&shackle, Stroke::default().with_color(fg).with_width(1.2));
            }
            VertexLock::Fixed => {
                // Closed blue padlock (Free lock — fixed for solver)
                frame.fill(
                    &circle,
                    if hovered || picking_this {
                        theme::ACCENT_HOVER
                    } else {
                        theme::ACCENT
                    },
                );
                frame.stroke(
                    &circle,
                    Stroke::default().with_color(Color::WHITE).with_width(1.4),
                );
                let body = Path::rectangle(Point::new(bx - 3.3, by - 0.5), Size::new(6.6, 4.6));
                frame.fill(&body, Color::WHITE);
                let shackle = Path::new(|p| {
                    p.move_to(Point::new(bx - 2.0, by - 0.5));
                    p.line_to(Point::new(bx - 2.0, by - 3.4));
                    p.line_to(Point::new(bx + 2.0, by - 3.4));
                    p.line_to(Point::new(bx + 2.0, by - 0.5));
                });
                frame.stroke(
                    &shackle,
                    Stroke::default().with_color(Color::WHITE).with_width(1.35),
                );
            }
            VertexLock::AxisX | VertexLock::AxisY | VertexLock::AxisCustom { .. } => {
                // Teal circle with oriented double-headed slide-axis arrow!
                let bg = if hovered || picking_this {
                    Color::from_rgb8(0x0F, 0x76, 0x6E)
                } else {
                    theme::SNAP_TEAL
                };
                frame.fill(&circle, bg);
                frame.stroke(
                    &circle,
                    Stroke::default().with_color(Color::WHITE).with_width(1.4),
                );
                let u = b.lock.axis_unit().unwrap_or(Vec2::new(1.0, 0.0));
                let ux = u.x as f32;
                let uy = u.y as f32;
                let px = -uy;
                let py = ux;
                let arm = 4.6_f32;
                let head = 2.0_f32;
                let a = Point::new(bx - ux * arm, by - uy * arm);
                let c = Point::new(bx + ux * arm, by + uy * arm);
                let arrow_stroke = Stroke {
                    width: 1.4,
                    style: canvas::Style::Solid(Color::WHITE),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                frame.stroke(&Path::line(a, c), arrow_stroke);
                let tips = Path::new(|p| {
                    p.move_to(Point::new(a.x + ux * head + px * head, a.y + uy * head + py * head));
                    p.line_to(a);
                    p.line_to(Point::new(a.x + ux * head - px * head, a.y + uy * head - py * head));
                    p.move_to(Point::new(c.x - ux * head + px * head, c.y - uy * head + py * head));
                    p.line_to(c);
                    p.line_to(Point::new(c.x - ux * head - px * head, c.y - uy * head - py * head));
                });
                frame.stroke(&tips, arrow_stroke);
            }
        }
    }
}

fn draw_room_handles(
    frame: &mut Frame,
    editor: &EditorState,
    settings: &AppSettings,
    vp: Viewport,
) {
    let handles = editor.active_handles_scaled(settings);
    if handles.is_empty() {
        return;
    }

    // Draw stem line for the rotation knob when present.
    if let Some(fp) = editor.anchor_footprint()
        && handles.iter().any(|h| h.id == HandleId::Rotate)
        && let Some((stem_base, rot_pos)) = fp.geometry.rotation_handle_pos(vp.zoom)
    {
        let (bx, by) = vp.w2s(stem_base);
        let (rx, ry) = vp.w2s(rot_pos);
        frame.stroke(
            &Path::line(Point::new(bx, by), Point::new(rx, ry)),
            Stroke::default().with_color(theme::ACCENT).with_width(1.3),
        );
    }

    let poly_edit = editor
        .anchor_footprint()
        .is_some_and(|fp| editor.is_editing_poly(&fp.id));

    for h in handles {
        let (hx, hy) = vp.w2s(h.pos);
        let is_hovered = editor.hovered_handle.is_some_and(|hh| hh.id == h.id);

        if h.id == HandleId::RoomLabel {
            draw_move_badge(frame, hx, hy, is_hovered);
            continue;
        }

        if h.id == HandleId::Rotate {
            let r = if is_hovered { 6.5 } else { 5.4 };
            let circle = Path::circle(Point::new(hx, hy), r);
            frame.fill(&circle, Color::WHITE);
            frame.stroke(
                &circle,
                Stroke::default()
                    .with_color(if is_hovered {
                        theme::ACCENT_HOVER
                    } else {
                        theme::ACCENT
                    })
                    .with_width(if is_hovered { 2.2 } else { 1.7 }),
            );
            // Crisp inner dot to distinguish rotation knob visually from square resize handles.
            frame.fill(&Path::circle(Point::new(hx, hy), 2.0), theme::ACCENT);
            continue;
        }

        if let HandleId::PolyMid(edge_i) = h.id {
            // Visually distinct edge-aligned midpoint grip bar (clearly separate from vertex circles/squares!)
            let (tx, ty) = editor
                .anchor_footprint()
                .and_then(|fp| fp.geometry.wall_edge(edge_i))
                .map(|(a, b)| {
                    let (ax, ay) = vp.w2s(a);
                    let (bx, by) = vp.w2s(b);
                    let dx = bx - ax;
                    let dy = by - ay;
                    let len = dx.hypot(dy);
                    if len > 1e-3 {
                        (dx / len, dy / len)
                    } else {
                        (1.0, 0.0)
                    }
                })
                .unwrap_or((1.0, 0.0));
            let nx = -ty;
            let ny = tx;
            let half_l = if is_hovered { 6.8 } else { 5.6 };
            let half_t = if is_hovered { 3.0 } else { 2.4 };
            let bar = Path::new(|b| {
                b.move_to(Point::new(
                    hx - tx * half_l - nx * half_t,
                    hy - ty * half_l - ny * half_t,
                ));
                b.line_to(Point::new(
                    hx + tx * half_l - nx * half_t,
                    hy + ty * half_l - ny * half_t,
                ));
                b.line_to(Point::new(
                    hx + tx * half_l + nx * half_t,
                    hy + ty * half_l + ny * half_t,
                ));
                b.line_to(Point::new(
                    hx - tx * half_l + nx * half_t,
                    hy - ty * half_l + ny * half_t,
                ));
                b.close();
            });
            frame.fill(&bar, Color::WHITE);
            frame.stroke(
                &bar,
                Stroke::default()
                    .with_color(if is_hovered {
                        theme::ACCENT_HOVER
                    } else {
                        theme::SNAP_TEAL
                    })
                    .with_width(if is_hovered { 2.1 } else { 1.7 }),
            );
            continue;
        }

        if poly_edit {
            let r = if is_hovered { 6.2 } else { 5.0 };
            let c = Path::circle(Point::new(hx, hy), r);
            frame.fill(&c, Color::WHITE);
            frame.stroke(
                &c,
                Stroke::default()
                    .with_color(if is_hovered {
                        theme::ACCENT_HOVER
                    } else {
                        theme::ACCENT
                    })
                    .with_width(if is_hovered { 2.2 } else { 1.8 }),
            );
            continue;
        }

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
                    .with_color(if is_hovered {
                        theme::ACCENT_HOVER
                    } else {
                        theme::ACCENT
                    })
                    .with_width(if is_hovered { 2.0 } else { 1.6 }),
            );
        }
    }
}

fn draw_annotation_handles(
    frame: &mut Frame,
    editor: &EditorState,
    vp: Viewport,
    text_scale: f64,
) {
    let handles = editor.active_annot_handles_scaled(text_scale);
    if handles.is_empty() {
        return;
    }

    if let Some(an) = editor.selected_annotation()
        && let AnnotationKind::Symbol {
            cx,
            cy,
            h,
            rotation,
            ..
        } = an.kind
        && let Some((_, rot_pos)) = handles
            .iter()
            .find(|(kind, _)| *kind == AnnotHandle::SymbolRotate)
    {
        let top = rotate_pt(Vec2::new(cx, cy - h * 0.5), Vec2::new(cx, cy), rotation);
        let (tx, ty) = vp.w2s(top);
        let (rx, ry) = vp.w2s(*rot_pos);
        frame.stroke(
            &Path::line(Point::new(tx, ty), Point::new(rx, ry)),
            Stroke::default().with_color(theme::ACCENT).with_width(1.2),
        );
    }

    let leader_attached = editor.selected_annotation().is_some_and(|an| {
        matches!(
            an.kind,
            AnnotationKind::Text {
                has_leader: true,
                leader_attach: Some(_),
                ..
            }
        )
    });

    for (kind, pos) in handles {
        let (hx, hy) = vp.w2s(pos);
        let hovered = editor.hovered_annot_handle == Some(kind);

        if kind == AnnotHandle::TextMoveOnly {
            draw_move_badge(frame, hx, hy, hovered);
            continue;
        }

        let r = if hovered { 5.8 } else { 4.8 };
        let path = if matches!(kind, AnnotHandle::SymbolCornerSE | AnnotHandle::MediaCorner(_)) {
            Path::rectangle(Point::new(hx - r, hy - r), Size::new(r * 2.0, r * 2.0))
        } else {
            Path::circle(Point::new(hx, hy), r)
        };
        let is_attached_leader = kind == AnnotHandle::LeaderTip && leader_attached;
        frame.fill(
            &path,
            if is_attached_leader {
                theme::SNAP_TEAL
            } else {
                Color::WHITE
            },
        );
        frame.stroke(
            &path,
            Stroke::default()
                .with_color(if is_attached_leader {
                    Color::WHITE
                } else if hovered {
                    theme::ACCENT_HOVER
                } else {
                    theme::ACCENT
                })
                .with_width(1.8),
        );
    }
}

fn draw_free_draw_draft(
    frame: &mut Frame,
    draft: &architect_core::editor::FreeDrawDraft,
    vp: Viewport,
) {
    if draft.pts.is_empty() {
        return;
    }

    // Subtle translucent fill preview when closing is hovered and valid.
    if draft.closing_hover && !draft.invalid_segment && draft.pts.len() >= 3 {
        let poly = Path::new(|b| {
            let (fx, fy) = vp.w2s(draft.pts[0]);
            b.move_to(Point::new(fx, fy));
            for p in &draft.pts[1..] {
                let (px, py) = vp.w2s(*p);
                b.line_to(Point::new(px, py));
            }
            b.close();
        });
        frame.fill(&poly, Color::from_rgba(0.184, 0.420, 0.310, 0.14));
    }

    // Placed straight walls
    if draft.pts.len() >= 2 {
        let path = Path::new(|b| {
            let (fx, fy) = vp.w2s(draft.pts[0]);
            b.move_to(Point::new(fx, fy));
            for p in &draft.pts[1..] {
                let (px, py) = vp.w2s(*p);
                b.line_to(Point::new(px, py));
            }
        });
        frame.stroke(
            &path,
            Stroke {
                width: 2.0,
                style: canvas::Style::Solid(theme::INK),
                line_join: LineJoin::Round,
                line_cap: LineCap::Round,
                ..Stroke::default()
            },
        );
    }

    // Live rubber-band preview line from last vertex to cursor
    if let (Some(&last), Some(prev)) = (draft.pts.last(), draft.preview_pt) {
        let (lx, ly) = vp.w2s(last);
        let (px, py) = vp.w2s(prev);
        let col = if draft.invalid_segment {
            theme::DANGER_RED
        } else if draft.closing_hover {
            theme::LOCK_GREEN
        } else {
            theme::ACCENT
        };
        let dash = [6.0_f32, 4.0_f32];
        frame.stroke(
            &Path::line(Point::new(lx, ly), Point::new(px, py)),
            Stroke {
                width: 1.9,
                style: canvas::Style::Solid(col),
                line_dash: LineDash {
                    segments: &dash,
                    offset: 0,
                },
                ..Stroke::default()
            },
        );
    }

    // Vertices + glowing close ring around pts[0] once >= 3 points exist
    for (i, &p) in draft.pts.iter().enumerate() {
        let (sx, sy) = vp.w2s(p);
        if i == 0 && draft.pts.len() >= 3 {
            let ring_col = if draft.closing_hover && !draft.invalid_segment {
                theme::LOCK_GREEN
            } else {
                theme::SNAP_TEAL
            };
            let ring_r = if draft.closing_hover { 9.5 } else { 7.5 };
            frame.stroke(
                &Path::circle(Point::new(sx, sy), ring_r),
                Stroke::default().with_color(ring_col).with_width(1.8),
            );
        }
        let dot = Path::circle(Point::new(sx, sy), 4.0);
        frame.fill(&dot, Color::WHITE);
        frame.stroke(
            &dot,
            Stroke::default().with_color(theme::ACCENT).with_width(1.6),
        );
    }
}

fn draw_annot_line_draft(
    frame: &mut Frame,
    editor: &EditorState,
    draft: &architect_core::editor::AnnotLineDraft,
    vp: Viewport,
) {
    if draft.pts.is_empty() {
        return;
    }
    let cfg = &editor.annot_config;
    let base_col = hex_to_color(&cfg.color);
    let sw = cfg.stroke_width as f32;
    let dash = [7.0_f32, 4.5_f32];
    let placed_stroke = Stroke {
        width: sw,
        style: canvas::Style::Solid(base_col),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        line_dash: if cfg.line_dashed {
            LineDash {
                segments: &dash,
                offset: 0,
            }
        } else {
            LineDash::default()
        },
    };

    // 1. Committed polyline segments so far
    let screen_pts: Vec<Point> = draft
        .pts
        .iter()
        .map(|p| {
            let (sx, sy) = vp.w2s(*p);
            Point::new(sx, sy)
        })
        .collect();
    if screen_pts.len() >= 2 {
        let path = Path::new(|b| {
            b.move_to(screen_pts[0]);
            for &pt in &screen_pts[1..] {
                b.line_to(pt);
            }
        });
        frame.stroke(&path, placed_stroke);
    }

    // 2. Live rubber-band segment from the last placed vertex to the cursor
    let preview_pt = draft.preview_pt.and_then(|p| {
        let (sx, sy) = vp.w2s(p);
        let pt = Point::new(sx, sy);
        let last = *screen_pts.last()?;
        ((pt.x - last.x).hypot(pt.y - last.y) >= 2.0).then_some(pt)
    });

    if let (Some(&last), Some(prev)) = (screen_pts.last(), preview_pt) {
        let ghost_col = Color::from_rgba(base_col.r, base_col.g, base_col.b, 0.55);
        let preview_dash = [6.0_f32, 4.0_f32];
        frame.stroke(
            &Path::line(last, prev),
            Stroke {
                width: sw,
                style: canvas::Style::Solid(ghost_col),
                line_cap: LineCap::Round,
                line_dash: LineDash {
                    segments: &preview_dash,
                    offset: 0,
                },
                ..Stroke::default()
            },
        );
    }

    // 3. Preview start & end arrows along the active chain
    let mut full_pts = screen_pts.clone();
    if let Some(prev) = preview_pt {
        full_pts.push(prev);
    }
    if full_pts.len() >= 2 {
        let n = full_pts.len();
        draw_arrow_end_canvas(frame, full_pts[0], full_pts[1], cfg.start_arrow, base_col, sw);
        let end_col = if preview_pt.is_some() {
            Color::from_rgba(base_col.r, base_col.g, base_col.b, 0.65)
        } else {
            base_col
        };
        draw_arrow_end_canvas(
            frame,
            full_pts[n - 1],
            full_pts[n - 2],
            cfg.end_arrow,
            end_col,
            sw,
        );
    }

    // 4. Placed vertex dots (matching Free-Draw visual style)
    for (i, &pt) in screen_pts.iter().enumerate() {
        let is_last = i + 1 == screen_pts.len();
        let r = if is_last { 4.4 } else { 3.8 };
        let dot = Path::circle(pt, r);
        frame.fill(&dot, Color::WHITE);
        frame.stroke(
            &dot,
            Stroke::default()
                .with_color(if is_last { theme::ACCENT } else { base_col })
                .with_width(1.6),
        );
    }
}

fn draw_arrow_end_canvas(
    frame: &mut Frame,
    tip: Point,
    from: Point,
    style: ArrowEnd,
    color: Color,
    sw: f32,
) {
    if style == ArrowEnd::None {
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
    let size = (sw * 4.4).clamp(9.0, 24.0);
    match style {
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
            let vee = Path::new(|b| {
                b.move_to(Point::new(bx + px * hw, by + py * hw));
                b.line_to(tip);
                b.line_to(Point::new(bx - px * hw, by - py * hw));
            });
            frame.stroke(
                &vee,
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
            let r = (sw * 1.9).clamp(3.5, 9.0);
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
fn draw_annotation(
    frame: &mut Frame,
    editor: &EditorState,
    media_handles: &HashMap<String, image::Handle>,
    an: &Annotation,
    selected: bool,
    hovered: bool,
    vp: Viewport,
    text_scale: f32,
) {
    let base_col = hex_to_color(&an.color);
    let sw = an.stroke_width as f32;

    if (selected || hovered) && !matches!(an.kind, AnnotationKind::Media { .. }) {
        let bb = match &an.kind {
            AnnotationKind::Text {
                pos,
                content,
                font_size,
                bold,
                leader_text_attach,
                ..
            } => {
                let eff_fs = (*font_size as f32 * text_scale).clamp(5.0, 144.0);
                let m = multiline_text_metrics(
                    content,
                    f64::from(eff_fs),
                    *bold,
                    *leader_text_attach,
                );
                let hw = (m.block_half_w / vp.zoom.max(1e-3)).max(0.25);
                let hh = (m.half_h / vp.zoom.max(1e-3)).max(0.18);
                BBox {
                    x: pos.x - hw,
                    y: pos.y - hh,
                    w: hw * 2.0,
                    h: hh * 2.0,
                }
            }
            _ => an.bbox_in_project(&editor.project, &editor.active_floor_id),
        };
        let (x0, y0) = vp.w2s(Vec2::new(bb.x, bb.y));
        let (x1, y1) = vp.w2s(Vec2::new(bb.max_x(), bb.max_y()));
        let pad = 6.0;
        let box_path = Path::rectangle(
            Point::new(x0 - pad, y0 - pad),
            Size::new((x1 - x0).max(16.0) + pad * 2.0, (y1 - y0).max(16.0) + pad * 2.0),
        );
        let dash = [4.0_f32, 3.0_f32];
        frame.stroke(
            &box_path,
            Stroke {
                width: if selected { 1.3 } else { 1.0 },
                style: canvas::Style::Solid(if selected {
                    theme::ACCENT
                } else {
                    Color::from_rgba(0.243, 0.435, 0.659, 0.55)
                }),
                line_dash: LineDash {
                    segments: &dash,
                    offset: 0,
                },
                ..Stroke::default()
            },
        );
    }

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
            let screen_pts: Vec<Point> = pts
                .iter()
                .map(|p| {
                    let (sx, sy) = vp.w2s(*p);
                    Point::new(sx, sy)
                })
                .collect();
            let dash = [7.0_f32, 4.5_f32];
            let stroke = Stroke {
                width: sw,
                style: canvas::Style::Solid(base_col),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                line_dash: if *dashed {
                    LineDash {
                        segments: &dash,
                        offset: 0,
                    }
                } else {
                    LineDash::default()
                },
            };
            let path = Path::new(|b| {
                b.move_to(screen_pts[0]);
                for &pt in &screen_pts[1..] {
                    b.line_to(pt);
                }
            });
            frame.stroke(&path, stroke);
            let n = screen_pts.len();
            draw_arrow_end_canvas(
                frame,
                screen_pts[0],
                screen_pts[1],
                *start_arrow,
                base_col,
                sw,
            );
            draw_arrow_end_canvas(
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
            let (sx, sy) = vp.w2s(*pos);
            let eff_fs = (*font_size as f32 * text_scale).clamp(5.0, 144.0);
            let m = multiline_text_metrics(content, f64::from(eff_fs), *bold, *leader_text_attach);
            if *has_leader
                && let Some(tip_w) = an.resolved_leader_tip(&editor.project, &editor.active_floor_id)
            {
                let (tx, ty) = vp.w2s(tip_w);
                let (p0, elbow, p_tip) = compute_leader_elbow_box(
                    (f64::from(sx), f64::from(sy)),
                    m.attach_half_w,
                    m.half_h,
                    m.attach_dy,
                    (f64::from(tx), f64::from(ty)),
                    14.0,
                    leader_gap.clamp(0.0, 200.0),
                );
                let leader_sw = (sw * 0.85).clamp(1.2, 4.0);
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
                    draw_arrow_end_canvas(frame, pt_tip, pt_el, *leader_arrow, base_col, leader_sw);
                } else {
                    frame.stroke(&Path::line(pt0, pt_tip), stroke);
                    draw_arrow_end_canvas(frame, pt_tip, pt0, *leader_arrow, base_col, leader_sw);
                }
            }
            let font = if *bold {
                Font {
                    weight: font::Weight::Bold,
                    ..Font::DEFAULT
                }
            } else {
                Font::DEFAULT
            };
            let lines = text_lines(content);
            let start_y = sy + m.first_line_dy as f32;
            for (idx, line) in lines.into_iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                frame.fill_text(Text {
                    content: line.to_string(),
                    position: Point::new(sx, start_y + idx as f32 * m.line_h as f32),
                    color: base_col,
                    size: iced::Pixels(eff_fs),
                    font,
                    align_x: text::Alignment::Center,
                    align_y: alignment::Vertical::Center,
                    ..Text::default()
                });
            }
        }
        AnnotationKind::Scribble { pts, highlighter } => {
            if pts.len() < 2 {
                return;
            }
            let draw_col = if *highlighter {
                Color::from_rgba(base_col.r, base_col.g, base_col.b, 0.36)
            } else {
                base_col
            };
            let path = Path::new(|b| {
                let (fx, fy) = vp.w2s(pts[0]);
                b.move_to(Point::new(fx, fy));
                for p in &pts[1..] {
                    let (px, py) = vp.w2s(*p);
                    b.line_to(Point::new(px, py));
                }
            });
            frame.stroke(
                &path,
                Stroke {
                    width: sw,
                    style: canvas::Style::Solid(draw_col),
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
                        let path = Path::new(|b| {
                            if let Some(&first) = pts.first() {
                                let (fx, fy) = vp.w2s(first);
                                b.move_to(Point::new(fx, fy));
                                for p in &pts[1..] {
                                    let (px, py) = vp.w2s(*p);
                                    b.line_to(Point::new(px, py));
                                }
                                b.close();
                            }
                        });
                        if always_filled || *filled {
                            frame.fill(&path, base_col);
                        }
                        frame.stroke(&path, stroke);
                    }
                    SymbolPrimitive::Polyline { pts } => {
                        let path = Path::new(|b| {
                            if let Some(&first) = pts.first() {
                                let (fx, fy) = vp.w2s(first);
                                b.move_to(Point::new(fx, fy));
                                for p in &pts[1..] {
                                    let (px, py) = vp.w2s(*p);
                                    b.line_to(Point::new(px, py));
                                }
                            }
                        });
                        frame.stroke(&path, stroke);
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
            let (sx0, sy0) = vp.w2s(Vec2::new(*x, *y));
            let (sx1, sy1) = vp.w2s(Vec2::new(*x + *w, *y + *h));
            let rw = (sx1 - sx0).max(1.0);
            let rh = (sy1 - sy0).max(1.0);
            let rect = Rectangle::new(Point::new(sx0, sy0), Size::new(rw, rh));

            if let Some(handle) = media_handles.get(&an.id) {
                frame.draw_image(
                    rect,
                    canvas::Image::new(handle.clone()).opacity(opacity.clamp(0.05, 1.0) as f32),
                );
            } else {
                let frame_path = Path::rectangle(Point::new(sx0, sy0), Size::new(rw, rh));
                frame.fill(&frame_path, Color::from_rgba(0.243, 0.435, 0.659, 0.08));
                let dash = [5.0_f32, 4.0_f32];
                let d_stroke = Stroke {
                    width: 1.1,
                    style: canvas::Style::Solid(theme::ACCENT),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                };
                frame.stroke(&Path::line(Point::new(sx0, sy0), Point::new(sx1, sy1)), d_stroke);
                frame.stroke(&Path::line(Point::new(sx1, sy0), Point::new(sx0, sy1)), d_stroke);
            }

            // Edge-only selection/hover framing (plus a faint hairline when idle so white PDFs are visible).
            let border_path = Path::rectangle(Point::new(sx0, sy0), Size::new(rw, rh));
            if selected {
                frame.stroke(
                    &border_path,
                    Stroke::default().with_color(theme::ACCENT).with_width(2.0),
                );
            } else if hovered {
                frame.stroke(
                    &border_path,
                    Stroke::default().with_color(theme::ACCENT_HOVER).with_width(1.6),
                );
            } else {
                frame.stroke(
                    &border_path,
                    Stroke::default()
                        .with_color(Color::from_rgba(0.106, 0.145, 0.188, 0.18))
                        .with_width(0.8),
                );
            }
        }
    }
}

fn draw_media_image_only(
    frame: &mut Frame,
    media_handles: &HashMap<String, image::Handle>,
    an: &Annotation,
    vp: Viewport,
) {
    let AnnotationKind::Media {
        x,
        y,
        w,
        h,
        opacity,
        ..
    } = an.kind
    else {
        return;
    };
    let (sx0, sy0) = vp.w2s(Vec2::new(x, y));
    let (sx1, sy1) = vp.w2s(Vec2::new(x + w, y + h));
    let rw = (sx1 - sx0).max(1.0);
    let rh = (sy1 - sy0).max(1.0);
    let rect = Rectangle::new(Point::new(sx0, sy0), Size::new(rw, rh));

    if let Some(handle) = media_handles.get(&an.id) {
        frame.draw_image(
            rect,
            canvas::Image::new(handle.clone()).opacity(opacity.clamp(0.05, 1.0) as f32),
        );
    } else {
        let frame_path = Path::rectangle(Point::new(sx0, sy0), Size::new(rw, rh));
        frame.fill(&frame_path, Color::from_rgba(0.243, 0.435, 0.659, 0.08));
        let dash = [5.0_f32, 4.0_f32];
        let d_stroke = Stroke {
            width: 1.1,
            style: canvas::Style::Solid(theme::ACCENT),
            line_dash: LineDash {
                segments: &dash,
                offset: 0,
            },
            ..Stroke::default()
        };
        frame.stroke(&Path::line(Point::new(sx0, sy0), Point::new(sx1, sy1)), d_stroke);
        frame.stroke(&Path::line(Point::new(sx1, sy0), Point::new(sx0, sy1)), d_stroke);
    }
}

fn draw_media_border_only(
    frame: &mut Frame,
    an: &Annotation,
    selected: bool,
    hovered: bool,
    vp: Viewport,
) {
    let AnnotationKind::Media { x, y, w, h, .. } = an.kind else {
        return;
    };
    let (sx0, sy0) = vp.w2s(Vec2::new(x, y));
    let (sx1, sy1) = vp.w2s(Vec2::new(x + w, y + h));
    let rw = (sx1 - sx0).max(1.0);
    let rh = (sy1 - sy0).max(1.0);
    let border_path = Path::rectangle(Point::new(sx0, sy0), Size::new(rw, rh));
    if selected {
        frame.stroke(
            &border_path,
            Stroke::default().with_color(theme::ACCENT).with_width(2.0),
        );
    } else if hovered {
        frame.stroke(
            &border_path,
            Stroke::default()
                .with_color(theme::ACCENT_HOVER)
                .with_width(1.6),
        );
    } else {
        frame.stroke(
            &border_path,
            Stroke::default()
                .with_color(Color::from_rgba(0.106, 0.145, 0.188, 0.18))
                .with_width(0.8),
        );
    }
}

fn draw_grid(frame: &mut Frame, size: Size, vp: Viewport, base_step_m: f64, cp: CanvasPalette) {
    let Some(step) = effective_grid_step(base_step_m, vp.zoom) else {
        return;
    };
    let top_left = vp.s2w(0.0, 0.0);
    let bottom_right = vp.s2w(f64::from(size.width), f64::from(size.height));

    let ix0 = (top_left.x / step).floor() as i64 - 1;
    let ix1 = (bottom_right.x / step).ceil() as i64 + 1;
    let iy0 = (top_left.y / step).floor() as i64 - 1;
    let iy1 = (bottom_right.y / step).ceil() as i64 + 1;

    if (ix1 - ix0) > 600 || (iy1 - iy0) > 600 {
        return;
    }

    let minor_stroke = Stroke::default().with_color(cp.grid_minor).with_width(1.0);
    let major_stroke = Stroke::default().with_color(cp.grid_major).with_width(1.1);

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

fn draw_origin_crosshair(frame: &mut Frame, size: Size, vp: Viewport, cp: CanvasPalette) {
    let (ox, oy) = vp.w2s(Vec2::ZERO);
    if ox >= -20.0 && ox <= size.width + 20.0 && oy >= -20.0 && oy <= size.height + 20.0 {
        let s = Stroke::default().with_color(cp.origin_cross).with_width(1.2);
        frame.stroke(&Path::line(Point::new(ox - 9.0, oy), Point::new(ox + 9.0, oy)), s);
        frame.stroke(&Path::line(Point::new(ox, oy - 9.0), Point::new(ox, oy + 9.0)), s);
    }
}

fn draw_trace_room(
    frame: &mut Frame,
    fp: &Footprint,
    vp: Viewport,
    text_scale: f32,
    cp: CanvasPalette,
) {
    let path = shape_to_path(&fp.geometry, vp);
    let trace_color = cp.trace_stroke;
    let dash = [4.0_f32, 4.0_f32];
    frame.stroke(
        &path,
        Stroke {
            width: 1.1,
            style: canvas::Style::Solid(trace_color),
            line_dash: LineDash {
                segments: &dash,
                offset: 0,
            },
            ..Stroke::default()
        },
    );
    let (cx, cy) = vp.w2s(fp.geometry.center());
    frame.fill_text(Text {
        content: fp.label.clone(),
        position: Point::new(cx, cy),
        color: cp.trace_text,
        size: iced::Pixels((11.0 * text_scale).clamp(5.0, 48.0)),
        align_x: text::Alignment::Center,
        align_y: alignment::Vertical::Center,
        ..Text::default()
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_room(
    frame: &mut Frame,
    editor: &EditorState,
    fp: &Footprint,
    role: PresenceRole,
    selected: bool,
    hovered: bool,
    vp: Viewport,
    cp: CanvasPalette,
) {
    let path = shape_to_path(&fp.geometry, vp);
    let editing_this = editor.is_editing_poly(&fp.id);

    match role {
        PresenceRole::Occupied => {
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

            let stroke_col = if editing_this || selected {
                theme::ACCENT
            } else {
                cp.ink
            };
            let stroke_w = if editing_this {
                2.3
            } else if selected {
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
            if selected {
                frame.fill(&path, Color::from_rgba(0.243, 0.435, 0.659, 0.08));
            }
            let dash = [6.5_f32, 4.5_f32];
            let stroke_col = if selected { theme::ACCENT } else { cp.ink };
            frame.stroke(
                &path,
                Stroke {
                    width: if selected || hovered { 2.0 } else { 1.4 },
                    style: canvas::Style::Solid(stroke_col),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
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
    my_idx: usize,
    role: PresenceRole,
    other_geoms: &[(String, PresenceRole, &ShapeGeometry)],
    vp: Viewport,
    cp: CanvasPalette,
) {
    let ts = settings.text_size_scale() as f32;
    let show_label = settings.show_labels && fp.show_label;
    let show_dims = settings.show_dims && fp.show_dims && role == PresenceRole::Occupied;
    let show_area = settings.show_area && fp.show_area && role == PresenceRole::Occupied;

    let my_center = fp.label_anchor();
    let has_manual_offset = fp.label_offset.is_some();
    let (cx, cy) = vp.w2s(my_center);
    let bb = fp.geometry.bbox();
    let (_, top_y) = vp.w2s(Vec2::new(bb.x, bb.y));
    let (_, bot_y) = vp.w2s(Vec2::new(bb.x, bb.max_y()));

    // Openings show name label only (no dims/area).
    if role == PresenceRole::OpenToBelow {
        if show_label {
            frame.fill_text(Text {
                content: format!("{} (opening)", fp.label),
                position: Point::new(cx, cy),
                color: cp.ink_muted,
                size: iced::Pixels((11.5 * ts).clamp(5.0, 56.0)),
                align_x: text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
        return;
    }

    // Build stacked block: Room Name / Dims / Area (each independently toggleable, annotative text size).
    // When area is locked, bold the area number in green (or amber if drifted) — NO green box above!
    let eff = editor.project.effective_fill(fp);
    let (room_ink, room_ink_muted) = theme::room_text_colors(eff.hex());
    let dims_str = fp.geometry.dims_readout_compact(settings.unit);
    let has_dims = show_dims && !dims_str.is_empty();
    let area_str = if fp.area_lock && editor.is_footprint_drifted(fp) {
        format!("{} !", format_area_compact(fp.geometry.area(), settings.unit))
    } else {
        format_area_compact(fp.geometry.area(), settings.unit)
    };

    if show_label || has_dims || show_area {
        let mut lines: Vec<(String, f32, Font, Color)> = Vec::new();
        if show_label {
            lines.push((
                fp.label.clone(),
                (12.5 * ts).clamp(5.0, 64.0),
                Font::DEFAULT,
                room_ink,
            ));
        }
        if has_dims {
            lines.push((
                dims_str,
                (10.5 * ts).clamp(4.5, 56.0),
                Font::MONOSPACE,
                room_ink_muted,
            ));
        }
        if show_area {
            let (area_font, area_color) = if fp.area_lock {
                let bold_mono = Font {
                    weight: font::Weight::Bold,
                    ..Font::MONOSPACE
                };
                if editor.is_footprint_drifted(fp) {
                    (bold_mono, theme::DRIFT_AMBER)
                } else {
                    (bold_mono, theme::LOCK_GREEN)
                }
            } else {
                (Font::MONOSPACE, room_ink_muted)
            };
            lines.push((
                area_str,
                (10.8 * ts).clamp(4.5, 56.0),
                area_font,
                area_color,
            ));
        }

        let line_h = 14.5_f32 * ts;
        let block_h = lines.len() as f32 * line_h;

        // Only displace a room's inner text if a higher-z-order OCCUPIED room literally covers
        // this room's center point strictly inside its filled interior — NEVER when rooms are
        // merely snapped wall-to-wall against an L-shape, Free-Draw polygon, or any neighbor!
        let center_occluded = |world_pt: Vec2| {
            other_geoms
                .iter()
                .enumerate()
                .any(|(other_idx, (_id, other_role, geom))| {
                    other_idx > my_idx
                        && *other_role == PresenceRole::Occupied
                        && geom.contains_point_strict(world_pt, 0.02)
                })
        };

        let (anchor_x, anchor_y, needs_leader) = if has_manual_offset || !center_occluded(my_center) {
            (cx, cy, false)
        } else {
            let fallback_candidates = [
                (cx, top_y - block_h * 0.5 - 10.0),
                (cx, bot_y + block_h * 0.5 + 10.0),
            ];
            if let Some(&(ax, ay)) = fallback_candidates
                .iter()
                .find(|&&(ax, ay)| !center_occluded(vp.s2w(f64::from(ax), f64::from(ay))))
            {
                (ax, ay, false)
            } else {
                (cx, top_y - block_h * 0.5 - 12.0, true)
            }
        };

        if needs_leader {
            frame.stroke(
                &Path::line(
                    Point::new(cx, cy),
                    Point::new(anchor_x, anchor_y + block_h * 0.5),
                ),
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
}

fn draw_glue_overlays(frame: &mut Frame, editor: &EditorState, vp: Viewport) {
    let glue_col = Color::from_rgb8(0x7C, 0x3A, 0xED); // Crisp violet-indigo for locked glued walls
    let glue_soft = Color::from_rgba(0.486, 0.227, 0.929, 0.65);
    let selected_fps = editor.selected_footprint_ids();

    // 1. Render every active glued seam on the current floor + compact padlock badge at midpoint.
    //    Touching glues draw a solid purple seam; separated glues draw a dashed purple connector
    //    from room A's closest vertex to room B's closest vertex with the glue lock icon!
    for seam in editor.active_floor_glue_seams() {
        let is_hovered = editor
            .hovered_glue_seam
            .as_ref()
            .and_then(|h| h.glue_id.as_deref())
            == Some(seam.glue_id.as_str());
        let is_related = editor.tool == Tool::Glue
            || is_hovered
            || selected_fps
                .iter()
                .any(|id| id == &seam.wall_a.fp_id || id == &seam.wall_b.fp_id);

        let (x0, y0) = vp.w2s(seam.seg_a);
        let (x1, y1) = vp.w2s(seam.seg_b);

        let seam_col = if is_hovered && editor.tool == Tool::Glue {
            theme::DANGER_RED // Hovering glued seam with Glue tool = click to unglue
        } else if is_related {
            glue_col
        } else {
            glue_soft
        };
        let sw = if is_hovered {
            if seam.separated { 3.0 } else { 4.0 }
        } else if is_related {
            if seam.separated { 2.3 } else { 3.0 }
        } else if seam.separated {
            1.8
        } else {
            2.2
        };

        if seam.separated {
            let dash = [6.5_f32, 4.5_f32];
            frame.stroke(
                &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
                Stroke {
                    width: sw,
                    style: canvas::Style::Solid(seam_col),
                    line_cap: LineCap::Round,
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                },
            );
            // Crisp vertex anchor dots tying the dashed glue connector to each room's vertex
            for (vx, vy) in [(x0, y0), (x1, y1)] {
                let dot = Path::circle(Point::new(vx, vy), if is_hovered { 3.8 } else { 3.0 });
                frame.fill(&dot, Color::WHITE);
                frame.stroke(
                    &dot,
                    Stroke::default().with_color(seam_col).with_width(1.6),
                );
            }
        } else {
            frame.stroke(
                &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
                Stroke {
                    width: sw,
                    style: canvas::Style::Solid(seam_col),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                },
            );
        }

        // Compact lock badge at seam midpoint (always subtle, larger & vivid on hover/select/Glue tool).
        let mx = (x0 + x1) * 0.5;
        let my = (y0 + y1) * 0.5;
        let r = if is_hovered {
            8.0
        } else if is_related {
            7.0
        } else {
            5.5
        };
        let badge = Path::circle(Point::new(mx, my), r);
        frame.fill(&badge, Color::WHITE);
        frame.stroke(
            &badge,
            Stroke::default().with_color(seam_col).with_width(1.6),
        );
        // Mini padlock glyph inside badge
        let bw = r * 0.85;
        let bh = r * 0.62;
        let body = Path::rectangle(
            Point::new(mx - bw * 0.5, my - bh * 0.15),
            Size::new(bw, bh),
        );
        frame.fill(&body, seam_col);
        let shackle = Path::new(|b| {
            let sr = bw * 0.30;
            b.move_to(Point::new(mx - sr, my - bh * 0.15));
            b.line_to(Point::new(mx - sr, my - bh * 0.55));
            b.line_to(Point::new(mx + sr, my - bh * 0.55));
            b.line_to(Point::new(mx + sr, my - bh * 0.15));
        });
        frame.stroke(
            &shackle,
            Stroke::default().with_color(seam_col).with_width(1.3),
        );
    }

    // 2. Highlight pending first wall during two-click Glue tool interaction.
    if let Some(pending) = &editor.pending_glue_wall
        && let Some(fp) = editor.project.footprint(&pending.fp_id)
        && let Some((a, b)) = fp.geometry.wall_edge(pending.edge_index)
    {
        let (x0, y0) = vp.w2s(a);
        let (x1, y1) = vp.w2s(b);
        frame.stroke(
            &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
            Stroke {
                width: 4.0,
                style: canvas::Style::Solid(theme::ACCENT),
                line_cap: LineCap::Round,
                ..Stroke::default()
            },
        );
    }

    // 3. Highlight hovered glueable seam or wall in Glue tool (when not already an existing glue).
    if editor.tool == Tool::Glue
        && let Some(hov) = &editor.hovered_glue_seam
        && hov.glue_id.is_none()
    {
        let (x0, y0) = vp.w2s(hov.seg_a);
        let (x1, y1) = vp.w2s(hov.seg_b);
        let col = if hov.wall_b.is_some() || editor.pending_glue_wall.is_some() {
            theme::LOCK_GREEN
        } else {
            theme::ACCENT
        };
        let dash = [6.0_f32, 3.0_f32];
        frame.stroke(
            &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
            Stroke {
                width: 3.8,
                style: canvas::Style::Solid(col),
                line_dash: LineDash {
                    segments: &dash,
                    offset: 0,
                },
                line_cap: LineCap::Round,
                ..Stroke::default()
            },
        );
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
            line_dash: LineDash {
                segments: &dash,
                offset: 0,
            },
            ..Stroke::default()
        },
    );
}

fn draw_paste_preview(
    frame: &mut Frame,
    editor: &EditorState,
    media_handles: &HashMap<String, image::Handle>,
    anchor: Vec2,
    vp: Viewport,
    text_scale: f32,
) {
    let Some(clip) = &editor.clipboard else {
        return;
    };
    let bb = clip.bbox();
    let dx = anchor.x - bb.x;
    let dy = anchor.y - bb.max_y();

    let dash = [6.0_f32, 4.0_f32];
    let outline_stroke = Stroke {
        width: 1.8,
        style: canvas::Style::Solid(theme::ACCENT),
        line_dash: LineDash {
            segments: &dash,
            offset: 0,
        },
        ..Stroke::default()
    };

    match clip {
        ClipboardContent::Rooms { items, .. } => {
            for (fp, _) in items {
                let shifted = fp.geometry.translate(dx, dy);
                let path = shape_to_path(&shifted, vp);
                frame.fill(&path, Color::from_rgba(0.243, 0.435, 0.659, 0.12));
                frame.stroke(&path, outline_stroke);
            }
        }
        ClipboardContent::Annotations { items, .. } => {
            for orig in items {
                let mut shifted = orig.clone();
                shifted.translate(dx, dy);
                draw_annotation(
                    frame,
                    editor,
                    media_handles,
                    &shifted,
                    false,
                    false,
                    vp,
                    text_scale,
                );
            }
        }
        ClipboardContent::Mixed {
            rooms, annotations, ..
        } => {
            for (fp, _) in rooms {
                let shifted = fp.geometry.translate(dx, dy);
                let path = shape_to_path(&shifted, vp);
                frame.fill(&path, Color::from_rgba(0.243, 0.435, 0.659, 0.12));
                frame.stroke(&path, outline_stroke);
            }
            for orig in annotations {
                let mut shifted = orig.clone();
                shifted.translate(dx, dy);
                draw_annotation(
                    frame,
                    editor,
                    media_handles,
                    &shifted,
                    false,
                    false,
                    vp,
                    text_scale,
                );
            }
        }
    }

    // Subtle dashed bounding box + bottom-left anchor marker directly at cursor
    let (bx0, by0) = vp.w2s(Vec2::new(bb.x + dx, bb.y + dy));
    let (bx1, by1) = vp.w2s(Vec2::new(bb.max_x() + dx, bb.max_y() + dy));
    let box_dash = [4.0_f32, 4.0_f32];
    frame.stroke(
        &Path::rectangle(
            Point::new(bx0, by0),
            Size::new((bx1 - bx0).max(2.0), (by1 - by0).max(2.0)),
        ),
        Stroke {
            width: 1.1,
            style: canvas::Style::Solid(Color::from_rgba(0.243, 0.435, 0.659, 0.55)),
            line_dash: LineDash {
                segments: &box_dash,
                offset: 0,
            },
            ..Stroke::default()
        },
    );
    let (ax, ay) = vp.w2s(anchor);
    let dot = Path::circle(Point::new(ax, ay), 4.0);
    frame.fill(&dot, theme::ACCENT);
    frame.stroke(&dot, Stroke::default().with_color(Color::WHITE).with_width(1.4));
}

fn draw_media_place_preview(
    frame: &mut Frame,
    preview: &MediaPlacePreview,
    vp: Viewport,
    settings: &AppSettings,
) {
    let x0 = preview.center_world.x - preview.w_m * 0.5;
    let y0 = preview.center_world.y - preview.h_m * 0.5;
    let (sx0, sy0) = vp.w2s(Vec2::new(x0, y0));
    let (sx1, sy1) = vp.w2s(Vec2::new(x0 + preview.w_m, y0 + preview.h_m));
    let rw = (sx1 - sx0).max(4.0);
    let rh = (sy1 - sy0).max(4.0);

    let box_path = Path::rectangle(Point::new(sx0, sy0), Size::new(rw, rh));
    frame.fill(&box_path, Color::from_rgba(0.243, 0.435, 0.659, 0.06));

    let border_dash = [7.0_f32, 4.5_f32];
    frame.stroke(
        &box_path,
        Stroke {
            width: 1.8,
            style: canvas::Style::Solid(theme::ACCENT),
            line_dash: LineDash {
                segments: &border_dash,
                offset: 0,
            },
            ..Stroke::default()
        },
    );

    // Dashed corner-to-corner X diagonals across the placement outline.
    let diag_dash = [6.0_f32, 4.5_f32];
    let diag_stroke = Stroke {
        width: 1.35,
        style: canvas::Style::Solid(Color::from_rgba(0.243, 0.435, 0.659, 0.78)),
        line_dash: LineDash {
            segments: &diag_dash,
            offset: 0,
        },
        ..Stroke::default()
    };
    frame.stroke(&Path::line(Point::new(sx0, sy0), Point::new(sx1, sy1)), diag_stroke);
    frame.stroke(&Path::line(Point::new(sx1, sy0), Point::new(sx0, sy1)), diag_stroke);

    // Crisp centered label pill showing filename and initial dimensions.
    let cx = (sx0 + sx1) * 0.5;
    let cy = (sy0 + sy1) * 0.5;
    let dim_txt = format!(
        "{} · {} × {}",
        preview.name,
        format_length_compact(preview.w_m, settings.unit),
        format_length_compact(preview.h_m, settings.unit),
    );
    let pill_w = (dim_txt.chars().count() as f32 * 6.5 + 16.0).clamp(110.0, rw.max(140.0));
    let pill = Path::rectangle(
        Point::new(cx - pill_w * 0.5, cy - 11.0),
        Size::new(pill_w, 22.0),
    );
    frame.fill(&pill, Color::from_rgba(0.11, 0.13, 0.16, 0.88));
    frame.stroke(&pill, Stroke::default().with_color(theme::ACCENT).with_width(1.1));
    frame.fill_text(Text {
        content: dim_txt,
        position: Point::new(cx, cy),
        color: Color::WHITE,
        size: iced::Pixels(10.5),
        font: Font::MONOSPACE,
        align_x: text::Alignment::Center,
        align_y: alignment::Vertical::Center,
        ..Text::default()
    });
}

fn draw_media_scale_overlay(
    frame: &mut Frame,
    draft: &MediaScaleDraft,
    vp: Viewport,
    settings: &AppSettings,
) {
    let draw_pin = |frame: &mut Frame, pt: Vec2, col: Color| {
        let (x, y) = vp.w2s(pt);
        let c = Path::circle(Point::new(x, y), 5.0);
        frame.fill(&c, Color::WHITE);
        frame.stroke(&c, Stroke::default().with_color(col).with_width(2.0));
        let s = Stroke::default().with_color(col).with_width(1.3);
        frame.stroke(&Path::line(Point::new(x - 10.0, y), Point::new(x + 10.0, y)), s);
        frame.stroke(&Path::line(Point::new(x, y - 10.0), Point::new(x, y + 10.0)), s);
    };

    if let Some(p1) = draft.p1 {
        let p2 = draft.p2.unwrap_or(draft.preview_pt);
        let (x0, y0) = vp.w2s(p1);
        let (x1, y1) = vp.w2s(p2);
        let col = if draft.p2.is_some() {
            theme::LOCK_GREEN
        } else {
            theme::SNAP_TEAL
        };
        let dash = [6.0_f32, 4.0_f32];
        frame.stroke(
            &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
            Stroke {
                width: 2.2,
                style: canvas::Style::Solid(col),
                line_dash: if draft.p2.is_some() {
                    LineDash::default()
                } else {
                    LineDash {
                        segments: &dash,
                        offset: 0,
                    }
                },
                ..Stroke::default()
            },
        );
        draw_pin(frame, p1, col);
        draw_pin(frame, p2, col);

        let dist = p1.dist(p2);
        if dist > 1e-4 {
            let mx = (x0 + x1) * 0.5;
            let my = (y0 + y1) * 0.5 - 16.0;
            let lbl = format_length_compact(dist, settings.unit);
            let pw = (lbl.len() as f32 * 6.8 + 14.0).max(46.0);
            let pill = Path::rectangle(
                Point::new(mx - pw * 0.5, my - 9.5),
                Size::new(pw, 19.0),
            );
            frame.fill(&pill, col);
            frame.fill_text(Text {
                content: lbl,
                position: Point::new(mx, my),
                color: Color::WHITE,
                size: iced::Pixels(10.5),
                font: Font::MONOSPACE,
                align_x: text::Alignment::Center,
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }
    } else {
        draw_pin(frame, draft.preview_pt, theme::SNAP_TEAL);
    }
}

fn draw_m2p_preview(
    frame: &mut Frame,
    editor: &EditorState,
    p1: Vec2,
    p2: Vec2,
    vp: Viewport,
) {
    let mid = Vec2::new((p1.x + p2.x) * 0.5, (p1.y + p2.y) * 0.5);
    let (x1, y1) = vp.w2s(p1);
    let (x2, y2) = vp.w2s(p2);
    let (mx, my) = vp.w2s(mid);

    let dash = [5.5_f32, 3.5_f32];
    frame.stroke(
        &Path::line(Point::new(x1, y1), Point::new(x2, y2)),
        Stroke {
            width: 1.7,
            style: canvas::Style::Solid(theme::SNAP_TEAL),
            line_dash: LineDash {
                segments: &dash,
                offset: 0,
            },
            ..Stroke::default()
        },
    );

    // Show faint preview of the wall segment from the current sketch vertex to the live midpoint!
    if let Some(draft) = &editor.free_draw_draft
        && let Some(&last) = draft.pts.last()
    {
        let (lx, ly) = vp.w2s(last);
        frame.stroke(
            &Path::line(Point::new(lx, ly), Point::new(mx, my)),
            Stroke {
                width: 1.8,
                style: canvas::Style::Solid(theme::ACCENT),
                line_dash: LineDash {
                    segments: &dash,
                    offset: 0,
                },
                ..Stroke::default()
            },
        );
    }

    for (x, y) in [(x1, y1), (x2, y2)] {
        let dot = Path::circle(Point::new(x, y), 4.0);
        frame.fill(&dot, Color::WHITE);
        frame.stroke(&dot, Stroke::default().with_color(theme::SNAP_TEAL).with_width(1.8));
    }

    // Midpoint triangle marker at exact (P1 + P2) / 2
    let tri = Path::new(|b| {
        b.move_to(Point::new(mx, my - 6.0));
        b.line_to(Point::new(mx + 6.0, my + 4.8));
        b.line_to(Point::new(mx - 6.0, my + 4.8));
        b.close();
    });
    frame.fill(&tri, theme::SNAP_TEAL);
    frame.stroke(&tri, Stroke::default().with_color(Color::WHITE).with_width(1.5));
}

fn draw_active_vertex_constraint_guide(
    frame: &mut Frame,
    bounds_size: Size,
    editor: &EditorState,
    vp: Viewport,
) {
    let Some(DragGesture::Resize {
        fp_id,
        handle,
        g0,
        moved,
        click_move,
        ..
    }) = &editor.gesture
    else {
        return;
    };
    if !(*moved || *click_move) {
        return;
    }
    if !matches!(g0, ShapeGeometry::Tri { .. } | ShapeGeometry::Poly { .. }) {
        return;
    }
    let Some(fp) = editor.project.footprint(fp_id) else {
        return;
    };
    let Some(orig_pts) = g0.outline_polygon() else {
        return;
    };
    let n = orig_pts.len();
    if n < 3 {
        return;
    }
    let span = bounds_size.width.hypot(bounds_size.height).max(800.0);

    // Midpoint drag Shift guide: show both endpoints' active lock rails (or pinned rings for Fixed).
    if let HandleId::PolyMid(ei) = *handle {
        if ei >= n || !editor.shift_held {
            return;
        }
        let ej = (ei + 1) % n;
        let a0 = orig_pts[ei];
        let b0 = orig_pts[ej];
        let l0 = a0.dist(b0);
        if l0 <= 1e-6 {
            return;
        }
        let n_hat = Vec2::new(-(b0.y - a0.y) / l0, (b0.x - a0.x) / l0);
        let prev = orig_pts[(ei + n - 1) % n];
        let next = orig_pts[(ej + 1) % n];
        let draw_endpoint_rail = |frame: &mut Frame, v_idx: usize, v0: Vec2, adj: Vec2| {
            let (ox, oy) = vp.w2s(v0);
            let lk = fp.vertex_lock(v_idx);
            if lk == VertexLock::Fixed {
                let ring = Path::circle(Point::new(ox, oy), 7.5);
                frame.stroke(
                    &ring,
                    Stroke::default().with_color(theme::ACCENT).with_width(2.0),
                );
                return;
            }
            let dir = lk.axis_unit().unwrap_or_else(|| {
                let d = v0.dist(adj);
                if d > 1e-6 {
                    let au = Vec2::new((v0.x - adj.x) / d, (v0.y - adj.y) / d);
                    if (au.x * n_hat.x + au.y * n_hat.y).abs() > 0.08 {
                        return au;
                    }
                }
                n_hat
            });
            let ux = dir.x as f32;
            let uy = dir.y as f32;
            let dash = [7.0_f32, 4.0_f32];
            frame.stroke(
                &Path::line(
                    Point::new(ox - ux * span, oy - uy * span),
                    Point::new(ox + ux * span, oy + uy * span),
                ),
                Stroke {
                    width: 1.6,
                    style: canvas::Style::Solid(theme::SNAP_TEAL),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                },
            );
            let anchor = Path::circle(Point::new(ox, oy), 4.0);
            frame.fill(&anchor, Color::WHITE);
            frame.stroke(
                &anchor,
                Stroke::default().with_color(theme::SNAP_TEAL).with_width(1.7),
            );
        };
        draw_endpoint_rail(frame, ei, a0, prev);
        draw_endpoint_rail(frame, ej, b0, next);
        return;
    }

    let HandleId::Vertex(vi) = handle else {
        return;
    };
    if *vi >= n {
        return;
    }
    let orig_pt = orig_pts[*vi];
    let (ox, oy) = vp.w2s(orig_pt);

    // 1. Subtle green dashed iso-area rail when area is locked and all OTHER vertices are Fixed.
    let all_others_fixed = (0..n)
        .filter(|&j| j != *vi)
        .all(|j| fp.vertex_lock(j) == VertexLock::Fixed);
    if fp.area_lock && all_others_fixed {
        let prev = orig_pts[(*vi + n - 1) % n];
        let next = orig_pts[(*vi + 1) % n];
        let ex = next.x - prev.x;
        let ey = next.y - prev.y;
        let elen = ex.hypot(ey);
        if elen > 1e-6 {
            let ux = (ex / elen) as f32;
            let uy = (ey / elen) as f32;
            let dash = [6.0_f32, 4.0_f32];
            frame.stroke(
                &Path::line(
                    Point::new(ox - ux * span, oy - uy * span),
                    Point::new(ox + ux * span, oy + uy * span),
                ),
                Stroke {
                    width: 1.35,
                    style: canvas::Style::Solid(Color::from_rgba(0.184, 0.420, 0.310, 0.55)),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                },
            );
        }
    }

    // 2. Active Shift constraint bind guide through `orig_pt`!
    if editor.shift_held {
        let my_lock = fp.vertex_lock(*vi);
        if let Some(u) = my_lock.axis_unit() {
            let ux = u.x as f32;
            let uy = u.y as f32;
            let dash = [7.0_f32, 4.0_f32];
            frame.stroke(
                &Path::line(
                    Point::new(ox - ux * span, oy - uy * span),
                    Point::new(ox + ux * span, oy + uy * span),
                ),
                Stroke {
                    width: 1.8,
                    style: canvas::Style::Solid(theme::SNAP_TEAL),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                },
            );
            let anchor = Path::circle(Point::new(ox, oy), 4.2);
            frame.fill(&anchor, Color::WHITE);
            frame.stroke(
                &anchor,
                Stroke::default().with_color(theme::SNAP_TEAL).with_width(1.8),
            );
        } else if my_lock == VertexLock::Fixed {
            let ring = Path::circle(Point::new(ox, oy), 7.5);
            frame.stroke(
                &ring,
                Stroke::default().with_color(theme::ACCENT).with_width(2.0),
            );
        }
    }
}

fn draw_rotate_tool_overlay(frame: &mut Frame, editor: &EditorState, vp: Viewport) {
    let Some(draft) = &editor.rotate_draft else {
        return;
    };
    let dash = [6.0_f32, 4.0_f32];
    let draw_pivot = |frame: &mut Frame, px: f32, py: f32| {
        let ring = Path::circle(Point::new(px, py), 6.5);
        frame.fill(&ring, Color::WHITE);
        frame.stroke(
            &ring,
            Stroke::default().with_color(theme::ACCENT).with_width(2.0),
        );
        frame.fill(&Path::circle(Point::new(px, py), 2.3), theme::ACCENT);
        let cross = Stroke::default().with_color(theme::ACCENT).with_width(1.2);
        frame.stroke(&Path::line(Point::new(px - 11.0, py), Point::new(px + 11.0, py)), cross);
        frame.stroke(&Path::line(Point::new(px, py - 11.0), Point::new(px, py + 11.0)), cross);
    };

    match &draft.stage {
        RotateToolStage::PickingRefRay { pivot, preview_pt } => {
            let (px, py) = vp.w2s(*pivot);
            let (rx, ry) = vp.w2s(*preview_pt);
            frame.stroke(
                &Path::line(Point::new(px, py), Point::new(rx, ry)),
                Stroke {
                    width: 1.8,
                    style: canvas::Style::Solid(theme::ACCENT),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                },
            );
            let tip = Path::circle(Point::new(rx, ry), 4.0);
            frame.fill(&tip, Color::WHITE);
            frame.stroke(
                &tip,
                Stroke::default().with_color(theme::ACCENT).with_width(1.6),
            );
            draw_pivot(frame, px, py);
        }
        RotateToolStage::Rotating {
            pivot,
            ref_pt,
            ref_angle,
            current_pt,
            delta_angle_rad,
            snapped_45,
            ..
        } => {
            let (px, py) = vp.w2s(*pivot);
            let (rx, ry) = vp.w2s(*ref_pt);
            let (cx, cy) = vp.w2s(*current_pt);
            let active_col = if *snapped_45 || !editor.active_snaps.is_empty() {
                theme::LOCK_GREEN
            } else {
                theme::ACCENT
            };

            // Original reference ray (dashed muted ink)
            frame.stroke(
                &Path::line(Point::new(px, py), Point::new(rx, ry)),
                Stroke {
                    width: 1.5,
                    style: canvas::Style::Solid(Color::from_rgba(0.322, 0.380, 0.427, 0.75)),
                    line_dash: LineDash {
                        segments: &dash,
                        offset: 0,
                    },
                    ..Stroke::default()
                },
            );

            // Active rotated vector ray (solid accent or lock green on 45° snap)
            frame.stroke(
                &Path::line(Point::new(px, py), Point::new(cx, cy)),
                Stroke::default().with_color(active_col).with_width(2.0),
            );

            // Swept circular angle arc between original ray and active ray!
            let ray_len_px = (cx - px).hypot(cy - py).max((rx - px).hypot(ry - py));
            let arc_r = (ray_len_px * 0.45).clamp(28.0, 62.0);
            if delta_angle_rad.abs() > 1e-4 {
                let steps = ((delta_angle_rad.abs() * 36.0) as usize).clamp(8, 72);
                let arc_path = Path::new(|b| {
                    for s in 0..=steps {
                        let t = s as f64 / steps as f64;
                        let a = *ref_angle + delta_angle_rad * t;
                        let ax = px + (a.cos() as f32) * arc_r;
                        let ay = py + (a.sin() as f32) * arc_r;
                        if s == 0 {
                            b.move_to(Point::new(ax, ay));
                        } else {
                            b.line_to(Point::new(ax, ay));
                        }
                    }
                });
                frame.stroke(
                    &arc_path,
                    Stroke::default().with_color(active_col).with_width(1.8),
                );

                // Live angle pill positioned cleanly at arc midpoint!
                let mid_a = *ref_angle + delta_angle_rad * 0.5;
                let lx = px + (mid_a.cos() as f32) * (arc_r + 22.0);
                let ly = py + (mid_a.sin() as f32) * (arc_r + 22.0);
                let deg = delta_angle_rad.to_degrees();
                let lbl = if *snapped_45 {
                    format!("{deg:.0}°")
                } else {
                    format!("{deg:.1}°")
                };
                let pw = (lbl.len() as f32 * 6.8 + 12.0).max(36.0);
                let pill = Path::rectangle(
                    Point::new(lx - pw * 0.5, ly - 9.0),
                    Size::new(pw, 18.0),
                );
                frame.fill(&pill, active_col);
                frame.fill_text(Text {
                    content: lbl,
                    position: Point::new(lx, ly),
                    color: Color::WHITE,
                    size: iced::Pixels(10.5),
                    font: Font::MONOSPACE,
                    align_x: text::Alignment::Center,
                    align_y: alignment::Vertical::Center,
                    ..Text::default()
                });
            }

            let tip = Path::circle(Point::new(cx, cy), 4.0);
            frame.fill(&tip, Color::WHITE);
            frame.stroke(
                &tip,
                Stroke::default().with_color(active_col).with_width(1.8),
            );
            draw_pivot(frame, px, py);
        }
    }
}

fn draw_snap_overlays(frame: &mut Frame, editor: &EditorState, vp: Viewport) {
    if editor.active_snaps.is_empty() {
        return;
    }
    let dash = [5.0_f32, 3.5_f32];
    let parallel_col = Color::from_rgb8(0xD9, 0x77, 0x06); // vivid CAD amber for Parallel (//)

    for hit in &editor.active_snaps {
        let hit_col = if hit.kind == SnapKind::Parallel {
            parallel_col
        } else {
            theme::SNAP_TEAL
        };
        let guide_stroke = Stroke {
            width: 1.5,
            style: canvas::Style::Solid(hit_col),
            line_dash: LineDash {
                segments: &dash,
                offset: 0,
            },
            ..Stroke::default()
        };
        let marker_stroke = Stroke::default().with_color(hit_col).with_width(1.7);

        // Highlight the exact reference edge when snapping Perpendicular (⊥) or Parallel (//)!
        if let Some((ea, eb)) = hit.highlight_edge {
            let (ex0, ey0) = vp.w2s(ea);
            let (ex1, ey1) = vp.w2s(eb);
            let edge_path = Path::line(Point::new(ex0, ey0), Point::new(ex1, ey1));
            let halo_col = Color::from_rgba(hit_col.r, hit_col.g, hit_col.b, 0.28);
            frame.stroke(
                &edge_path,
                Stroke {
                    width: 7.5,
                    style: canvas::Style::Solid(halo_col),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                },
            );
            frame.stroke(
                &edge_path,
                Stroke {
                    width: 3.0,
                    style: canvas::Style::Solid(hit_col),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                },
            );

            // Crisp CAD glyph badge right at the highlighted reference edge midpoint!
            let mx = (ex0 + ex1) * 0.5;
            let my = (ey0 + ey1) * 0.5;
            let badge = Path::circle(Point::new(mx, my), 8.5);
            frame.fill(&badge, Color::WHITE);
            frame.stroke(&badge, Stroke::default().with_color(hit_col).with_width(1.7));
            let glyph_stroke = Stroke {
                width: 1.5,
                style: canvas::Style::Solid(hit_col),
                line_cap: LineCap::Round,
                ..Stroke::default()
            };
            if hit.kind == SnapKind::Perpendicular {
                // Classic ⊥ symbol inside badge
                frame.stroke(
                    &Path::line(Point::new(mx - 4.5, my + 3.5), Point::new(mx + 4.5, my + 3.5)),
                    glyph_stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(mx, my + 3.5), Point::new(mx, my - 4.5)),
                    glyph_stroke,
                );
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(Point::new(mx, my + 0.5));
                        b.line_to(Point::new(mx + 3.0, my + 0.5));
                        b.line_to(Point::new(mx + 3.0, my + 3.5));
                    }),
                    Stroke::default().with_color(hit_col).with_width(1.1),
                );
            } else if hit.kind == SnapKind::Parallel {
                // Classic // parallel double-slash symbol inside badge
                frame.stroke(
                    &Path::line(Point::new(mx - 3.6, my + 4.0), Point::new(mx + 0.4, my - 4.0)),
                    glyph_stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(mx - 0.4, my + 4.0), Point::new(mx + 3.6, my - 4.0)),
                    glyph_stroke,
                );
            }
        }

        for g in &hit.guides {
            let (x0, y0) = vp.w2s(g.from);
            let (x1, y1) = vp.w2s(g.to);
            frame.stroke(
                &Path::line(Point::new(x0, y0), Point::new(x1, y1)),
                guide_stroke,
            );
            if matches!(
                g.kind,
                SnapKind::AlignX | SnapKind::AlignY | SnapKind::AlignLine
            ) {
                let anchor_dot = Path::circle(Point::new(x0, y0), 3.4);
                frame.fill(&anchor_dot, Color::WHITE);
                frame.stroke(&anchor_dot, marker_stroke);
            }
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
                frame.stroke(
                    &Path::line(Point::new(sx - 6.0, sy), Point::new(sx + 6.0, sy)),
                    marker_stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(sx, sy - 6.0), Point::new(sx, sy + 6.0)),
                    marker_stroke,
                );
            }
            SnapKind::Intersection => {
                let halo = Stroke {
                    width: 4.0,
                    style: canvas::Style::Solid(Color::WHITE),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                let cross = Stroke {
                    width: 2.0,
                    style: canvas::Style::Solid(hit_col),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                let d1 = Path::line(Point::new(sx - 5.2, sy - 5.2), Point::new(sx + 5.2, sy + 5.2));
                let d2 = Path::line(Point::new(sx + 5.2, sy - 5.2), Point::new(sx - 5.2, sy + 5.2));
                frame.stroke(&d1, halo);
                frame.stroke(&d2, halo);
                frame.stroke(&d1, cross);
                frame.stroke(&d2, cross);
            }
            SnapKind::Edge => {
                let diamond = Path::new(|b| {
                    b.move_to(Point::new(sx, sy - 5.0));
                    b.line_to(Point::new(sx + 5.0, sy));
                    b.line_to(Point::new(sx, sy + 5.0));
                    b.line_to(Point::new(sx - 5.0, sy));
                    b.close();
                });
                frame.fill(&diamond, Color::WHITE);
                frame.stroke(&diamond, marker_stroke);
            }
            SnapKind::Perpendicular => {
                let sq = Path::rectangle(Point::new(sx - 5.0, sy - 5.0), Size::new(10.0, 10.0));
                frame.fill(&sq, Color::WHITE);
                frame.stroke(&sq, marker_stroke);
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(Point::new(sx - 3.0, sy + 3.0));
                        b.line_to(Point::new(sx + 3.0, sy + 3.0));
                        b.move_to(Point::new(sx, sy + 3.0));
                        b.line_to(Point::new(sx, sy - 3.0));
                    }),
                    marker_stroke,
                );
            }
            SnapKind::Parallel => {
                let badge = Path::circle(Point::new(sx, sy), 5.5);
                frame.fill(&badge, Color::WHITE);
                frame.stroke(&badge, marker_stroke);
                frame.stroke(
                    &Path::line(Point::new(sx - 2.6, sy + 3.0), Point::new(sx + 0.4, sy - 3.0)),
                    marker_stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(sx - 0.4, sy + 3.0), Point::new(sx + 2.6, sy - 3.0)),
                    marker_stroke,
                );
            }
            SnapKind::Grid | SnapKind::AlignX | SnapKind::AlignY | SnapKind::AlignLine => {
                frame.stroke(
                    &Path::line(Point::new(sx - 5.0, sy), Point::new(sx + 5.0, sy)),
                    marker_stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(sx, sy - 5.0), Point::new(sx, sy + 5.0)),
                    marker_stroke,
                );
            }
        }
    }

    if let Some(first) = editor.active_snaps.first() {
        let (sx, sy) = vp.w2s(first.point);
        let label = first.kind.label();
        let pill_col = if first.kind == SnapKind::Parallel {
            parallel_col
        } else {
            theme::SNAP_TEAL
        };
        let w = (label.len() as f32 * 6.5 + 12.0).max(42.0);
        // Place snap pill below-right of the snap point so it never collides with the
        // live measurement chip rendered above-right of the cursor.
        let pill = Path::rectangle(Point::new(sx + 10.0, sy + 10.0), Size::new(w, 16.0));
        frame.fill(&pill, pill_col);
        frame.fill_text(Text {
            content: label.to_string(),
            position: Point::new(sx + 10.0 + w * 0.5, sy + 18.0),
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
        Danger,
    }

    let chip: Option<(String, ChipTone)> = if let Some(warn) = &editor.glue_drag_warning {
        Some((warn.clone(), ChipTone::Danger))
    } else if editor.poly_drag_rejected {
        Some(("Lines cannot overlap".to_string(), ChipTone::Danger))
    } else if let Some(preview) = &editor.media_place_preview {
        Some((
            format!(
                "Click to place media ({} × {}) · Esc cancel",
                format_length_compact(preview.w_m, settings.unit),
                format_length_compact(preview.h_m, settings.unit),
            ),
            ChipTone::Neutral,
        ))
    } else if let Some(scale_draft) = &editor.media_scale_draft {
        match (scale_draft.p1, scale_draft.p2) {
            (None, _) => Some((
                "Scale Media: Click 1st reference point on media (Esc cancel)".to_string(),
                ChipTone::Neutral,
            )),
            (Some(p1), None) => Some((
                format!(
                    "Scale Media: Click 2nd point · L {} (Esc cancel)",
                    format_length_compact(p1.dist(scale_draft.preview_pt), settings.unit),
                ),
                ChipTone::LockedExact,
            )),
            (Some(_), Some(_)) => Some((
                "Scale Media: Enter real-world distance".to_string(),
                ChipTone::LockedExact,
            )),
        }
    } else if editor.paste_preview.is_some()
        && let Some(clip) = &editor.clipboard
    {
        let (rc, ac) = clip.counts();
        let desc = match (rc, ac) {
            (r, a) if r > 0 && a > 0 => format!(
                "{r} {} & {a} {}",
                if r == 1 { "room" } else { "rooms" },
                if a == 1 { "annotation" } else { "annotations" }
            ),
            (r, 0) => format!("{r} {}", if r == 1 { "room" } else { "rooms" }),
            (0, a) => format!("{a} {}", if a == 1 { "annotation" } else { "annotations" }),
            _ => "items".to_string(),
        };
        let prefix = if clip.is_rooms() { alt_prefix } else { "" };
        Some((
            format!("{prefix}Click to paste {desc} (Esc cancel)"),
            ChipTone::Neutral,
        ))
    } else if editor.tool == Tool::Rotate {
        match editor.rotate_draft.as_ref().map(|d| &d.stage) {
            None => {
                let msg = if editor.selection.is_empty() {
                    format!("{alt_prefix}Rotate: Click a room vertex for pivot (1/3)")
                } else {
                    format!("{alt_prefix}Rotate: Click pivot point / vertex (1/3)")
                };
                Some((msg, ChipTone::Neutral))
            }
            Some(RotateToolStage::PickingRefRay { .. }) => Some((
                format!("{alt_prefix}Rotate: Click 2nd vertex for reference direction (2/3)"),
                ChipTone::Neutral,
            )),
            Some(RotateToolStage::Rotating {
                delta_angle_rad,
                snapped_45,
                ..
            }) => {
                let deg = delta_angle_rad.to_degrees();
                if let Some(hit) = editor.active_snaps.first() {
                    Some((
                        format!(
                            "{alt_prefix}{deg:+.1}° · Snap {} · Click to confirm (3/3)",
                            hit.kind.label()
                        ),
                        ChipTone::LockedExact,
                    ))
                } else if *snapped_45 {
                    Some((
                        format!("{alt_prefix}{deg:+.0}° · Snap 45° · Click to confirm (3/3)"),
                        ChipTone::LockedExact,
                    ))
                } else {
                    Some((
                        format!("{alt_prefix}{deg:+.1}° · Click to confirm (3/3)"),
                        ChipTone::Neutral,
                    ))
                }
            }
        }
    } else if editor.tool == Tool::Glue {
        if let Some(pending) = &editor.pending_glue_wall {
            let p_name = editor
                .project
                .footprint(&pending.fp_id)
                .map(|f| f.label.as_str())
                .unwrap_or("Room");
            if let Some(hov) = &editor.hovered_glue_seam {
                let b_name = editor
                    .project
                    .footprint(&hov.wall_a.fp_id)
                    .map(|f| f.label.as_str())
                    .unwrap_or("Room");
                Some((
                    format!("Click to glue {p_name} ↔ {b_name}"),
                    ChipTone::LockedExact,
                ))
            } else {
                Some((
                    format!("Click a parallel wall to glue with {p_name} (Esc cancel)"),
                    ChipTone::Neutral,
                ))
            }
        } else if let Some(hov) = &editor.hovered_glue_seam {
            let a_name = editor
                .project
                .footprint(&hov.wall_a.fp_id)
                .map(|f| f.label.as_str())
                .unwrap_or("Room");
            if hov.glue_id.is_some() {
                let b_name = hov
                    .wall_b
                    .as_ref()
                    .and_then(|wb| editor.project.footprint(&wb.fp_id))
                    .map(|f| f.label.as_str())
                    .unwrap_or("Room");
                Some((
                    format!("Click to unglue {a_name} ↔ {b_name}"),
                    ChipTone::Drift,
                ))
            } else if let Some(wb) = &hov.wall_b {
                let b_name = editor
                    .project
                    .footprint(&wb.fp_id)
                    .map(|f| f.label.as_str())
                    .unwrap_or("Room");
                Some((
                    format!("Click to glue {a_name} ↔ {b_name}"),
                    ChipTone::LockedExact,
                ))
            } else {
                Some((
                    format!("Click to pick wall on {a_name} (then pick a parallel wall)"),
                    ChipTone::Neutral,
                ))
            }
        } else {
            None
        }
    } else if let Some(ov) = &editor.free_draw_snap_override {
        match ov {
            FreeDrawSnapOverride::MidBetweenTwoPoints { first_pt: None, .. } => Some((
                "Mid Between 2 Points: Click 1st point (Esc cancel)".to_string(),
                ChipTone::LockedExact,
            )),
            FreeDrawSnapOverride::MidBetweenTwoPoints {
                first_pt: Some(_), ..
            } => Some((
                "Mid Between 2 Points: Click 2nd point (Esc cancel)".to_string(),
                ChipTone::LockedExact,
            )),
            FreeDrawSnapOverride::Only(k) => {
                if let Some(draft) = &editor.free_draw_draft
                    && let (Some(&last), Some(prev)) = (draft.pts.last(), draft.preview_pt)
                {
                    let seg = last.dist(prev);
                    Some((
                        format!(
                            "Snap Override ({}) · L {} (Esc cancel)",
                            k.label(),
                            format_length_compact(seg, settings.unit),
                        ),
                        ChipTone::LockedExact,
                    ))
                } else if let Some(DragGesture::Resize { fp_id, .. }) = &editor.gesture
                    && let Some(fp) = editor.project.footprint(fp_id)
                {
                    let dims = fp.geometry.dims_readout_compact(settings.unit);
                    let area = format_area_compact(fp.geometry.area(), settings.unit);
                    let summary = if dims.is_empty() {
                        area
                    } else {
                        format!("{dims} · {area}")
                    };
                    Some((
                        format!(
                            "Snap Override ({}) · {summary} · Click to place (Esc cancel)",
                            k.label()
                        ),
                        ChipTone::LockedExact,
                    ))
                } else {
                    Some((
                        format!("Snap Override: {} (this step · Esc cancel)", k.label()),
                        ChipTone::LockedExact,
                    ))
                }
            }
            FreeDrawSnapOverride::None => Some((
                "Snap Override: Off (this step · Esc cancel)".to_string(),
                ChipTone::Drift,
            )),
        }
    } else if let Some(draft) = &editor.free_draw_draft {
        if draft.invalid_segment {
            Some(("Lines cannot overlap".to_string(), ChipTone::Danger))
        } else if draft.closing_hover {
            Some(("Click to close room".to_string(), ChipTone::LockedExact))
        } else if let (Some(&last), Some(prev)) = (draft.pts.last(), draft.preview_pt) {
            let seg = last.dist(prev);
            Some((
                format!(
                    "{alt_prefix}L {} (Ctrl+Z undo, Esc cancel)",
                    format_length_compact(seg, settings.unit),
                ),
                ChipTone::Neutral,
            ))
        } else {
            None
        }
    } else if let Some(draft) = &editor.annot_line_draft {
        if let (Some(&last), Some(prev)) = (draft.pts.last(), draft.preview_pt) {
            let seg = last.dist(prev);
            let hint = if draft.pts.len() >= 2 {
                format!(
                    "L {} · Click next · Esc finish · Ctrl+Z undo",
                    format_length_compact(seg, settings.unit),
                )
            } else {
                format!(
                    "L {} · Click next point · Esc cancel",
                    format_length_compact(seg, settings.unit),
                )
            };
            Some((hint, ChipTone::Neutral))
        } else {
            None
        }
    } else if let Some(gesture) = &editor.gesture {
        match gesture {
            DragGesture::Move {
                anchor_fp_id,
                orig_geoms,
                orig_annots,
                moved,
                duplicated_yet,
                ..
            } if *moved => {
                let fp = editor.project.footprint(anchor_fp_id);
                let bb = fp.map(|f| f.geometry.bbox());
                let dup_prefix = if *duplicated_yet { "Duplicate · " } else { "" };
                let r_cnt = orig_geoms.len();
                let a_cnt = orig_annots.len();
                let count_str = if r_cnt > 0 && a_cnt > 0 {
                    format!(
                        " · {r_cnt} {} & {a_cnt} {}",
                        if r_cnt == 1 { "room" } else { "rooms" },
                        if a_cnt == 1 { "annotation" } else { "annotations" }
                    )
                } else if r_cnt > 1 {
                    format!(" · {r_cnt} rooms")
                } else {
                    String::new()
                };
                if let Some(b) = bb {
                    Some((
                        format!(
                            "{dup_prefix}{alt_prefix}X {}  Y {}{count_str}",
                            format_length_compact(b.x, settings.unit),
                            format_length_compact(b.y, settings.unit)
                        ),
                        if *duplicated_yet {
                            ChipTone::LockedExact
                        } else {
                            ChipTone::Neutral
                        },
                    ))
                } else if a_cnt > 0 {
                    Some((
                        format!(
                            "{dup_prefix}{a_cnt} {}",
                            if a_cnt == 1 { "annotation" } else { "annotations" }
                        ),
                        if *duplicated_yet {
                            ChipTone::LockedExact
                        } else {
                            ChipTone::Neutral
                        },
                    ))
                } else {
                    None
                }
            }
            DragGesture::AnnotMove {
                moved,
                duplicated_yet,
                origs,
                ..
            } if *moved && *duplicated_yet => {
                let n = origs.len();
                let noun = if n == 1 { "annotation" } else { "annotations" };
                Some((format!("Duplicate · {n} {noun}"), ChipTone::LockedExact))
            }
            DragGesture::Rotate {
                moved,
                live_angle_rad,
                snapped_45,
                ..
            } if *moved => {
                let mut deg = live_angle_rad.to_degrees().rem_euclid(360.0);
                if (deg - 360.0).abs() < 0.05 {
                    deg = 0.0;
                }
                if let Some(hit) = editor.active_snaps.first() {
                    Some((
                        format!("{alt_prefix}{deg:.1}° · Snap {}", hit.kind.label()),
                        ChipTone::LockedExact,
                    ))
                } else if *snapped_45 {
                    Some((format!("{alt_prefix}{deg:.0}° · Snap 45°"), ChipTone::LockedExact))
                } else {
                    Some((format!("{alt_prefix}{deg:.1}°"), ChipTone::Neutral))
                }
            }
            DragGesture::MoveRoomLabel { moved, .. } if *moved => Some((
                "Moving room label (clamped inside room)".to_string(),
                ChipTone::Neutral,
            )),
            DragGesture::GlueWallDrag {
                primary_wall,
                moved,
                click_move,
                ..
            } if *moved || *click_move => {
                let comp = editor.glued_wall_plane_component(primary_wall);
                let names: Vec<&str> = comp
                    .iter()
                    .filter_map(|w| editor.project.footprint(&w.fp_id).map(|f| f.label.as_str()))
                    .collect();
                let click_suffix = if *click_move {
                    " · Click to place (Esc cancel)"
                } else {
                    ""
                };
                Some((
                    format!("{alt_prefix}Glued wall · {}{click_suffix}", names.join(" ↔ ")),
                    ChipTone::Neutral,
                ))
            }
            DragGesture::Resize {
                fp_id,
                handle,
                moved,
                click_move,
                ..
            } if *moved || *click_move => {
                editor.project.footprint(fp_id).map(|fp| {
                    let dims = fp.geometry.dims_readout_compact(settings.unit);
                    let area = format_area_compact(fp.geometry.area(), settings.unit);
                    let summary = if dims.is_empty() {
                        area
                    } else {
                        format!("{dims} · {area}")
                    };
                    let click_suffix = if *click_move {
                        " · Click to place (Esc cancel)"
                    } else {
                        ""
                    };
                    let shift_prefix = match *handle {
                        HandleId::Vertex(vi)
                            if editor.shift_held
                                && matches!(
                                    fp.geometry,
                                    ShapeGeometry::Tri { .. } | ShapeGeometry::Poly { .. }
                                ) =>
                        {
                            let lk = fp.vertex_lock(vi);
                            if lk.is_locked() {
                                format!("SHIFT ({}) · ", lk.label())
                            } else {
                                String::new()
                            }
                        }
                        HandleId::PolyMid(ei) => {
                            let seg_len = fp
                                .geometry
                                .wall_edge(ei)
                                .map(|(a, b)| format_length_compact(a.dist(b), settings.unit))
                                .unwrap_or_default();
                            if editor.shift_held {
                                if seg_len.is_empty() {
                                    "SHIFT (Conform to locks) · ".to_string()
                                } else {
                                    format!("SHIFT (Conform) · L {seg_len} · ")
                                }
                            } else if seg_len.is_empty() {
                                "Side length kept · ".to_string()
                            } else {
                                format!("L {seg_len} (kept) · ")
                            }
                        }
                        _ => String::new(),
                    };
                    if fp.area_lock {
                        let drifted = editor.live_drift.is_some()
                            || fp
                                .area_target
                                .is_some_and(|t| (fp.geometry.area() - t).abs() > AREA_EPS);
                        if drifted {
                            (
                                format!("{alt_prefix}{shift_prefix}{summary} (not exact){click_suffix}"),
                                ChipTone::Drift,
                            )
                        } else {
                            (
                                format!("{alt_prefix}{shift_prefix}{summary} (locked){click_suffix}"),
                                ChipTone::LockedExact,
                            )
                        }
                    } else {
                        (
                            format!("{alt_prefix}{shift_prefix}{summary}{click_suffix}"),
                            ChipTone::Neutral,
                        )
                    }
                })
            }
            DragGesture::Draw { current, .. } => {
                let detail = match current {
                    ShapeGeometry::Circle { r, .. } => {
                        format!(
                            "{alt_prefix}Click radius · R {} · {} (Esc cancel)",
                            format_length_compact(*r, settings.unit),
                            format_area_compact(current.area(), settings.unit)
                        )
                    }
                    _ => format!(
                        "{alt_prefix}Click 2nd corner · {} · {} (Esc cancel)",
                        current.dims_readout_compact(settings.unit),
                        format_area_compact(current.area(), settings.unit)
                    ),
                };
                Some((detail, ChipTone::Neutral))
            }
            DragGesture::Marquee {
                start,
                current,
                dragged,
                ..
            } if *dragged => {
                if current.x >= start.x {
                    Some(("Window select (fully inside)".to_string(), ChipTone::Neutral))
                } else {
                    Some(("Crossing select (touching)".to_string(), ChipTone::LockedExact))
                }
            }
            DragGesture::AnnotHandleDrag {
                handle: AnnotHandle::TextMoveOnly,
                moved,
                ..
            } if *moved => Some((
                "Moving text only (leader stays fixed)".to_string(),
                ChipTone::Neutral,
            )),
            DragGesture::AnnotHandleDrag {
                annot_id,
                handle: AnnotHandle::LeaderTip,
                moved,
                ..
            } if *moved => {
                let att_desc = editor
                    .active_floor()
                    .and_then(|fl| fl.annotations.iter().find(|a| &a.id == annot_id))
                    .and_then(|an| match &an.kind {
                        AnnotationKind::Text {
                            leader_attach: Some(att),
                            ..
                        } => {
                            let name = editor
                                .project
                                .footprint(&att.fp_id)
                                .map(|fp| fp.label.as_str())
                                .unwrap_or("Room");
                            Some(format!("Attached: {name} ({})", att.kind_label()))
                        }
                        _ => None,
                    });
                match att_desc {
                    Some(msg) => Some((format!("{alt_prefix}{msg}"), ChipTone::LockedExact)),
                    None => Some((
                        format!("{alt_prefix}Leader tip (snap onto room to attach)"),
                        ChipTone::Neutral,
                    )),
                }
            }
            _ => None,
        }
    } else if editor.pending_custom_axis_lock.is_some() {
        if editor.hovered_custom_axis_edge.is_some() {
            Some((
                "Click this wall to set custom axis lock".to_string(),
                ChipTone::LockedExact,
            ))
        } else {
            Some((
                "Click any room wall to align custom axis (Esc cancel)".to_string(),
                ChipTone::Neutral,
            ))
        }
    } else if let Some(vi) = editor.hovered_vertex_lock_idx {
        editor.anchor_footprint().map(|fp| {
            (
                format!(
                    "Vertex {}: {} (click to edit lock)",
                    vi + 1,
                    fp.vertex_lock(vi).label()
                ),
                ChipTone::Neutral,
            )
        })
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

    let p = theme::palette();
    let (bg, border, fg) = match tone {
        ChipTone::Neutral => (p.bg_chrome, p.border_hairline, p.text_primary),
        ChipTone::LockedExact => (theme::LOCK_GREEN, p.lock_green_text, Color::WHITE),
        ChipTone::Drift => (theme::DRIFT_AMBER, p.drift_amber_text, Color::WHITE),
        ChipTone::Danger => (theme::DANGER_RED, p.danger_text, Color::WHITE),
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
