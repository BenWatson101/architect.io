//! Pointer-driven HSV Saturation/Value pad and Hue strip canvases for the Custom Colour Picker.

use crate::messages::Message;
use architect_core::color::hsv_to_rgb;
use iced::mouse;
use iced::widget::canvas::{self, Action, Event, Frame, Geometry, Path, Stroke};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

/// 2D Saturation (X) / Value (Y) interactive picker pad.
pub struct SvPad {
    pub hue: f32,
    pub sat: f32,
    pub val: f32,
}

#[derive(Default)]
pub struct PadState {
    dragging: bool,
}

impl canvas::Program<Message> for SvPad {
    type State = PadState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let sample = |p: Point| {
            let s = (p.x / bounds.width.max(1.0)).clamp(0.0, 1.0);
            let v = (1.0 - p.y / bounds.height.max(1.0)).clamp(0.0, 1.0);
            Message::PickerSvChanged(s, v)
        };

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    return Some(Action::publish(sample(pos)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.dragging
                    && let Some(abs) = cursor.position() {
                        let local = Point::new(abs.x - bounds.x, abs.y - bounds.y);
                        return Some(Action::publish(sample(local)).and_capture());
                    }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging => {
                    state.dragging = false;
                    return Some(Action::capture());
                }
            _ => {}
        }
        None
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
        let cols = 28usize;
        let rows = 18usize;
        let cw = bounds.width / cols as f32;
        let ch = bounds.height / rows as f32;

        for r in 0..rows {
            let v = 1.0 - (r as f32 + 0.5) / rows as f32;
            for c in 0..cols {
                let s = (c as f32 + 0.5) / cols as f32;
                let (rr, gg, bb) = hsv_to_rgb(self.hue, s, v);
                frame.fill_rectangle(
                    Point::new(c as f32 * cw, r as f32 * ch),
                    Size::new(cw + 0.75, ch + 0.75),
                    Color::from_rgb8(rr, gg, bb),
                );
            }
        }

        // Crosshair ring at current (S, V)
        let cx = self.sat.clamp(0.0, 1.0) * bounds.width;
        let cy = (1.0 - self.val.clamp(0.0, 1.0)) * bounds.height;
        let outer = Path::circle(Point::new(cx, cy), 6.0);
        let inner = Path::circle(Point::new(cx, cy), 4.5);
        frame.stroke(&outer, Stroke::default().with_color(Color::BLACK).with_width(2.0));
        frame.stroke(&inner, Stroke::default().with_color(Color::WHITE).with_width(1.6));

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
}

/// Horizontal Hue spectrum slider (0..360 deg).
pub struct HueStrip {
    pub hue: f32,
}

impl canvas::Program<Message> for HueStrip {
    type State = PadState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let sample = |x: f32| {
            let h = (x / bounds.width.max(1.0)).clamp(0.0, 1.0) * 359.5;
            Message::PickerHueChanged(h)
        };

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    state.dragging = true;
                    return Some(Action::publish(sample(pos.x)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if state.dragging
                    && let Some(abs) = cursor.position() {
                        return Some(Action::publish(sample(abs.x - bounds.x)).and_capture());
                    }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.dragging => {
                    state.dragging = false;
                    return Some(Action::capture());
                }
            _ => {}
        }
        None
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
        let steps = 48usize;
        let sw = bounds.width / steps as f32;
        for i in 0..steps {
            let h = (i as f32 / steps as f32) * 360.0;
            let (r, g, b) = hsv_to_rgb(h, 1.0, 1.0);
            frame.fill_rectangle(
                Point::new(i as f32 * sw, 0.0),
                Size::new(sw + 0.75, bounds.height),
                Color::from_rgb8(r, g, b),
            );
        }

        let x = (self.hue / 360.0).clamp(0.0, 1.0) * bounds.width;
        let thumb = Path::rectangle(
            Point::new((x - 3.0).clamp(0.0, bounds.width - 6.0), 0.5),
            Size::new(6.0, (bounds.height - 1.0).max(2.0)),
        );
        frame.fill(&thumb, Color::WHITE);
        frame.stroke(&thumb, Stroke::default().with_color(Color::BLACK).with_width(1.2));

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}
