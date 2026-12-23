//! Commands a key can be bound to, and the effects they answer with.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};

use crate::state::ViewState;

/// A command of `tab` named `name` on default key `key`. `on_item`: it acts on the
/// highlighted row rather than the tab.
pub fn command(
    tab: &str,
    name: &str,
    key: &str,
    short: &str,
    help: &str,
    on_item: bool,
) -> Command {
    Command {
        tab: tab.into(),
        name: name.into(),
        keys: vec![key.into()],
        short: short.into(),
        help: help.into(),
        on_item,
        ..Command::default()
    }
}

pub fn notify(message: impl Into<String>) -> Value {
    json!({ "notify": message.into() })
}

/// The key is not this command's to take: its built-in (or the shell's) runs.
pub fn pass() -> Value {
    json!({ "pass": true })
}

pub fn open_tab(tab: &str) -> Value {
    json!({ "open_tab": tab })
}

/// Switches to `tab` showing what `query` matches: a jump to a row's related rows.
pub fn open_tab_at(tab: &str, query: &str) -> Value {
    json!({ "open_tab": { "tab": tab, "query": query } })
}

pub fn open_url(url: &str) -> Value {
    json!({ "open_url": url })
}

/// Highlights the row `id`, as clicking on it in a table does.
pub fn highlight(id: &str) -> Value {
    json!({ "highlight": id })
}

pub fn copy(text: &str) -> Value {
    json!({ "copy": text })
}

/// Commands switching `n` sub-pages: `page_prev`, `page_next` (`[`, `]`) and `page_1`..
/// (`1`..).
pub fn page_commands(tab: &str, n: usize) -> Vec<Command> {
    let mut out = vec![
        command(
            tab,
            "page_prev",
            "[",
            "prev page",
            "show the previous page",
            false,
        ),
        command(
            tab,
            "page_next",
            "]",
            "next page",
            "show the next page",
            false,
        ),
    ];
    out.extend((1..=n).map(|i| {
        command(
            tab,
            &format!("page_{i}"),
            &i.to_string(),
            &format!("page {i}"),
            &format!("show page {i}"),
            false,
        )
    }));
    out
}

/// Runs a [`page_commands`] command on `state[state_key]` (1-based). `None`: not one of
/// them. While `active` is false the key passes on (to the shell's tab switching, say).
pub fn run_page_command(
    view: &ViewContext,
    name: &str,
    n: usize,
    state_key: &str,
    active: bool,
) -> Option<Value> {
    let which = name.strip_prefix("page_")?;
    let state = ViewState::of(view);
    let last = i64::try_from(n).unwrap_or(i64::MAX);
    let now = state.int(state_key).unwrap_or(1);
    let to = match which {
        "prev" if now <= 1 => last,
        "prev" => now - 1,
        "next" if now >= last => 1,
        "next" => now + 1,
        i => i.parse().ok()?,
    };
    if !active {
        return Some(pass());
    }
    Some(state.set(json!({ state_key: to.clamp(1, last.max(1)) })))
}

/// Text split on commas and whitespace.
pub fn words(s: &str) -> Vec<String> {
    s.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A `+a -b c` label edit as `(add, remove)`.
pub fn label_edit(s: &str) -> (Vec<String>, Vec<String>) {
    let (mut add, mut remove) = (Vec::new(), Vec::new());
    for w in words(s) {
        if let Some(r) = w.strip_prefix('-') {
            remove.push(r.to_owned());
        } else {
            add.push(w.strip_prefix('+').unwrap_or(&w).to_owned());
        }
    }
    (add, remove)
}
