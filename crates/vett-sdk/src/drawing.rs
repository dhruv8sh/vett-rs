//! What a component drew, as it travels to the app: a compact text the daemon passes on
//! unread. Coordinates are points from the component's top left on the desktop, cells in the
//! terminal.

use serde::ser::SerializeTuple;
use serde::{Deserialize, Serialize, Serializer};

/// The largest drawing, in bytes of text.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// The points all shapes of a drawing may have together.
pub const MAX_POINTS: usize = 65_536;
/// Characters of one text.
pub const MAX_TEXT: usize = 4096;
/// The largest coordinate or length, either way.
pub const MAX_COORD: f32 = 100_000.0;

/// Shapes with their colours apart, so that one is only spelled and looked up once.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Drawing {
    /// Names of vett's palette (`text`, `accent`, ...), or `#rrggbbaa`.
    pub colors: Vec<String>,
    pub shapes: Vec<Shape>,
}

/// A colour of [`Drawing::colors`], counted from 1; 0 is none.
pub type Paint = u32;

/// A struct written as an array, which is half the text and read twice as fast. It is read
/// from either.
macro_rules! compact {
    ($($(#[$doc:meta])* $name:ident { $($field:ident: $kind:ty),+ $(,)? })+) => { $(
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Deserialize)]
        pub struct $name { $(pub $field: $kind),+ }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                let mut out = s.serialize_tuple([$(stringify!($field)),+].len())?;
                $(out.serialize_element(&self.$field)?;)+
                out.end()
            }
        }
    )+ };
}

compact! {
    /// What follows shows only within this area.
    Clip { x: f32, y: f32, w: f32, h: f32 }
    /// A rectangle. `radius` is of its corners: top left, top right, bottom left, bottom
    /// right.
    Rect {
        x: f32, y: f32, w: f32, h: f32, radius: [u8; 4],
        fill: Paint, stroke: Paint, width: f32, side: Side, blur: f32, angle: f32,
    }
    Ellipse {
        x: f32, y: f32, rx: f32, ry: f32, angle: f32,
        fill: Paint, stroke: Paint, width: f32,
    }
    Path {
        points: Vec<(f32, f32)>, closed: bool,
        fill: Paint, stroke: Paint, width: f32, side: Side,
    }
    /// Triangles: three `indices` each.
    Mesh { vertices: Vec<(f32, f32, Paint)>, indices: Vec<u32> }
    /// One line of text from its top left.
    Text {
        x: f32, y: f32, angle: f32, text: String,
        size: f32, face: Face, italic: bool, color: Paint,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    #[serde(rename = "c")]
    Clip(Clip),
    #[serde(rename = "r")]
    Rect(Rect),
    #[serde(rename = "e")]
    Ellipse(Ellipse),
    #[serde(rename = "p")]
    Path(Path),
    #[serde(rename = "m")]
    Mesh(Mesh),
    #[serde(rename = "t")]
    Text(Text),
}

/// Where an outline lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    #[serde(rename = "i")]
    Inside,
    #[serde(rename = "m")]
    Middle,
    #[serde(rename = "o")]
    Outside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Face {
    #[serde(rename = "s")]
    Sans,
    #[serde(rename = "b")]
    Bold,
    #[serde(rename = "m")]
    Mono,
}

/// Runs of styled text from the start of line `y`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellRow {
    pub y: u16,
    pub runs: Vec<CellRun>,
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde asks for it so")]
fn no(b: &bool) -> bool {
    !*b
}

/// Text in one style. Colours are ratatui's names (`red`, `#rrggbb`, an index).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools, reason = "independent text attributes")]
pub struct CellRun {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "no")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub dim: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub underlined: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub reversed: bool,
}

/// A finished frame of a component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Picture {
    Shapes(Drawing),
    Cells(Vec<CellRow>),
}

fn within(numbers: &[f32]) -> Result<(), String> {
    if numbers.iter().all(|n| n.abs() <= MAX_COORD) {
        return Ok(());
    }
    Err(format!("a number beyond ±{MAX_COORD}"))
}

fn printable<'a>(texts: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut left = MAX_TEXT;
    for t in texts {
        if t.chars().any(char::is_control) {
            return Err("text with control characters".into());
        }
        left = left
            .checked_sub(t.chars().count())
            .ok_or_else(|| format!("a line longer than {MAX_TEXT} characters"))?;
    }
    Ok(())
}

impl Shape {
    /// The points it counts for.
    fn points(&self) -> usize {
        match self {
            Shape::Clip(_) => 1,
            Shape::Rect(_) | Shape::Ellipse(_) | Shape::Text(_) => 4,
            Shape::Path(p) => p.points.len(),
            Shape::Mesh(m) => m.vertices.len().max(m.indices.len() / 3),
        }
    }

    fn check(&self, colors: usize) -> Result<(), String> {
        let known = |all: &[Paint]| {
            if all.iter().all(|c| *c as usize <= colors) {
                Ok(())
            } else {
                Err("a colour that is not there".to_owned())
            }
        };
        match self {
            Shape::Clip(c) => within(&[c.x, c.y, c.w, c.h]),
            Shape::Rect(r) => {
                known(&[r.fill, r.stroke])?;
                within(&[r.x, r.y, r.w, r.h, r.width, r.blur, r.angle])
            }
            Shape::Ellipse(e) => {
                known(&[e.fill, e.stroke])?;
                within(&[e.x, e.y, e.rx, e.ry, e.width, e.angle])
            }
            Shape::Path(p) => {
                known(&[p.fill, p.stroke])?;
                within(&[p.width])?;
                p.points.iter().try_for_each(|(x, y)| within(&[*x, *y]))
            }
            Shape::Mesh(m) => {
                let there = |i: &u32| (*i as usize) < m.vertices.len();
                if m.indices.len() % 3 != 0 || !m.indices.iter().all(there) {
                    return Err("a triangle without its corners".into());
                }
                let mut all = m.vertices.iter();
                all.try_for_each(|(x, y, c)| within(&[*x, *y]).and_then(|()| known(&[*c])))
            }
            Shape::Text(t) => {
                known(&[t.color])?;
                within(&[t.x, t.y, t.angle])?;
                if !(1.0..=512.0).contains(&t.size) {
                    return Err("text smaller than 1 or larger than 512 points".into());
                }
                printable(std::iter::once(t.text.as_str()))
            }
        }
    }
}

impl Picture {
    /// The text it travels as.
    pub fn write(&self) -> Result<String, String> {
        let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
        self.check(text.len()).map(|()| text)
    }

    /// Reads and checks what a package sent, so that it cannot stall or crash the app.
    pub fn read(text: &str) -> Result<Self, String> {
        if text.len() > MAX_BYTES {
            return Err(too_large());
        }
        let out: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        out.check(text.len()).map(|()| out)
    }

    fn check(&self, bytes: usize) -> Result<(), String> {
        if bytes > MAX_BYTES {
            return Err(too_large());
        }
        match self {
            Picture::Shapes(d) => {
                let points: usize = d.shapes.iter().map(Shape::points).sum();
                if points > MAX_POINTS {
                    return Err(format!(
                        "the drawing has {points} points, of at most {MAX_POINTS}"
                    ));
                }
                d.shapes.iter().try_for_each(|s| s.check(d.colors.len()))
            }
            Picture::Cells(rows) => rows
                .iter()
                .try_for_each(|r| printable(r.runs.iter().map(|r| r.text.as_str()))),
        }
    }
}

fn too_large() -> String {
    format!("the drawing is larger than {} MiB", MAX_BYTES >> 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Shape {
        Shape::Text(Text {
            x: 1.5,
            y: 2.0,
            angle: 0.0,
            text: t.into(),
            size: 13.0,
            face: Face::Sans,
            italic: false,
            color: 1,
        })
    }

    fn of(shapes: Vec<Shape>) -> Picture {
        Picture::Shapes(Drawing {
            colors: vec!["text".into()],
            shapes,
        })
    }

    #[test]
    fn a_drawing_travels_as_short_arrays_and_comes_back() {
        let all = of(vec![
            Shape::Clip(Clip {
                x: 0.0,
                y: 0.0,
                w: 9.0,
                h: 9.0,
            }),
            text("a \"b\""),
            Shape::Mesh(Mesh {
                vertices: vec![(0.0, 0.0, 1), (1.0, 0.0, 0), (0.0, 1.0, 1)],
                indices: vec![0, 1, 2],
            }),
        ]);
        let sent = all.write().unwrap();
        assert!(sent.contains(r#"{"t":[1.5,2.0,0.0,"a \"b\"",13.0,"s",false,1]}"#));
        assert_eq!(Picture::read(&sent).unwrap(), all);
        let cells = Picture::Cells(vec![CellRow {
            y: 3,
            runs: vec![CellRun {
                text: "hi".into(),
                bold: true,
                ..CellRun::default()
            }],
        }]);
        assert_eq!(Picture::read(&cells.write().unwrap()).unwrap(), cells);
    }

    #[test]
    fn what_could_harm_the_app_is_refused() {
        let mesh = |vertices, indices| Shape::Mesh(Mesh { vertices, indices });
        let path = |points| {
            Shape::Path(Path {
                points,
                closed: false,
                fill: 0,
                stroke: 1,
                width: 1.0,
                side: Side::Middle,
            })
        };
        let sized = |size| match text("a") {
            Shape::Text(t) => Shape::Text(Text { size, ..t }),
            other => other,
        };
        let coloured = match text("a") {
            Shape::Text(t) => Shape::Text(Text { color: 2, ..t }),
            other => other,
        };
        for (bad, why) in [
            (text("\u{1b}[2J"), "control"),
            (text(&"x".repeat(MAX_TEXT + 1)), "longer"),
            (sized(1e6), "512"),
            (sized(f32::NAN), "512"),
            (coloured, "colour"),
            (path(vec![(0.0, 1e9)]), "beyond"),
            (path(vec![(f32::INFINITY, 0.0)]), "beyond"),
            (path(vec![(0.0, 0.0); MAX_POINTS + 1]), "points"),
            (mesh(vec![(0.0, 0.0, 0)], vec![0, 0, 1]), "corners"),
            (mesh(vec![(0.0, 0.0, 0)], vec![0, 0]), "corners"),
        ] {
            let e = of(vec![bad]).write().unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        let run = CellRun {
            text: "\u{7}".into(),
            ..CellRun::default()
        };
        let row = CellRow {
            y: 0,
            runs: vec![run],
        };
        assert!(Picture::Cells(vec![row]).write().is_err());
        assert!(
            Picture::read(&" ".repeat(MAX_BYTES + 1))
                .unwrap_err()
                .contains("8 MiB")
        );
        assert!(Picture::read("{\"shapes\":{}}").is_err());
    }
}
