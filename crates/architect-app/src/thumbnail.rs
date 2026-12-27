//! Content-fitted live mini-plan Canvas thumbnails for the Project Register.

use crate::theme::{self, hex_to_color};
use architect_core::model::{BBox, PresenceRole, Project, ShapeGeometry};
use iced::mouse;
use iced::widget::canvas::{self, Frame, Geometry, LineDash, Path, Stroke};
use iced::{Point, Rectangle, Renderer, Size, Theme};

pub struct PlanThumbnail<'a> {
    pub project: &'a Project,
}

impl<'a, Message> canvas::Program<Message> for PlanThumbnail<'a> {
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

        // Warm drafting-paper backdrop
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), theme::PAPER);

        let Some(floor) = self.project.floors.first() else {
            return vec![frame.into_geometry()];
        };

        let mut acc: Option<BBox> = None;
        for pr in &floor.rooms {
            if let Some(fp) = self.project.footprint(&pr.fp_id) {
                let bb = fp.geometry.bbox();
                acc = Some(match acc {
                    None => bb,
                    Some(prev) => prev.union(bb),
                });
            }
        }

        let Some(bb) = acc else {
            // Empty floor subtle crosshair cue
            let cx = bounds.width * 0.5;
            let cy = bounds.height * 0.5;
            let stroke = Stroke::default().with_color(theme::GRID_MAJOR).with_width(1.0);
            frame.stroke(
                &Path::line(Point::new(cx - 10.0, cy), Point::new(cx + 10.0, cy)),
                stroke,
            );
            frame.stroke(
                &Path::line(Point::new(cx, cy - 10.0), Point::new(cx, cy + 10.0)),
                stroke,
            );
            return vec![frame.into_geometry()];
        };

        let pad = 10.0_f64;
        let avail_w = (f64::from(bounds.width) - 2.0 * pad).max(12.0);
        let avail_h = (f64::from(bounds.height) - 2.0 * pad).max(12.0);
        let scale = (avail_w / bb.w.max(0.5)).min(avail_h / bb.h.max(0.5));
        let cx = bb.center().x;
        let cy = bb.center().y;
        let ox = f64::from(bounds.width) * 0.5 - cx * scale;
        let oy = f64::from(bounds.height) * 0.5 - cy * scale;

        let map = |x: f64, y: f64| Point::new((x * scale + ox) as f32, (y * scale + oy) as f32);

        for pr in &floor.rooms {
            let Some(fp) = self.project.footprint(&pr.fp_id) else {
                continue;
            };
            let path = match &fp.geometry {
                ShapeGeometry::Rect {
                    x,
                    y,
                    w,
                    h,
                    rotation,
                } if rotation.abs() <= 1e-12 => Path::rectangle(
                    map(*x, *y),
                    Size::new((w * scale) as f32, (h * scale) as f32),
                ),
                ShapeGeometry::Circle { cx, cy, r } => {
                    Path::circle(map(*cx, *cy), (r * scale) as f32)
                }
                _ => {
                    if let Some(pts) = fp.geometry.outline_polygon() {
                        Path::new(|b| {
                            if let Some(first) = pts.first() {
                                b.move_to(map(first.x, first.y));
                                for p in &pts[1..] {
                                    b.line_to(map(p.x, p.y));
                                }
                                b.close();
                            }
                        })
                    } else {
                        continue;
                    }
                }
            };

            match pr.role {
                PresenceRole::Occupied => {
                    let fill_col = hex_to_color(self.project.effective_fill(fp).hex());
                    frame.fill(&path, fill_col);
                    frame.stroke(
                        &path,
                        Stroke::default().with_color(theme::INK).with_width(1.1),
                    );
                }
                PresenceRole::OpenToBelow => {
                    let dash = [3.5_f32, 2.5_f32];
                    frame.stroke(
                        &path,
                        Stroke {
                            width: 1.0,
                            style: canvas::Style::Solid(theme::INK_MUTED),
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

        vec![frame.into_geometry()]
    }
}
