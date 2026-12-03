//! The **Who** and **Context** rows shared by the start dialogs (the task launch form and the
//! review start dialog): a picker over the project's profiles and personas, and the removal of
//! context items (the API has no per-item exclusion, so removing an item that a profile or a
//! setting added turns the defaults off and names the rest explicitly).

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph};
use vett_api::{ContextItemDto, ErrorBody, SelectionCatalogDto, SelectionRequestDto};

use crate::widgets::modal::option_rects;

/// The project's profiles and personas, as far as they are known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Catalog {
    Loading,
    Ready(SelectionCatalogDto),
    Failed(String),
}

/// What a picker entry selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// No profile or persona named: the project's defaults apply.
    None,
    Profile(String),
    Persona(String),
}

/// One row of the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    pub choice: Choice,
    /// Why the file cannot be used; such an entry cannot be picked.
    pub error: Option<String>,
}

/// The Who row of a start dialog: the catalog, the selection being built, the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    /// The project (id) whose catalog this is.
    pub project: String,
    pub catalog: Catalog,
    /// What the dialog sends: the Who row sets `profile`/`persona`, the Context row
    /// `context`/`no_context_defaults`.
    pub selection: SelectionRequestDto,
    /// The open picker's cursor.
    pub picker: Option<usize>,
}

/// What a key in the open picker did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerKey {
    /// Moved, or ignored.
    Stay,
    /// Closed without a change.
    Closed,
    /// Closed with a new profile or persona: resolve again.
    Changed,
    /// The entry cannot be picked (its error).
    Refused(String),
}

impl Who {
    pub fn new(project: &str) -> Self {
        Self {
            project: project.to_string(),
            catalog: Catalog::Loading,
            selection: SelectionRequestDto::default(),
            picker: None,
        }
    }

    /// The catalog of `project` arrived.
    pub fn on_catalog(&mut self, project: &str, result: Result<SelectionCatalogDto, ErrorBody>) {
        if self.project != project {
            return;
        }
        self.catalog = match result {
            Ok(catalog) => Catalog::Ready(catalog),
            Err(e) => Catalog::Failed(crate::msg::describe(&e)),
        };
    }

    /// `none`, then the profiles, then the personas; shadowed entries are left out.
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries = vec![Entry {
            label: "none (defaults)".to_string(),
            choice: Choice::None,
            error: None,
        }];
        if let Catalog::Ready(catalog) = &self.catalog {
            let shown = |e: &&vett_api::SelectionEntryDto| !e.shadowed;
            for e in catalog.profiles.iter().filter(shown) {
                entries.push(Entry {
                    label: format!("profile {} ({})", e.name, e.origin),
                    choice: Choice::Profile(e.name.clone()),
                    error: e.error.clone(),
                });
            }
            for e in catalog.personas.iter().filter(shown) {
                entries.push(Entry {
                    label: format!("persona {} ({})", e.name, e.origin),
                    choice: Choice::Persona(e.name.clone()),
                    error: e.error.clone(),
                });
            }
        }
        entries
    }

    fn choice(&self) -> Choice {
        match (&self.selection.profile, &self.selection.persona) {
            (Some(p), _) => Choice::Profile(p.clone()),
            (None, Some(p)) => Choice::Persona(p.clone()),
            (None, None) => Choice::None,
        }
    }

    /// The row's text.
    pub fn label(&self) -> String {
        match self.choice() {
            Choice::None => "none (defaults)".to_string(),
            Choice::Profile(p) => format!("profile {p}"),
            Choice::Persona(p) => format!("persona {p}"),
        }
    }

    /// Opens the picker at the current choice; `Err` says why it cannot open yet.
    pub fn open(&mut self) -> Result<(), String> {
        match &self.catalog {
            Catalog::Loading => Err("still loading the profiles and personas…".to_string()),
            Catalog::Failed(e) => Err(format!("cannot list the profiles and personas: {e}")),
            Catalog::Ready(_) => {
                let current = self.choice();
                let cursor = self
                    .entries()
                    .iter()
                    .position(|e| e.choice == current)
                    .unwrap_or(0);
                self.picker = Some(cursor);
                Ok(())
            }
        }
    }

    /// A key while the picker is open.
    pub fn picker_key(&mut self, key: KeyEvent) -> PickerKey {
        let Some(cursor) = self.picker else {
            return PickerKey::Stay;
        };
        let entries = self.entries();
        match key.code {
            KeyCode::Esc => {
                self.picker = None;
                PickerKey::Closed
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.picker = Some((cursor + 1).min(entries.len().saturating_sub(1)));
                PickerKey::Stay
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.picker = Some(cursor.saturating_sub(1));
                PickerKey::Stay
            }
            KeyCode::Enter => {
                let Some(entry) = entries.get(cursor) else {
                    return PickerKey::Stay;
                };
                if let Some(error) = &entry.error {
                    return PickerKey::Refused(format!("{}: {error}", entry.label));
                }
                self.picker = None;
                if entry.choice == self.choice() {
                    return PickerKey::Closed;
                }
                let (profile, persona) = match &entry.choice {
                    Choice::None => (None, None),
                    Choice::Profile(p) => (Some(p.clone()), None),
                    Choice::Persona(p) => (None, Some(p.clone())),
                };
                self.selection.profile = profile;
                self.selection.persona = persona;
                PickerKey::Changed
            }
            _ => PickerKey::Stay,
        }
    }

    /// The wheel over the open picker.
    pub fn wheel(&mut self, down: bool) {
        let len = self.entries().len();
        if let Some(cursor) = self.picker.as_mut() {
            *cursor = if down {
                (*cursor + 1).min(len.saturating_sub(1))
            } else {
                cursor.saturating_sub(1)
            };
        }
    }
}

/// Whether the user may remove a context item of `origin` in a start dialog.
fn removable(origin: &str) -> bool {
    origin == "flag" || origin == "default" || origin.starts_with("profile:")
}

/// Removes context item `index` of `items` (the resolved context) from `selection`. A `flag`
/// item is dropped from the explicit context; a profile or default item cannot be excluded on
/// its own, so the defaults are turned off and every other removable item becomes explicit.
pub fn remove_context(
    selection: &mut SelectionRequestDto,
    items: &[ContextItemDto],
    index: usize,
) -> Result<(), String> {
    let Some(item) = items.get(index) else {
        return Err("no context item selected".to_string());
    };
    if !removable(&item.origin) {
        return Err(format!(
            "{} ({}) is not removable here",
            item.path, item.origin
        ));
    }
    if item.origin == "flag" {
        selection.context.retain(|p| *p != item.path);
        return Ok(());
    }
    let mut context: Vec<String> = Vec::new();
    for (i, other) in items.iter().enumerate() {
        if i != index && removable(&other.origin) && !context.contains(&other.path) {
            context.push(other.path.clone());
        }
    }
    selection.no_context_defaults = true;
    selection.context = context;
    Ok(())
}

/// The Context row's spans: each item with its origin, the one at `cursor` highlighted when
/// the row is focused.
pub fn context_spans(items: &[ContextItemDto], cursor: usize, focused: bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if items.is_empty() {
        spans.push(Span::from("none (a: add files)").dim());
    }
    for (i, item) in items.iter().enumerate() {
        let s = Span::from(format!("{} ({})", item.path, item.origin));
        spans.push(if focused && i == cursor {
            s.reversed()
        } else {
            s
        });
        spans.push(Span::from(" "));
    }
    spans
}

/// Draws the open picker over `area`; returns its clickable rows.
pub fn render_picker(who: &Who, frame: &mut Frame, area: Rect) -> Vec<(Rect, usize)> {
    let Some(cursor) = who.picker else {
        return Vec::new();
    };
    let [title, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
    frame.render_widget(
        Paragraph::new(Line::from(
            "Who runs it: a profile or a persona (enter picks, esc goes back)".dim(),
        )),
        title,
    );
    let entries = who.entries();
    let items: Vec<ListItem> = entries
        .iter()
        .map(|e| match &e.error {
            Some(error) => ListItem::new(Line::from(vec![
                Span::from(e.label.clone()).dim(),
                Span::from(format!("  unusable: {error}")).red(),
            ])),
            None => ListItem::new(e.label.clone()),
        })
        .collect();
    let list = List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(cursor));
    frame.render_stateful_widget(list, list_area, &mut state);
    option_rects(list_area, state.offset(), entries.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, origin: &str) -> ContextItemDto {
        ContextItemDto {
            path: path.into(),
            origin: origin.into(),
        }
    }

    #[test]
    fn removing_a_flag_keeps_the_defaults_and_generated_items_stay() {
        let items = [
            item("a", "flag"),
            item("b", "default"),
            item("diff", "generated"),
        ];
        let mut sel = SelectionRequestDto {
            context: vec!["a".into()],
            ..Default::default()
        };
        remove_context(&mut sel, &items, 0).unwrap();
        assert!(sel.context.is_empty() && !sel.no_context_defaults);
        let mut sel = SelectionRequestDto::default();
        assert!(remove_context(&mut sel, &items, 2).is_err());
        remove_context(&mut sel, &items, 1).unwrap();
        assert!(sel.no_context_defaults);
        assert_eq!(sel.context, ["a"]);
    }
}
