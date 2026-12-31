//! An issue as it reads on GitHub, for the detail pane of the Issues and Board pages: `enter`
//! loads its description and comments under what the row already says.

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::{Error, Surface, ViewContext};
use vett_ui::{
    Model, ViewState, block, col, empty, fill, kv, len, markdown, merge, notify, num, on_phone,
    prune, s, scroll, text,
};

use crate::issues::mobile;

/// The action that loads it from a button; the key loads by itself.
pub(crate) const ACTION: &str = "details";

/// Where the view's state keeps it.
const KEY: &str = "text";

// The state travels with every key, so only so much of a long issue is kept, in characters.
const BODY: usize = 6000;
const COMMENT: usize = 2000;
const COMMENTS: usize = 6000;

/// The first `max` characters, and whether that is all.
fn cut(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((at, _)) => (format!("{}…", &text[..at]), false),
        None => (text.to_owned(), true),
    }
}

/// The description and latest comments of the issue of row `r`, or why there are none.
pub(crate) fn load(host: &Host, r: &Value) -> Result<Value, Error> {
    let number: u64 = s(&r["number"])
        .parse()
        .map_err(|_| Error::new("bad_request", "the row has no issue"))?;
    let args = json!({ "repo": s(&r["repo"]), "number": number });
    let issue = match host.primitive("issue.get", args) {
        Ok(issue) => issue,
        Err(e) => return Ok(json!({ "id": s(&r["id"]), "error": e.message })),
    };
    let (body, mut whole) = cut(s(&issue["body"]).trim(), BODY);
    let all = issue["comments"].as_array().map_or(&[][..], Vec::as_slice);
    let (mut kept, mut left) = (Vec::new(), COMMENTS);
    // The latest matter most, so the earliest are left out.
    for c in all.iter().rev() {
        let (said, full) = cut(s(&c["body"]).trim(), COMMENT);
        let size = said.chars().count();
        if size > left {
            break;
        }
        left -= size;
        whole &= full;
        kept.push(json!({ "author": c["author"], "body": said }));
    }
    kept.reverse();
    Ok(json!({
        "id": s(&r["id"]),
        "body": body,
        "earlier": all.len() - kept.len(),
        "comments": kept,
        "cut": !whole,
    }))
}

/// What was loaded of `r`, if the last issue loaded is this one.
fn loaded(view: &ViewContext, r: &Value) -> Option<Value> {
    Some(ViewState::of(view).get(KEY))
        .filter(|l| l["id"].is_string() && s(&l["id"]) == s(&r["id"]))
        .cloned()
}

/// Whether the pane, `open` or not, shows the text of the highlighted issue.
pub(crate) fn shown(view: &ViewContext, open: bool) -> bool {
    let row = Model::of(view).focused();
    open && row.is_some_and(|r| loaded(view, r).is_some())
}

fn show(view: &ViewContext, loaded: &Value) -> Value {
    ViewState::of(view).set(json!({ "detail": true, KEY: loaded }))
}

/// `enter`: opens the highlighted issue, as it is now, or closes it again. A tap on a phone
/// only opens it.
pub(crate) fn inspect(host: &Host, view: &ViewContext, open: bool) -> Result<Value, Error> {
    let Some(r) = Model::of(view).focused() else {
        return Ok(notify("no issue selected"));
    };
    if on_phone(view) {
        return Ok(mobile::opened(view, json!({ KEY: load(host, r)? })));
    }
    if shown(view, open) {
        return Ok(ViewState::of(view).set(json!({ "detail": false })));
    }
    Ok(show(view, &load(host, r)?))
}

/// The effects of the button's [`ACTION`] having ended; `None` for another action.
pub(crate) fn action_result(view: &ViewContext, result: &Value) -> Option<Value> {
    if result["action"] != ACTION {
        return None;
    }
    let done = result["ok"] == true && result["dry_run"] != true;
    Some(if done && on_phone(view) {
        // They may have gone back to the list meanwhile.
        ViewState::of(view).set(json!({ KEY: result["value"] }))
    } else if done {
        show(view, &result["value"])
    } else if on_phone(view) && result["ok"] == false {
        // Said in its place: "not loaded yet" would be all there is for good.
        let id = Model::of(view).focused_id();
        ViewState::of(view).set(json!({ KEY: { "id": id, "error": s(&result["error"]) } }))
    } else {
        json!({})
    })
}

/// The comments as markdown, under what was left out before them.
fn thread(l: &Value, whole: &str) -> String {
    let mut out = Vec::new();
    let earlier = num(&l["earlier"]).unwrap_or(0.0);
    if earlier > 0.0 {
        out.push(format!("*{earlier} earlier: {whole} opens the issue*"));
    }
    for c in l["comments"].as_array().into_iter().flatten() {
        out.push(format!("**{}**\n\n{}", s(&c["author"]), s(&c["body"])));
    }
    out.join("\n\n---\n\n")
}

/// The pane of issue `r`: its `facts` ([`vett_ui::pair`]s), then its text once loaded. It all
/// scrolls together.
pub(crate) fn pane(view: &ViewContext, r: &Value, title: &str, facts: Vec<Value>) -> Value {
    let gui = view.surface == Surface::Gui;
    let rows = u16::try_from(facts.len()).unwrap_or(u16::MAX);
    let facts = kv(facts);
    let l = loaded(view, r);
    let phone = on_phone(view);
    let whole = if phone { "Open on GitHub" } else { "o" };
    let heading = |t: &str| merge(text(t, None), json!({ "bold": true }));
    let body = match &l {
        None if phone => text("not loaded yet", Some("muted")),
        None => text("enter shows the description and comments", Some("muted")),
        Some(l) if !empty(&l["error"]) => {
            let why = format!("could not read the issue: {}", s(&l["error"]));
            text(why, Some("danger"))
        }
        Some(l) => {
            let mut parts = vec![if empty(&l["body"]) {
                "*No description.*".to_owned()
            } else {
                s(&l["body"])
            }];
            let said = thread(l, whole);
            if !said.is_empty() {
                parts.push(format!("## Comments\n\n{said}"));
            }
            if l["cut"] == true {
                parts.push(format!("*Long text is cut: {whole} opens the issue*"));
            }
            markdown(parts.join("\n\n"))
        }
    };
    // A text that begins with a heading of its own needs none.
    let headed = body["text"].as_str().is_some_and(|t| t.starts_with('#'));
    let head = if phone && headed {
        text("", None)
    } else {
        heading("Description")
    };
    let children = vec![facts, head, body];
    // The desktop gives each what it needs; the terminal is told the rows.
    let sizes = if gui {
        Vec::new()
    } else {
        vec![len(rows.saturating_add(1)), len(1), fill(1)]
    };
    let inside = if l.is_some() {
        scroll(col(children, sizes), None, None)
    } else {
        col(children, sizes)
    };
    prune(block(Some(title), inside, None))
}
