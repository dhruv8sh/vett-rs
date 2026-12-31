//! Commands a key can be bound to, and the effects they answer with.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};

use crate::state::ViewState;

/// A command of `tab` named `name` on default key `key`. `on_item`: it acts on the
/// highlighted row rather than the tab. One named `inspect` shows and hides the row's
/// details, so a click on a row runs it too ([`Command::clicked`] marks another).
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
        on_click: name == "inspect",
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

/// Commands switching `n` sub-pages: `page_prev`, `page_next` (`{`, `}`; `[` and `]` are
/// the shell's), and `page_1`.. on no key, for `keymaps.ron`.
pub fn page_commands(tab: &str, n: usize) -> Vec<Command> {
    let mut out = vec![
        command(
            tab,
            "page_prev",
            "{",
            "prev view",
            "show the previous view of the page",
            false,
        ),
        command(
            tab,
            "page_next",
            "}",
            "next view",
            "show the next view of the page",
            false,
        ),
    ];
    out.extend((1..=n).map(|i| {
        let name = format!("page_{i}");
        let help = format!("show view {i} of the page");
        Command {
            keys: Vec::new(),
            ..command(tab, &name, "", &format!("view {i}"), &help, false)
        }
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

/// Text split on commas and whitespace, but not within double quotes: `bug "good first issue"`
/// is two words.
pub fn words(s: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted) = (Vec::new(), String::new(), false);
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if !quoted && (c == ',' || c.is_whitespace()) => out.push(std::mem::take(&mut word)),
            c => word.push(c),
        }
    }
    out.push(word);
    out.retain(|w| !w.trim().is_empty());
    out
}

/// A `+a -b "c d"` label edit as `(add, remove)`.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_keep_a_label_with_spaces_whole() {
        assert_eq!(words("a, b  c"), ["a", "b", "c"]);
        assert_eq!(
            words(r#"bug "good first issue","x""#),
            ["bug", "good first issue", "x"]
        );
        assert_eq!(words(" \"\" , "), Vec::<String>::new());
        let (add, remove) = label_edit(r#"+"good first issue" -"help wanted" p0"#);
        assert_eq!(add, ["good first issue", "p0"]);
        assert_eq!(remove, ["help wanted"]);
    }
}
