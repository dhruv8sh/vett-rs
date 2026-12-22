//! The `canvas` widget's drawing operations: direct drawing for a package that the other
//! widgets cannot serve. Coordinates are the surface's units from the canvas's top left
//! (cells in the terminal, logical pixels on the desktop); whatever falls outside is
//! clipped. Both surfaces take the same operations, and a tree that asks for too much is an
//! error, so a package cannot stall a frontend with one.

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};

/// Operations one canvas may hold.
pub const MAX_CANVAS_OPS: usize = 2048;
/// Characters one `text` operation may hold.
pub const MAX_CANVAS_TEXT: usize = 1024;
/// Keys one canvas may capture.
pub const MAX_CANVAS_KEYS: usize = 64;
/// The largest coordinate or length, either way.
pub const MAX_CANVAS_COORD: f32 = 100_000.0;

/// A color by meaning, so a canvas follows the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasColor {
    Info,
    Success,
    Warning,
    Danger,
    Muted,
    Accent,
}

/// Styled text in a [`CanvasOp::Cells`] row. Colors are ratatui's names (`red`, `#rrggbb`,
/// an index), so what a package drew into a buffer arrives as it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools, reason = "independent text attributes")]
pub struct CellRun {
    pub text: String,
    #[serde(default)]
    pub fg: Option<String>,
    #[serde(default)]
    pub bg: Option<String>,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub dim: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub underlined: bool,
    #[serde(default)]
    pub reversed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum CanvasOp {
    /// Runs of styled text, one after another from the cell `x`, `y`. On the desktop these
    /// are cells of a fixed-width grid, not points.
    Cells { x: f32, y: f32, runs: Vec<CellRun> },
    /// `text` starting at `x`, `y` (its top left).
    Text {
        x: f32,
        y: f32,
        text: String,
        #[serde(default)]
        color: Option<CanvasColor>,
        #[serde(default)]
        bold: bool,
        /// Desktop only: the font size.
        #[serde(default)]
        size: Option<f32>,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        #[serde(default)]
        color: Option<CanvasColor>,
        #[serde(default)]
        fill: bool,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        #[serde(default)]
        color: Option<CanvasColor>,
    },
    Circle {
        x: f32,
        y: f32,
        r: f32,
        #[serde(default)]
        color: Option<CanvasColor>,
        #[serde(default)]
        fill: bool,
    },
}

impl CanvasOp {
    fn check(&self) -> Result<(), String> {
        let numbers: &[f32] = match self {
            CanvasOp::Cells { x, y, .. } => &[*x, *y],
            CanvasOp::Text { x, y, size, .. } => &[*x, *y, size.unwrap_or(1.0)],
            CanvasOp::Rect { x, y, w, h, .. } => &[*x, *y, *w, *h],
            CanvasOp::Line { x1, y1, x2, y2, .. } => &[*x1, *y1, *x2, *y2],
            CanvasOp::Circle { x, y, r, .. } => &[*x, *y, *r],
        };
        if numbers
            .iter()
            .any(|n| !n.is_finite() || n.abs() > MAX_CANVAS_COORD)
        {
            return Err(format!("a number beyond ±{MAX_CANVAS_COORD}"));
        }
        match self {
            CanvasOp::Text { text, .. } => check_text(std::iter::once(text.as_str())),
            CanvasOp::Cells { runs, .. } => check_text(runs.iter().map(|r| r.text.as_str())),
            _ => Ok(()),
        }
    }
}

/// The text of one operation, all its runs together.
fn check_text<'a>(parts: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut total = 0;
    for text in parts {
        total += text.chars().count();
        if total > MAX_CANVAS_TEXT {
            return Err(format!("text longer than {MAX_CANVAS_TEXT} characters"));
        }
        if text.chars().any(char::is_control) {
            return Err("text with control characters".into());
        }
    }
    Ok(())
}

/// Deserializes and checks a canvas's `ops`.
pub fn canvas_ops<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<CanvasOp>, D::Error> {
    let ops = Vec::<CanvasOp>::deserialize(d)?;
    if ops.len() > MAX_CANVAS_OPS {
        return Err(de::Error::custom(format!(
            "a canvas takes at most {MAX_CANVAS_OPS} operations"
        )));
    }
    for (i, op) in ops.iter().enumerate() {
        op.check()
            .map_err(|e| de::Error::custom(format!("operation {i}: {e}")))?;
    }
    Ok(ops)
}

/// Deserializes and checks a canvas's captured `keys`.
pub fn canvas_keys<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let keys = Vec::<String>::deserialize(d)?;
    if keys.len() > MAX_CANVAS_KEYS {
        return Err(de::Error::custom(format!(
            "a canvas captures at most {MAX_CANVAS_KEYS} keys"
        )));
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Debug, Deserialize)]
    struct C {
        #[serde(deserialize_with = "canvas_ops")]
        ops: Vec<CanvasOp>,
    }

    #[test]
    fn operations_are_bounded() {
        let ok: C = serde_json::from_value(json!({ "ops": [
            { "op": "text", "x": 0, "y": 1, "text": "hi" },
            { "op": "rect", "x": 0, "y": 0, "w": 4, "h": 2, "color": "info", "fill": true },
        ]}))
        .unwrap();
        assert_eq!(ok.ops.len(), 2);
        let many = vec![json!({ "op": "line", "x1": 0, "y1": 0, "x2": 1, "y2": 1 }); 2049];
        for bad in [
            json!({ "ops": many }),
            json!({ "ops": [{ "op": "circle", "x": 0, "y": 0, "r": 1e9 }] }),
            json!({ "ops": [{ "op": "text", "x": 0, "y": 0, "text": "\u{1b}[2J" }] }),
            json!({ "ops": [{ "op": "nope" }] }),
            json!({ "ops": [{ "op": "cells", "x": 0, "y": 0, "runs": [{ "text": "\u{1b}" }] }] }),
        ] {
            assert!(serde_json::from_value::<C>(bad).is_err());
        }
    }
}
