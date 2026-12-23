//! A form's on-screen state that is not its values: which field has focus, the text cursor,
//! the option cursor of a `multi`, an open `select` list. Values live in vett-view
//! ([`vett_view::TabView::form_set`]).

use std::collections::BTreeMap;
use std::ops::Range;

use serde_json::{Map, Value as Json};

use super::widget::{FieldKind, FormFieldSpec, TuiWidget};

/// Something focus can land on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focusable {
    pub form: String,
    pub target: Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The field at this index of the form's `fields`.
    Field(usize),
    Submit,
}

/// An open `select` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Popup {
    pub form: String,
    pub key: String,
    pub cursor: usize,
}

/// The UI state of every form of one tab instance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormUi {
    /// Index into [`focusables`]; `None`: keys go to the view.
    pub focus: Option<usize>,
    /// Text cursor (in chars) per `(form, key)`.
    pub cursors: BTreeMap<(String, String), usize>,
    /// Option cursor of a `multi` per `(form, key)`.
    pub options: BTreeMap<(String, String), usize>,
    pub popup: Option<Popup>,
    /// The first row shown of each text the wheel scrolled, by [`Click::Scroll`]'s key.
    ///
    /// [`Click::Scroll`]: super::mouse::Click::Scroll
    pub scrolls: BTreeMap<String, u16>,
    /// The last refused value or submit, per form, shown under it.
    pub errors: BTreeMap<String, String>,
    /// Forms shown now (focus moves into a form when it appears).
    pub seen: Vec<String>,
}

/// Every focus target of `tree`, in drawing order.
pub fn focusables(tree: &TuiWidget) -> Vec<Focusable> {
    let mut out = Vec::new();
    for f in tree.forms() {
        if let TuiWidget::Form { id, fields, .. } = f {
            for i in 0..fields.len() {
                out.push(Focusable {
                    form: id.clone(),
                    target: Target::Field(i),
                });
            }
            out.push(Focusable {
                form: id.clone(),
                target: Target::Submit,
            });
        }
    }
    out
}

impl FormUi {
    /// The focused target, if any.
    pub fn focused(&self, tree: &TuiWidget) -> Option<Focusable> {
        self.focus.and_then(|i| focusables(tree).get(i).cloned())
    }

    /// Whether `form`'s target `t` has focus.
    pub fn is_focused(&self, tree: &TuiWidget, form: &str, t: Target) -> bool {
        self.focused(tree)
            .is_some_and(|f| f.form == form && f.target == t)
    }

    /// Keeps focus in range after a re-render; gives focus to a form appearing for the first
    /// time.
    pub fn sync(&mut self, tree: &TuiWidget) {
        let all = focusables(tree);
        // A form that was closed takes focus again when it is opened again.
        self.seen.retain(|id| all.iter().any(|f| &f.form == id));
        if all.is_empty() {
            self.focus = None;
            self.popup = None;
            return;
        }
        if let Some(f) = self.focus
            && f >= all.len()
        {
            self.focus = Some(all.len() - 1);
        }
        for form in tree.forms() {
            if let TuiWidget::Form { id, .. } = form
                && !self.seen.contains(id)
            {
                self.seen.push(id.clone());
                if self.focus.is_none() {
                    self.focus = all.iter().position(|f| &f.form == id);
                }
            }
        }
    }

    /// Moves focus by `delta` (wrapping).
    pub fn cycle(&mut self, tree: &TuiWidget, forward: bool) {
        let n = focusables(tree).len();
        if n == 0 {
            return;
        }
        self.popup = None;
        self.focus = Some(match (self.focus, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
    }

    pub fn cursor(&self, form: &str, key: &str, text: &str) -> usize {
        self.cursors
            .get(&(form.to_owned(), key.to_owned()))
            .copied()
            .unwrap_or(text.chars().count())
            .min(text.chars().count())
    }

    /// [`FormUi::cursor`] of an `area`, which starts at the top so that its text shows.
    pub fn area_cursor(&self, form: &str, key: &str, text: &str) -> usize {
        let at = self.cursors.get(&(form.to_owned(), key.to_owned()));
        at.copied().unwrap_or(0).min(text.chars().count())
    }

    pub fn set_cursor(&mut self, form: &str, key: &str, at: usize) {
        self.cursors.insert((form.to_owned(), key.to_owned()), at);
    }

    pub fn option(&self, form: &str, key: &str) -> usize {
        self.options
            .get(&(form.to_owned(), key.to_owned()))
            .copied()
            .unwrap_or(0)
    }
}

/// The form widget `id` in `tree`: its fields.
pub fn form_fields<'a>(tree: &'a TuiWidget, id: &str) -> Option<&'a [FormFieldSpec]> {
    tree.forms().into_iter().find_map(|f| match f {
        TuiWidget::Form { id: i, fields, .. } if i == id => Some(fields.as_slice()),
        _ => None,
    })
}

/// A field's current value: what was set, else its `value`, else empty for its kind.
pub fn field_value(values: &Map<String, Json>, f: &FormFieldSpec) -> Json {
    if let Some(v) = values.get(&f.key) {
        return v.clone();
    }
    if let Some(v) = &f.value {
        return v.clone();
    }
    match f.kind {
        FieldKind::Text | FieldKind::Area | FieldKind::Secret => Json::String(String::new()),
        FieldKind::Select => Json::String(f.options.first().cloned().unwrap_or_default()),
        FieldKind::Check => Json::Bool(false),
        FieldKind::Multi => Json::Array(Vec::new()),
    }
}

/// The chars of the line of `text` that char `at` is in, without its line break.
pub fn line_of(text: &str, at: usize) -> Range<usize> {
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len());
    let start = chars[..at].iter().rposition(|c| *c == '\n');
    let end = chars[at..].iter().position(|c| *c == '\n');
    start.map_or(0, |i| i + 1)..end.map_or(chars.len(), |i| at + i)
}

/// Char `at`'s place on the line below (`down`) or above; `None`: there is no such line.
pub fn next_line(text: &str, at: usize, down: bool) -> Option<usize> {
    let here = line_of(text, at);
    let to = if down {
        (here.end < text.chars().count()).then_some(here.end + 1)
    } else {
        here.start.checked_sub(1)
    }?;
    let line = line_of(text, to);
    Some((line.start + at - here.start).min(line.end))
}

/// Inserts `c` at char index `at`.
pub fn insert_char(s: &str, at: usize, c: char) -> String {
    let mut out: String = s.chars().take(at).collect();
    out.push(c);
    out.extend(s.chars().skip(at));
    out
}

/// Removes the char at index `at` (if any).
pub fn remove_char(s: &str, at: usize) -> String {
    s.chars()
        .enumerate()
        .filter(|(i, _)| *i != at)
        .map(|(_, c)| c)
        .collect()
}
