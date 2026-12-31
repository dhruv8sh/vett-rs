//! Pages on a phone: one column that is touched. There are no keys, so whatever a page can do
//! there has a button; nothing is beside anything else, so a detail or a form takes the page.

use serde_json::{Value, json};
use vett_sdk::protocol::{Surface, ViewContext};

use crate::state::{ViewState, close, detail_open};
use crate::widget::{button, col, fill, len, scroll, text};
use crate::{Model, merge, prune};

/// For a tab's `surfaces`: it has a page on every app.
pub const EVERYWHERE: [&str; 3] = ["tui", "gui", "mobile"];

pub fn on_phone(view: &ViewContext) -> bool {
    view.surface == Surface::Mobile
}

/// The tab's rows as cards: the cell `title` over `lines` of other cells (empty ones are left
/// out). A tap highlights the row and runs the page's click command; a long press selects it.
pub fn cards(empty: &str, title: &str, lines: &[&[&str]]) -> Value {
    json!({ "type": "cards", "title": title, "lines": lines, "empty": empty })
}

/// A page on a phone. What shows is the first there is of `wizard`, `detail` (while it is
/// open) and the list, which is `toolbar`, `header` and `main`.
#[derive(Debug, Clone, Default)]
pub struct Phone {
    /// One line, such as [`crate::counts`].
    pub header: Option<Value>,
    /// The page's own actions and filters ([`crate::toolbar`]). What does not fit goes into a
    /// menu, so the important ones come first.
    pub toolbar: Option<Value>,
    /// Usually [`cards`].
    pub main: Value,
    pub detail: Option<Value>,
    /// What can be done with the item of `detail` ([`crate::toolbar`]).
    pub actions: Option<Value>,
    /// The open form. It scrolls.
    pub wizard: Option<Value>,
}

/// How many selected rows a form acts on instead of the highlighted one, which is the one a
/// detail shows: a long press selects cards, and a tap on another keeps them. 0 when it acts
/// on the highlighted one, and off the phone.
pub fn selected_instead(view: &ViewContext) -> usize {
    let selected = Model::of(view).selected();
    let same = |id: &String| Some(id.as_str()) == Model::of(view).focused_id();
    if !on_phone(view) || (selected.len() == 1 && selected.iter().all(same)) {
        return 0;
    }
    selected.len()
}

/// A block without its frame: the page is its frame here, as it is of a page that has none.
/// Its title is a text, which wraps; a block's own is one line, cut where the screen ends.
fn open_block(pane: Value) -> Value {
    if pane["type"] != "block" {
        return pane;
    }
    let child = pane["child"].clone();
    let Some(title) = pane["title"].as_str() else {
        return child;
    };
    let tone = pane["tone"].as_str();
    let bold = |t: &str, tone| merge(text(t, tone), json!({ "bold": true }));
    let (named, child) = without_title(child);
    let mut parts = match named {
        // The title says which one it is, its name is under it.
        Some(name) => vec![text(title, tone.or(Some("muted"))), bold(&name, None)],
        None => vec![bold(title, tone)],
    };
    parts.push(child);
    spaced(parts, Vec::new())
}

/// What an item is called, taken out of the facts `pane` begins with: there it is cut or
/// squeezed beside its key.
fn without_title(mut pane: Value) -> (Option<String>, Value) {
    let mut first = &mut pane;
    while first["type"] != "kv" {
        let inner = if first["child"].is_object() {
            "/child"
        } else {
            "/children/0"
        };
        match first.pointer_mut(inner) {
            Some(to) => first = to,
            None => return (None, pane),
        }
    }
    let pairs = first["pairs"].as_array_mut();
    let taken = pairs.and_then(|pairs| {
        let at = pairs.iter().position(|p| p["key"] == "title")?;
        let name = pairs[at]["value"].as_str()?.to_owned();
        pairs.remove(at);
        Some(name)
    });
    (taken, pane)
}

/// The space between the parts of a page, in points.
const GAP: u16 = 12;

fn spaced(children: Vec<Value>, sizes: Vec<Value>) -> Value {
    merge(col(children, sizes), json!({ "gap": GAP }))
}

/// Whether `header` is there to say something: a line about nothing only moves the list down.
fn says(header: &Value) -> bool {
    if let Some(parts) = header["children"].as_array() {
        return parts.iter().any(says);
    }
    header["spans"][0]["text"] != crate::NOTHING_NEEDED && header["text"] != ""
}

/// The height of a line of buttons, in points: what a finger hits.
const TOUCH: u16 = 48;

pub fn phone(view: &ViewContext, page: Phone) -> Value {
    if let Some(form) = page.wizard {
        // Back to what was under it, which may be the detail.
        let under = ViewState::of(view).with(json!({}), &["mode", "ctx"]);
        let back = back(json!({ "state": under }));
        return prune(spaced(
            vec![back, scroll(open_block(form), None, None)],
            vec![len(TOUCH), fill(1)],
        ));
    }
    if let Some(detail) = page.detail.filter(|_| detail_open(view)) {
        let (mut children, mut sizes) = (vec![back(close(view))], vec![len(TOUCH)]);
        if let Some(actions) = page.actions {
            // Other packages' actions for the item come first in it.
            children.push(merge(actions, json!({ "item": true })));
            sizes.push(len(TOUCH));
        }
        children.push(open_block(detail));
        sizes.push(fill(1));
        return prune(spaced(children, sizes));
    }
    let (mut children, mut sizes) = (Vec::new(), Vec::new());
    if let Some(t) = page.toolbar {
        children.push(t);
        sizes.push(len(TOUCH));
    }
    if let Some(h) = page.header.filter(says) {
        children.push(h);
        sizes.push(len(20));
    }
    children.push(page.main);
    sizes.push(fill(1));
    prune(spaced(children, sizes))
}

fn back(effect: Value) -> Value {
    merge(button("Back", effect), json!({ "variant": "ghost" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: Value) -> ViewContext {
        serde_json::from_value(json!({
            "tab": "t", "surface": "mobile", "size": { "width": 390, "height": 800 },
            "model": {}, "state": state
        }))
        .expect("a view")
    }

    fn page() -> Phone {
        Phone {
            main: cards("none", "title", &[&["project", "number"]]),
            detail: Some(crate::text("the detail", None)),
            ..Phone::default()
        }
    }

    #[test]
    fn one_thing_shows_at_a_time() {
        let shown = |state, page| phone(&view(state), page)["children"].to_string();
        let list = shown(json!({}), page());
        assert!(list.contains("cards") && !list.contains("Back"), "{list}");
        let detail = shown(json!({ "detail": true }), page());
        assert!(detail.contains("the detail") && detail.contains("Back"));
        assert!(!detail.contains("cards"), "{detail}");
        let form = Some(crate::text("the form", None));
        let form = shown(
            json!({ "detail": true, "mode": "m" }),
            Phone {
                wizard: form,
                ..page()
            },
        );
        assert!(form.contains("the form") && !form.contains("the detail"));
    }

    #[test]
    fn a_long_title_wraps() {
        let pane = crate::block(Some("a long title"), text("x", None), Some("info"));
        let out = open_block(pane);
        let title = &out["children"][0];
        assert_eq!(
            (&out["type"], &title["tone"]),
            (&json!("col"), &json!("info"))
        );
        assert_eq!(title["text"], "a long title");
        // What an item is called is a line too, not a fact.
        let facts = crate::kv(vec![
            crate::pair("title", "its name", None),
            crate::pair("state", "open", None),
        ]);
        let inside = scroll(col(vec![facts], Vec::new()), None, None);
        let out = open_block(crate::block(Some("Issue #1"), inside, None));
        assert_eq!(out["children"][1]["text"], "its name");
        let left = &out["children"][2]["child"]["children"][0]["pairs"];
        assert_eq!(left.as_array().unwrap().len(), 1, "{left}");
        assert_eq!(open_block(text("x", None)), text("x", None));
        assert_eq!(
            open_block(crate::block(None, text("x", None), None)),
            text("x", None)
        );
    }

    #[test]
    fn every_list_has_its_buttons_first_and_no_line_about_nothing() {
        let v = view(json!({}));
        let shown = |header| {
            let toolbar = crate::toolbar(vec![button("Do", json!({}))]);
            let page = Phone {
                header: Some(header),
                toolbar,
                ..page()
            };
            phone(&v, page)["children"].as_array().unwrap().clone()
        };
        let quiet = shown(crate::counts(Model::of(&v), &[]));
        assert_eq!((quiet.len(), &quiet[0]["type"]), (2, &json!("row")));
        let says = shown(text("3 failing", None));
        assert_eq!((says.len(), &says[1]["text"]), (3, &json!("3 failing")));
    }

    #[test]
    fn a_form_says_when_it_is_not_for_the_row_shown() {
        let on = |selected: Value| {
            let mut v = view(json!({}));
            v.model = json!({ "focused": { "id": "a" }, "selected": selected });
            v
        };
        for (selected, n) in [(json!([]), 0), (json!(["a"]), 0), (json!(["b"]), 1)] {
            assert_eq!(selected_instead(&on(selected)), n);
        }
        let mut both = on(json!(["a", "b"]));
        assert_eq!(selected_instead(&both), 2);
        both.surface = Surface::Gui;
        assert_eq!(selected_instead(&both), 0);
    }

    #[test]
    fn back_from_a_form_leaves_the_detail_open() {
        let state = json!({ "detail": true, "mode": "m" });
        let form = Some(crate::text("the form", None));
        let out = phone(
            &view(state),
            Phone {
                wizard: form,
                ..page()
            },
        );
        let to = &out["children"][0]["effect"]["state"];
        assert_eq!((&to["detail"], &to["mode"]), (&json!(true), &Value::Null));
    }
}
