//! The command palette (`Ctrl+Shift+P` or `Ctrl+K`): every view and the app's global actions,
//! found by typing.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_tui::app::{App, ViewId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    View(ViewId),
    Tab(usize),
    /// A key sent to the TUI app, as if pressed.
    Key(KeyEvent),
    ToggleSidebar,
    ToggleTerminal,
    NewShell,
    /// Settings › Workflows.
    Workflows,
    /// Settings › Bug reports.
    BugReports,
}

pub struct Item {
    pub label: String,
    pub hint: String,
    pub action: Action,
}

#[allow(clippy::too_many_lines)] // a flat table of entries
pub fn items(app: Option<&App>) -> Vec<Item> {
    let key = |c| Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    let mut out: Vec<Item> = match app {
        Some(app) => app
            .tabs()
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let hint = t.shortcut.map(|c| c.to_string()).unwrap_or_default();
                let prefix = if t.is_custom() {
                    "Go to tab "
                } else {
                    "Go to "
                };
                Item {
                    label: format!("{prefix}{}", t.title),
                    hint,
                    action: Action::Tab(i),
                }
            })
            .collect(),
        None => ViewId::ALL
            .iter()
            .enumerate()
            .map(|(i, v)| Item {
                label: format!("Go to {}", v.title()),
                hint: ["1", "2", "3", "4", "5", "6", "7", "8", "9"][i].to_string(),
                action: Action::View(*v),
            })
            .collect(),
    };
    out.extend([
        Item {
            label: "Save view as custom tab".into(),
            hint: "T".into(),
            action: key('T'),
        },
        Item {
            label: "Tab: edit current".into(),
            hint: "E".into(),
            action: key('E'),
        },
        Item {
            label: "Tab: delete current".into(),
            hint: "X".into(),
            action: key('X'),
        },
        Item {
            label: "Workflows: manage".into(),
            hint: String::new(),
            action: Action::Workflows,
        },
        Item {
            label: "Workflows (copy, paste, export, import, switch)".into(),
            hint: "W".into(),
            action: key('W'),
        },
        Item {
            label: "Bug reports: show".into(),
            hint: String::new(),
            action: Action::BugReports,
        },
        Item {
            label: "Bug report: capture now".into(),
            hint: "!".into(),
            action: key('!'),
        },
        Item {
            label: "Refresh this view".into(),
            hint: "r".into(),
            action: key('r'),
        },
        Item {
            label: "Focus on projects".into(),
            hint: "F".into(),
            action: key('F'),
        },
        Item {
            label: "Show keyboard shortcuts".into(),
            hint: "?".into(),
            action: key('?'),
        },
        Item {
            label: "Toggle sidebar".into(),
            hint: "Ctrl+B".into(),
            action: Action::ToggleSidebar,
        },
        Item {
            label: "Toggle terminal".into(),
            hint: "Ctrl+`".into(),
            action: Action::ToggleTerminal,
        },
        Item {
            label: "New shell in the terminal".into(),
            hint: String::new(),
            action: Action::NewShell,
        },
        Item {
            label: "Quit".into(),
            hint: "q".into(),
            action: key('q'),
        },
    ]);
    out
}

/// Whether `query`'s characters appear in `label` in order (case ignored), and how tightly:
/// lower is better. `None`: no match.
pub fn score(query: &str, label: &str) -> Option<usize> {
    let label: Vec<char> = label.to_lowercase().chars().collect();
    let mut at = 0;
    let mut first = None;
    let mut last = 0;
    for q in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let i = at + label[at..].iter().position(|&c| c == q)?;
        first.get_or_insert(i);
        last = i;
        at = i + 1;
    }
    Some(first.map_or(0, |f| last - f + f / 4))
}

/// The items matching `query`, best first.
pub fn filter<'a>(items: &'a [Item], query: &str) -> Vec<&'a Item> {
    let mut hits: Vec<(usize, usize, &Item)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| score(query, &it.label).map(|s| (s, i, it)))
        .collect();
    hits.sort_by_key(|&(s, i, _)| (s, i));
    hits.into_iter().map(|(_, _, it)| it).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matches_in_order_and_ranks_tight_ones_first() {
        assert!(score("rev", "Go to Reviews").is_some());
        assert!(score("vr", "Go to Reviews").is_none());
        let items = items(None);
        let hits = filter(&items, "rev");
        assert_eq!(hits[0].action, Action::View(ViewId::Reviews));
        assert_eq!(filter(&items, "").len(), items.len());
        assert!(filter(&items, "zzz").is_empty());
    }
}
