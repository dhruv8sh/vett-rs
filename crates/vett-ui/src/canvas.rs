//! Direct drawing, for what no other widget can show. Coordinates are cells in the terminal
//! and points on the desktop, from the canvas's top left; anything outside is clipped. A
//! canvas holds at most 2048 operations, texts of at most 1024 characters without control
//! characters, and numbers within ±100 000; more than that is an error.
//!
//! Mouse input arrives as the command-less `input` call, and so do the keys listed in
//! [`canvas`].

use serde_json::{Value, json};

use crate::Role;

/// A `canvas` widget drawing `ops`, taking `keys` while it shows.
#[must_use]
pub fn canvas(ops: Vec<Value>, keys: &[&str]) -> Value {
    json!({ "type": "canvas", "ops": ops, "keys": keys })
}

#[must_use]
pub fn draw_text(x: f32, y: f32, text: impl Into<String>, color: Option<Role>) -> Value {
    json!({ "op": "text", "x": x, "y": y, "text": text.into(), "color": color.map(Role::name) })
}

#[must_use]
pub fn draw_rect(x: f32, y: f32, w: f32, h: f32, color: Option<Role>, fill: bool) -> Value {
    json!({ "op": "rect", "x": x, "y": y, "w": w, "h": h, "color": color.map(Role::name), "fill": fill })
}

#[must_use]
pub fn draw_line(x1: f32, y1: f32, x2: f32, y2: f32, color: Option<Role>) -> Value {
    json!({ "op": "line", "x1": x1, "y1": y1, "x2": x2, "y2": y2, "color": color.map(Role::name) })
}

#[must_use]
pub fn draw_circle(x: f32, y: f32, r: f32, color: Option<Role>, fill: bool) -> Value {
    json!({ "op": "circle", "x": x, "y": y, "r": r, "color": color.map(Role::name), "fill": fill })
}
