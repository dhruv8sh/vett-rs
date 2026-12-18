//! Human-readable and replayable steps derived from a bundle's raw events.

use super::{TraceEvent, TraceKind};

/// Actions that change the tab; the following `navigation` event says where.
const TAB_ACTIONS: &[&str] = &[
    "switch_tab",
    "next_tab",
    "prev_tab",
    "open_tab",
    "tab_shortcut",
];

/// One replayable user step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReproStep {
    /// Select a tab by id (`view`: its base view when known).
    OpenTab { id: String, view: Option<String> },
    /// Press a key (`Enter`, `Ctrl+x`, `j`).
    Key(String),
    /// Type into a field; `shape` is the redacted skeleton.
    Text { field: String, shape: String },
    /// Something recorded that cannot be replayed (mouse, unknown input).
    Unreplayable(String),
}

fn is_tab_action(ev: &TraceKind) -> bool {
    matches!(ev, TraceKind::Action { action, .. } if TAB_ACTIONS.contains(&action.as_str()))
}

/// The user-facing steps, in order, with noise (http, stream, messages, effects) dropped.
#[must_use]
pub fn repro_steps(events: &[TraceEvent]) -> Vec<ReproStep> {
    let mut out: Vec<ReproStep> = Vec::new();
    for (i, ev) in events.iter().enumerate() {
        match &ev.kind {
            TraceKind::Action { .. } if is_tab_action(&ev.kind) => {
                // Replaced by the navigation event right after it (if any).
                if !matches!(
                    events.get(i + 1).map(|e| &e.kind),
                    Some(TraceKind::Navigation { .. })
                ) && let TraceKind::Action { key, .. } = &ev.kind
                {
                    out.push(ReproStep::Key(key.clone()));
                }
            }
            TraceKind::Action { key, .. } => out.push(ReproStep::Key(key.clone())),
            TraceKind::Navigation { to, to_view, .. } => out.push(ReproStep::OpenTab {
                id: to.clone(),
                view: to_view.clone(),
            }),
            TraceKind::Text { field, shape, .. } => {
                if let Some(ReproStep::Text { field: f, shape: s }) = out.last_mut()
                    && f == field
                {
                    s.clone_from(shape);
                } else {
                    out.push(ReproStep::Text {
                        field: field.clone(),
                        shape: shape.clone(),
                    });
                }
            }
            TraceKind::Input { input, .. } => out.push(if input == "<text>" {
                ReproStep::Unreplayable("typed text (field unknown, old bundle)".into())
            } else if input.contains('@') {
                ReproStep::Unreplayable(format!("mouse {input}"))
            } else {
                ReproStep::Key(input.clone())
            }),
            _ => {}
        }
    }
    out
}

fn describe(step: &ReproStep) -> String {
    match step {
        ReproStep::OpenTab { id, view } => match view {
            Some(v) => format!("Open tab \"{id}\" (base {v})"),
            None => format!("Open tab \"{id}\""),
        },
        ReproStep::Key(k) => format!("Press {k}"),
        ReproStep::Text { field, shape } => {
            format!(
                "Type into {field}: {}",
                if shape.is_empty() { "<empty>" } else { shape }
            )
        }
        ReproStep::Unreplayable(w) => format!("({w})"),
    }
}

/// Numbered-free, run-length collapsed prose steps ("Press Down x3").
#[must_use]
pub fn derive_steps(events: &[TraceEvent]) -> Vec<String> {
    let mut lines: Vec<(String, usize)> = Vec::new();
    for ev in events {
        // Action steps keep their resolved name: "Press Enter -> open pr".
        let text = match &ev.kind {
            TraceKind::Action {
                key, action, view, ..
            } if !is_tab_action(&ev.kind) => Some(format!(
                "Press {key} -> {} (in {view})",
                action.replace('_', " ")
            )),
            _ => None,
        };
        let step = if let Some(t) = text {
            Some(t)
        } else {
            let one = repro_steps(std::slice::from_ref(ev));
            // A tab action alone (no navigation) is described as a plain key press.
            one.first().map(describe)
        };
        let Some(step) = step else { continue };
        // Tab actions are replaced by the navigation that follows them.
        if matches!(&ev.kind, TraceKind::Action { .. }) && is_tab_action(&ev.kind) {
            continue;
        }
        match lines.last_mut() {
            Some((l, n)) if *l == step && !step.starts_with("Type into") => *n += 1,
            _ => lines.push((step, 1)),
        }
    }
    merge_text(lines)
}

/// Keeps only the last of consecutive same-field text steps.
fn merge_text(lines: Vec<(String, usize)>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (l, n) in lines {
        if n > 1 {
            out.push(format!("{l} x{n}"));
        } else if l.starts_with("Type into ")
            && out.last().is_some_and(|p| {
                p.starts_with("Type into ") && p.split(':').next() == l.split(':').next()
            })
        {
            *out.last_mut().expect("checked") = l;
        } else {
            out.push(l);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::TraceSource;

    fn ev(kind: TraceKind) -> TraceEvent {
        TraceEvent {
            seq: 0,
            at_ms: 0,
            source: TraceSource::Tui,
            kind,
        }
    }
    fn action(key: &str, a: &str) -> TraceKind {
        TraceKind::Action {
            key: key.into(),
            action: a.into(),
            view: "prs".into(),
            tab: None,
        }
    }

    #[test]
    fn steps_skip_noise_and_fold_tab_switches() {
        let events = vec![
            ev(TraceKind::Http {
                method: "GET".into(),
                path: "/x".into(),
                status: Some(200),
                duration_ms: 1,
                error: None,
            }),
            ev(TraceKind::Msg {
                name: "Loaded".into(),
                detail: None,
            }),
            ev(action("3", "switch_tab")),
            ev(TraceKind::Navigation {
                from: "builtin".into(),
                to: "ts-prs".into(),
                to_view: Some("prs".into()),
            }),
            ev(action("/", "open_filter")),
            ev(TraceKind::Text {
                field: "filter:prs".into(),
                len: 2,
                shape: "is:draft".into(),
            }),
            ev(TraceKind::Text {
                field: "filter:prs".into(),
                len: 3,
                shape: "is:draft <text>".into(),
            }),
            ev(action("Down", "move_down")),
            ev(action("Down", "move_down")),
            ev(action("Enter", "open_pr")),
        ];
        let steps = derive_steps(&events);
        assert_eq!(steps[0], "Open tab \"ts-prs\" (base prs)");
        assert_eq!(steps[2], "Type into filter:prs: is:draft <text>");
        assert!(steps[3].ends_with("x2"), "{steps:?}");
        assert_eq!(steps.last().unwrap(), "Press Enter -> open pr (in prs)");
        assert_eq!(steps.len(), 5, "{steps:?}");
        let repro = repro_steps(&events);
        assert!(matches!(repro[0], ReproStep::OpenTab { .. }));
    }

    #[test]
    fn old_input_events_still_yield_steps() {
        let events = vec![
            ev(TraceKind::Input {
                surface: "tui".into(),
                input: "Enter".into(),
            }),
            ev(TraceKind::Input {
                surface: "tui".into(),
                input: "<text>".into(),
            }),
        ];
        let steps = derive_steps(&events);
        assert_eq!(steps[0], "Press Enter");
        assert!(steps[1].contains("old bundle"));
    }
}
