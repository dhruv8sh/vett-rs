//! What a key meant, for the flight recorder: the named text field it typed into, or the
//! action it ran. Typed text is never recorded; query fields keep only a redacted skeleton.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_api::flow::TabBaseView;
use vett_api::query::query_shape;
use vett_api::trace::{TraceKind, TraceSource, redact_input};
use vett_client::TraceTap;

use crate::app::{App, Modal};
use crate::effect::Effect;
use crate::tabs::from_view;
use crate::views;

/// A text box that was taking keystrokes when a key arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    /// The query language of the field, when it holds a query (`None`: plain text).
    pub base: Option<TabBaseView>,
    pub query_like: bool,
}

/// Facts about the app taken before a message is applied.
#[derive(Debug, Clone)]
pub struct StepCtx {
    pub field: Option<Field>,
    pub view: String,
    pub modal: Option<&'static str>,
    pub tab: Option<String>,
}

/// Snapshot of where the next key will land.
pub fn before(app: &mut App) -> StepCtx {
    let modal = app.modal.as_ref().map(modal_name);
    let field = text_field(app);
    StepCtx {
        field,
        view: from_view(app.view).as_str().to_string(),
        modal,
        tab: app.active_tab.clone(),
    }
}

/// Short stable name of a modal.
#[must_use]
pub fn modal_name(m: &Modal) -> &'static str {
    match m {
        Modal::Help(_) => "help",
        Modal::Confirm { .. } => "confirm",
        Modal::Picker { .. } => "picker",
        Modal::Notice(_) => "notice",
        Modal::Input { .. } => "milestone-form",
        Modal::LinkInput { .. } => "link-input",
        Modal::LabelPicker { .. } => "label-picker",
        Modal::FocusProjects(_) => "focus-projects",
        Modal::Launch(_) => "launch",
        Modal::ReviewStart(_) => "review-start",
        Modal::NewTask(_) => "new-task",
        Modal::GraphInput { .. } => "graph-input",
        Modal::Author(_) => "author",
        Modal::CaptureInput(_) => "capture-note",
        Modal::CaptureSaved(_) => "capture-saved",
        Modal::TabQueryPicker { .. } => "tab-query-picker",
        Modal::SaveTabForm(_) => "tab-form",
        Modal::TabRepoPicker { .. } => "tab-repo-picker",
        Modal::WorkflowInput { .. } => "workflow-input",
    }
}

fn text_field(app: &mut App) -> Option<Field> {
    if let Some(m) = &app.modal {
        return modal_field(m);
    }
    if crate::workflows::editor_active(app) {
        return Some(plain("workflow-json"));
    }
    if app.reviews.editor.is_some() {
        return Some(plain("editor:review-draft"));
    }
    if app.settings.editor.is_some() {
        return Some(plain("editor:setting"));
    }
    let view = from_view(app.view);
    let pane = if app.view == crate::app::ViewId::Reviews {
        match app.reviews.focus {
            views::reviews::Pane::Requests => "-requests",
            views::reviews::Pane::Runs => "-runs",
        }
    } else {
        ""
    };
    views::filter_mut(app)
        .filter(|f| f.is_editing())
        .map(|_| Field {
            name: format!("filter:{}{pane}", view.as_str()),
            base: Some(view),
            query_like: true,
        })
}

fn plain(name: &str) -> Field {
    Field {
        name: name.to_string(),
        base: None,
        query_like: false,
    }
}

fn modal_field(m: &Modal) -> Option<Field> {
    match m {
        Modal::SaveTabForm(f) => match f.focus {
            0 => Some(plain("tab-title")),
            1 => Some(plain("tab-position")),
            3 => Some(Field {
                name: "tab-query".into(),
                base: f.base_view,
                query_like: true,
            }),
            4 => Some(plain("tab-shortcut")),
            _ => None,
        },
        Modal::WorkflowInput { kind, .. } => Some(plain(match kind {
            crate::workflows::WorkflowInputKind::Paste => "workflow-json",
            crate::workflows::WorkflowInputKind::Import => "workflow-import-path",
            crate::workflows::WorkflowInputKind::Export => "workflow-export-path",
            crate::workflows::WorkflowInputKind::SaveAs => "workflow-name",
        })),
        Modal::Input { .. }
        | Modal::LinkInput { .. }
        | Modal::Launch(_)
        | Modal::ReviewStart(_)
        | Modal::NewTask(_)
        | Modal::GraphInput { .. }
        | Modal::Author(_)
        | Modal::CaptureInput(_) => Some(plain(&format!("modal:{}", modal_name(m)))),
        _ => None,
    }
}

/// The current text of `field` (for fields the app can report), else `None`.
fn content(app: &mut App, field: &Field) -> Option<String> {
    if field.name.starts_with("filter:") {
        return views::filter_mut(app).map(|f| f.text().to_string());
    }
    match (&app.modal, field.name.as_str()) {
        (Some(Modal::SaveTabForm(f)), "tab-query") => Some(f.query.value().to_string()),
        _ => None,
    }
}

/// Per-tab state for a bundle: the active tab's filter shape, cursor and row count, and the
/// saved state of its base tab (so a custom tab leaking into its base shows up).
#[must_use]
pub fn tab_state(app: &App) -> serde_json::Value {
    let base = from_view(app.view);
    let shapes = |texts: Vec<String>| -> Vec<String> {
        texts.iter().map(|t| query_shape(t, Some(base))).collect()
    };
    let pane = crate::script::primary_pane(app.view);
    let id = app.active_tab_label();
    let mut out = serde_json::json!({
        "active": {
            "tab": id,
            "base": base.as_str(),
            "filter_shape": shapes(views::view_filter_texts(app, app.view)),
            "cursor": views::pane_cursor(app, pane),
            "rows": crate::tabs::current_view_count(app),
        }
    });
    if app.active_tab.is_some() {
        let key = format!("builtin:{:?}", app.view);
        out["base_tab"] = serde_json::json!({
            "tab": key,
            "filter_shape": app.tab_view_state.get(&key).map(|s| shapes(s.filter_texts())),
        });
    }
    out
}

/// Replaces `<text>` in a shape with a harmless word, to retype it in a replay.
#[must_use]
pub fn replay_text(shape: &str) -> String {
    shape.replace("<text>", "zz")
}

/// A plain printable character or Backspace typed into a field.
fn is_typing(key: &KeyEvent) -> bool {
    let chord = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    !chord && matches!(key.code, KeyCode::Char(_) | KeyCode::Backspace)
}

/// Records `key` into `tap`: a coalesced `text` event when it typed into a named field,
/// else an `action` event naming what it ran.
pub fn record_key(
    tap: &TraceTap,
    app: &mut App,
    key: &KeyEvent,
    ctx: &StepCtx,
    effects: &[Effect],
) {
    if let Some(field) = ctx.field.as_ref().filter(|_| is_typing(key)) {
        let (len, shape) = if let Some(text) = content(app, field) {
            let shape = if field.query_like {
                query_shape(&text, field.base)
            } else {
                "<text>".to_string()
            };
            (text.chars().count(), shape)
        } else {
            let prev = match tap.last_kind() {
                Some(TraceKind::Text { field: f, len, .. }) if f == field.name => len,
                _ => 0,
            };
            let len = if key.code == KeyCode::Backspace {
                prev.saturating_sub(1)
            } else {
                prev + 1
            };
            (len, "<text>".to_string())
        };
        let name = field.name.clone();
        tap.record_or_update_last(
            TraceSource::Tui,
            TraceKind::Text {
                field: name.clone(),
                len,
                shape,
            },
            |k| matches!(k, TraceKind::Text { field, .. } if *field == name),
        );
        return;
    }
    let action = action_label(app, key, ctx, effects);
    // A command key is recorded as pressed; anything unlabelled might be text into a box we
    // do not know, so it goes through the redactor.
    let key_name = if action == "key" {
        redact_input(&crate::capture::raw_key_name(key).unwrap_or_default())
    } else {
        crate::capture::raw_key_name(key).unwrap_or_default()
    };
    let view = ctx
        .modal
        .map_or_else(|| ctx.view.clone(), |m| format!("{}+modal:{m}", ctx.view));
    tap.record(
        TraceSource::Tui,
        TraceKind::Action {
            key: key_name,
            action,
            view,
            tab: ctx.tab.clone(),
        },
    );
}

/// The stable action label of a key: a keymap lookup, else what the key opened, else the first
/// effect it produced, else `key`.
fn action_label(app: &App, key: &KeyEvent, ctx: &StepCtx, effects: &[Effect]) -> String {
    if let Some(f) = &ctx.field {
        let _ = f;
        return match key.code {
            KeyCode::Enter => "submit_field",
            KeyCode::Esc => "cancel_field",
            KeyCode::Tab | KeyCode::Down => "next_field",
            KeyCode::BackTab | KeyCode::Up => "prev_field",
            _ => "key",
        }
        .to_string();
    }
    if let Some(m) = ctx.modal {
        let opened = app.modal.as_ref().map(modal_name);
        return match key.code {
            KeyCode::Enter => format!("confirm_{m}"),
            KeyCode::Esc => format!("dismiss_{m}"),
            KeyCode::Char('y') => format!("yes_{m}"),
            KeyCode::Char('n') => format!("no_{m}"),
            _ if opened != Some(m) => opened.map_or_else(
                || "key".to_string(),
                |o| format!("open_{}", o.replace('-', "_")),
            ),
            _ => "key".to_string(),
        };
    }
    if let Some(g) = global_action(key) {
        return g.to_string();
    }
    if let Some(m) = app.modal.as_ref() {
        return format!("open_{}", modal_name(m).replace('-', "_"));
    }
    if let Some(fx) = effects.first() {
        return effect_name(fx);
    }
    if key.code == KeyCode::Enter {
        return "activate".to_string();
    }
    "key".to_string()
}

fn effect_name(fx: &Effect) -> String {
    let dbg = format!("{fx:?}");
    let head = dbg.split([' ', '{', '(']).next().unwrap_or("effect");
    let mut out = String::new();
    for (i, c) in head.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// Global keys of [`crate::app`]'s `on_key`, by name.
fn global_action(key: &KeyEvent) -> Option<&'static str> {
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    Some(match key.code {
        KeyCode::Char(c @ '1'..='9') if alt => {
            let _ = c;
            "switch_tab"
        }
        KeyCode::Char('0') => "tab_switcher",
        KeyCode::Char('1'..='9') => "switch_tab",
        KeyCode::Tab => "next_tab",
        KeyCode::BackTab => "prev_tab",
        KeyCode::Char('q') => "quit",
        KeyCode::Char('?') => "help",
        KeyCode::Char('F') => "focus_projects",
        KeyCode::Char('r') => "refresh",
        KeyCode::Char('!') => "capture_bug_report",
        KeyCode::Char('Z') => "bug_reports",
        KeyCode::Char('T') => "save_tab",
        KeyCode::Char('E') => "edit_tab",
        KeyCode::Char('X') => "delete_tab",
        KeyCode::Char('W') => "workflows",
        KeyCode::Char('/') => "open_filter",
        KeyCode::Char('j') | KeyCode::Down => "move_down",
        KeyCode::Char('k') | KeyCode::Up => "move_up",
        KeyCode::Char('g') | KeyCode::Home => "move_top",
        KeyCode::Char('G') | KeyCode::End => "move_bottom",
        KeyCode::PageUp => "page_up",
        KeyCode::PageDown => "page_down",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::step;
    use crate::testutil::{code, key};

    fn kinds(app: &App) -> Vec<TraceKind> {
        app.trace
            .as_ref()
            .unwrap()
            .snapshot()
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    fn traced() -> App {
        let mut app = crate::testutil::app();
        app.trace = Some(TraceTap::new(256));
        app
    }

    #[test]
    fn filter_keystrokes_coalesce_into_one_named_text_event() {
        let mut app = traced();
        step(&mut app, key('2'));
        step(&mut app, key('/'));
        for c in "is:draft fix".chars() {
            step(&mut app, key(c));
        }
        let texts: Vec<_> = kinds(&app)
            .into_iter()
            .filter(|k| matches!(k, TraceKind::Text { .. }))
            .collect();
        assert_eq!(texts.len(), 1, "{texts:?}");
        let TraceKind::Text { field, len, shape } = &texts[0] else {
            panic!()
        };
        assert!(field.starts_with("filter:"), "{field}");
        assert_eq!(*len, 12);
        assert!(shape.ends_with("<text>"), "{shape}");
        assert!(!format!("{texts:?}").contains("fix"));
    }

    #[test]
    fn modal_text_is_named_and_never_recorded() {
        let mut app = traced();
        step(&mut app, key('!'));
        for c in "secret".chars() {
            step(&mut app, key(c));
        }
        step(&mut app, code(KeyCode::Backspace));
        let ks = kinds(&app);
        let text = ks
            .iter()
            .find_map(|k| match k {
                TraceKind::Text { field, len, shape } => Some((field.clone(), *len, shape.clone())),
                _ => None,
            })
            .expect("a text event");
        assert_eq!(text, ("modal:capture-note".into(), 5, "<text>".into()));
        assert!(!format!("{ks:?}").contains("secret"));
    }

    #[test]
    fn keys_are_labelled_with_their_action() {
        let mut app = traced();
        step(&mut app, key('?'));
        step(&mut app, code(KeyCode::Esc));
        step(&mut app, key('j'));
        step(&mut app, key('Z'));
        let actions: Vec<String> = kinds(&app)
            .into_iter()
            .filter_map(|k| match k {
                TraceKind::Action { action, .. } => Some(action),
                _ => None,
            })
            .collect();
        assert_eq!(actions[0], "help");
        assert_eq!(actions[1], "dismiss_help");
        assert_eq!(actions[2], "move_down");
        assert_eq!(actions[3], "bug_reports");
    }

    #[test]
    fn effect_names_are_snake_case() {
        assert_eq!(effect_name(&Effect::OpenUrl("x".into())), "open_url");
    }
}
