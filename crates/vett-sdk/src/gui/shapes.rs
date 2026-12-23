//! egui's shapes as a [`Drawing`].

use std::collections::HashMap;

use egui::epaint::{
    ClippedShape, ColorMode, Mesh, PathStroke, RectShape, Shape, TessellationOptions, Tessellator,
    TextShape, TextureId,
};
use egui::{Color32, FontFamily, Pos2, Stroke, StrokeKind, Vec2, emath::Rot2, vec2};

use super::style::{DARK, bold};
use crate::drawing::{self, Drawing, Face, MAX_TEXT, Paint, Side};

/// `shapes` as a drawing, cut to `screen`.
pub(super) fn drawing(shapes: Vec<ClippedShape>, screen: egui::Rect) -> Result<Drawing, String> {
    let mut out = Out {
        shapes: Vec::new(),
        colors: Vec::new(),
        known: HashMap::new(),
        plain: Tessellator::new(1.0, TessellationOptions::default(), [1, 1], Vec::new()),
        refused: None,
    };
    let mut clip = screen;
    for shape in shapes {
        let area = shape.clip_rect.intersect(screen);
        if !area.is_positive() {
            continue;
        }
        let before = out.shapes.len();
        out.shape(shape.shape);
        if area != clip && out.shapes.len() > before {
            clip = area;
            let clip = drawing::Clip {
                x: short(area.min.x),
                y: short(area.min.y),
                w: short(area.width()),
                h: short(area.height()),
            };
            out.shapes.insert(before, drawing::Shape::Clip(clip));
        }
    }
    match out.refused {
        Some(why) => Err(why.to_owned()),
        None => Ok(Drawing {
            colors: out.colors,
            shapes: out.shapes,
        }),
    }
}

/// To a hundredth of a point: what nobody sees is not sent.
fn short(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

struct Out {
    shapes: Vec<drawing::Shape>,
    colors: Vec<String>,
    known: HashMap<Color32, Paint>,
    /// Turns what has no shape of its own into triangles.
    plain: Tessellator,
    refused: Option<&'static str>,
}

fn side(kind: StrokeKind) -> Side {
    match kind {
        StrokeKind::Inside => Side::Inside,
        StrokeKind::Middle => Side::Middle,
        StrokeKind::Outside => Side::Outside,
    }
}

impl Out {
    fn paint(&mut self, c: Color32) -> Paint {
        if c == Color32::TRANSPARENT {
            return 0;
        }
        let colors = &mut self.colors;
        *self.known.entry(c).or_insert_with(|| {
            // A colour of vett's palette goes by name, so that the person's own applies.
            let named = DARK.named().into_iter().find(|(_, theirs)| *theirs == c);
            colors.push(if let Some((name, _)) = named {
                name.to_owned()
            } else {
                let [red, green, blue, alpha] = c.to_srgba_unmultiplied();
                format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}")
            });
            Paint::try_from(colors.len()).unwrap_or(0)
        })
    }

    fn stroke(&mut self, s: Stroke) -> (Paint, f32) {
        if s.is_empty() {
            return (0, 0.0);
        }
        (self.paint(s.color), short(s.width))
    }

    fn shape(&mut self, shape: Shape) {
        match shape {
            // The last two are for a program that owns its window.
            Shape::Noop | Shape::Callback(_) | Shape::Clear(_) => {}
            Shape::Vec(all) => all.into_iter().for_each(|s| self.shape(s)),
            Shape::Circle(c) => {
                self.ellipse(c.center, vec2(c.radius, c.radius), 0.0, c.fill, c.stroke);
            }
            Shape::Ellipse(e) => self.ellipse(e.center, e.radius, e.angle, e.fill, e.stroke),
            Shape::LineSegment { points, stroke } => {
                self.path(&points, false, Color32::TRANSPARENT, &stroke.into());
            }
            Shape::Path(p) => self.path(&p.points, p.closed, p.fill, &p.stroke),
            Shape::QuadraticBezier(b) => {
                self.path(&b.flatten(Some(0.1)), b.closed, b.fill, &b.stroke);
            }
            Shape::CubicBezier(b) => {
                self.path(&b.flatten(Some(0.1)), b.closed, b.fill, &b.stroke);
            }
            Shape::Rect(r) if r.brush.is_none() => self.rect(&r),
            Shape::Text(t) => self.text(&t),
            Shape::Mesh(m) => self.mesh(&m),
            other @ (Shape::Rect(_) | Shape::Band(_)) => self.triangles(other),
        }
    }

    fn ellipse(&mut self, at: Pos2, radius: Vec2, angle: f32, fill: Color32, stroke: Stroke) {
        let fill = self.paint(fill);
        let (stroke, width) = self.stroke(stroke);
        if fill == 0 && stroke == 0 {
            return;
        }
        self.shapes.push(drawing::Shape::Ellipse(drawing::Ellipse {
            x: short(at.x),
            y: short(at.y),
            rx: short(radius.x),
            ry: short(radius.y),
            angle,
            fill,
            stroke,
            width,
        }));
    }

    fn rect(&mut self, r: &RectShape) {
        let fill = self.paint(r.fill);
        let (stroke, width) = self.stroke(r.stroke);
        if fill == 0 && stroke == 0 {
            return;
        }
        let c = r.corner_radius;
        self.shapes.push(drawing::Shape::Rect(drawing::Rect {
            x: short(r.rect.min.x),
            y: short(r.rect.min.y),
            w: short(r.rect.width()),
            h: short(r.rect.height()),
            radius: [c.nw, c.ne, c.sw, c.se],
            fill,
            stroke,
            width,
            side: side(r.stroke_kind),
            blur: r.blur_width,
            angle: r.angle,
        }));
    }

    fn path(&mut self, points: &[Pos2], closed: bool, fill: Color32, stroke: &PathStroke) {
        let ColorMode::Solid(c) = stroke.color else {
            // A colour per place has no single name.
            let mut path = egui::epaint::PathShape::line(points.to_vec(), stroke.clone());
            (path.closed, path.fill) = (closed, fill);
            return self.triangles(path.into());
        };
        let fill = self.paint(fill);
        let (paint, width) = self.stroke(Stroke::new(stroke.width, c));
        if fill == 0 && paint == 0 {
            return;
        }
        self.shapes.push(drawing::Shape::Path(drawing::Path {
            points: points.iter().map(|p| (short(p.x), short(p.y))).collect(),
            closed,
            fill,
            stroke: paint,
            width,
            side: side(stroke.kind),
        }));
    }

    fn triangles(&mut self, shape: Shape) {
        let mut mesh = Mesh::default();
        self.plain.tessellate_shape(shape, &mut mesh);
        self.mesh(&mesh);
    }

    fn mesh(&mut self, m: &Mesh) {
        if m.texture_id != TextureId::default() {
            self.refused = Some(super::NO_IMAGES);
            return;
        }
        if m.is_empty() {
            return;
        }
        let vertices = m
            .vertices
            .iter()
            .map(|v| (short(v.pos.x), short(v.pos.y), self.paint(v.color)))
            .collect();
        self.shapes.push(drawing::Shape::Mesh(drawing::Mesh {
            vertices,
            indices: m.indices.clone(),
        }));
    }

    /// Each row's stretches of one style, placed as egui laid them out.
    fn text(&mut self, t: &TextShape) {
        let sections = &t.galley.job.sections;
        // Most text has one style; else the characters are followed along, since glyphs do
        // not say which section they are of.
        let mut chars = t.galley.job.text.char_indices().peekable();
        let mut section = 0;
        for row in &t.galley.rows {
            let mut runs: Vec<Run> = Vec::new();
            for g in &row.row.glyphs {
                if sections.len() > 1 {
                    // What is not in the text (`…` where it was cut) looks like what is
                    // before it.
                    if let Some((i, _)) = chars.next_if(|(_, c)| *c == g.chr) {
                        section = sections
                            .iter()
                            .position(|s| s.byte_range.start.0 <= i && i < s.byte_range.end.0)
                            .unwrap_or(section);
                    }
                }
                let c = if g.chr.is_control() { ' ' } else { g.chr };
                let right = g.pos.x + g.advance_width;
                match runs.last_mut() {
                    Some(run) if run.section == section && run.len < MAX_TEXT => {
                        run.text.push(c);
                        run.len += 1;
                        run.right = right;
                    }
                    _ => runs.push(Run {
                        section,
                        text: c.into(),
                        len: 1,
                        left: g.pos.x,
                        right,
                        top: g.pos.y - g.font_ascent,
                        height: g.font_height,
                    }),
                }
            }
            if row.ends_with_newline {
                chars.next_if(|(_, c)| *c == '\n');
            }
            for run in runs {
                self.run(t, row.pos.to_vec2(), run);
            }
        }
    }

    fn run(&mut self, t: &TextShape, row: Vec2, run: Run) {
        let Some(format) = t.galley.job.sections.get(run.section).map(|s| &s.format) else {
            return;
        };
        let turn = Rot2::from_angle(t.angle);
        let at = |x: f32, y: f32| t.pos + turn * (row + vec2(x, y));
        let shade = |c: Color32| {
            let c = if c == Color32::PLACEHOLDER {
                t.fallback_color
            } else {
                c
            };
            if t.opacity_factor < 1.0 {
                c.gamma_multiply(t.opacity_factor)
            } else {
                c
            }
        };
        let bottom = run.top + run.height;
        if format.background != Color32::TRANSPARENT {
            let corners = [
                at(run.left, run.top),
                at(run.right, run.top),
                at(run.right, bottom),
                at(run.left, bottom),
            ];
            self.path(&corners, true, shade(format.background), &PathStroke::NONE);
        }
        if !run.text.trim().is_empty() {
            let face = match &format.font_id.family {
                FontFamily::Monospace => Face::Mono,
                FontFamily::Proportional => Face::Sans,
                f if *f == bold() => Face::Bold,
                FontFamily::Name(_) => {
                    self.refused = Some(super::NO_FONTS);
                    return;
                }
            };
            let origin = at(run.left, run.top);
            let color = self.paint(shade(t.override_text_color.unwrap_or(format.color)));
            self.shapes.push(drawing::Shape::Text(drawing::Text {
                x: short(origin.x),
                y: short(origin.y),
                angle: t.angle,
                text: run.text,
                size: format.font_id.size,
                face,
                italic: format.italics,
                color,
            }));
        }
        for (line, y) in [
            (format.underline, bottom),
            (t.underline, bottom),
            (format.strikethrough, run.top + run.height / 2.0),
        ] {
            if line.is_empty() {
                continue;
            }
            let line = Stroke::new(line.width, shade(line.color));
            let ends = [at(run.left, y), at(run.right, y)];
            self.path(&ends, false, Color32::TRANSPARENT, &line.into());
        }
    }
}

/// Characters of one row in one style; places are relative to the row.
struct Run {
    section: usize,
    text: String,
    len: usize,
    left: f32,
    right: f32,
    top: f32,
    height: f32,
}
