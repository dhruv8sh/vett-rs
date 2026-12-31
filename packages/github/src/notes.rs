//! What a load could not get, said next to the rows: a list that lacks a repository must not
//! read as that repository having nothing.

use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};
use vett_ui::s;

/// The notes of a page's last `source`, for the `summary` that follows it.
#[derive(Default)]
pub(crate) struct Notes(Mutex<Vec<String>>);

impl Notes {
    pub(crate) fn set(&self, notes: Vec<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = notes;
    }

    /// For the summary's `notes`.
    pub(crate) fn get(&self) -> Value {
        json!(*self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Notes each warning of `answer`, once: a repository without its `what`.
pub(crate) fn warn(notes: &mut Vec<String>, what: &str, answer: &Value) {
    for w in answer["warnings"].as_array().into_iter().flatten() {
        let what = if w["board"] == true {
            "board status"
        } else {
            what
        };
        let note = format!("no {what} of {}: {}", s(&w["repo"]), s(&w["message"]));
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
}
