//! The page on a phone, and what this package's pages on a phone share.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{Model, Phone, ViewState, cards, col, detail_open, merge, phone, text, toolbar};

use super::view;

/// The view state's id of the row whose detail was opened.
const OF: &str = "of";

/// The state with the highlighted row's detail open. The row is remembered: when it goes, the
/// highlight moves to another, which must not take its place under somebody's finger.
pub(crate) fn opened(view: &ViewContext, patch: Value) -> Value {
    let of = Model::of(view).focused_id();
    let open = merge(json!({ "detail": true, OF: of }), patch);
    json!({ "state": ViewState::of(view).with(open, &["mode"]) })
}

/// Whether the row whose detail is open is not the highlighted one any more.
pub(crate) fn gone(view: &ViewContext) -> bool {
    let state = ViewState::of(view);
    let of = state.str(OF);
    detail_open(view) && of.is_some() && of != Model::of(view).focused_id()
}

/// Whether forms would change selected rows, and not the one whose detail is open.
pub(crate) fn others_selected(view: &ViewContext) -> bool {
    let model = Model::of(view);
    let selected = model.selected();
    !selected.is_empty() && (selected.len() > 1 || Some(selected[0].as_str()) != model.focused_id())
}

/// Over a detail without its forms, as [`others_selected`].
pub(crate) fn selection_note(view: &ViewContext, detail: Value) -> Value {
    if !others_selected(view) {
        return detail;
    }
    let n = Model::of(view).selected().len();
    let says = format!(
        "{n} selected in the list: forms would change those, so they are not here. Long press a selected one to let it go."
    );
    col(vec![text(says, Some("warning")), detail], Vec::new())
}

/// `tree` for a page that scrolls as a whole: everything as tall as it is, titles that wrap,
/// and no links in facts, which do not (they have buttons).
pub(crate) fn flow(mut tree: Value) -> Value {
    match tree["type"].as_str() {
        Some("col") => {
            let sizes = tree["sizes"].take();
            for (i, child) in tree["children"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if child["type"] == "component" {
                    child["height"] = sizes[i]["len"].clone();
                }
                *child = flow(child.take());
            }
            tree
        }
        Some("block") => {
            let inside = flow(tree["child"].take());
            let title = tree["title"].take();
            tree["child"] = match title.as_str() {
                Some(t) => {
                    let title = merge(text(t, None), json!({ "bold": true }));
                    col(vec![title, inside], Vec::new())
                }
                None => inside,
            };
            tree
        }
        Some("scroll") => flow(tree["child"].take()),
        Some("kv") => {
            if let Some(pairs) = tree["pairs"].as_array_mut() {
                pairs.retain(|p| !p["value"].as_str().is_some_and(|v| v.starts_with("https:")));
            }
            tree
        }
        _ => tree,
    }
}

/// [`vett_ui::phone`] with the detail and the form as [`flow`], and the list when the row of
/// the detail is [`gone`].
pub(crate) fn page(view: &ViewContext, mut page: Phone) -> Value {
    if gone(view) {
        (page.detail, page.actions) = (None, None);
    }
    // Its own title is for `phone`, as on the other pages.
    let inside = |mut tree: Value| {
        if tree["type"] == "block" {
            tree["child"] = flow(tree["child"].take());
            return tree;
        }
        flow(tree)
    };
    page.detail = page.detail.map(inside);
    page.wizard = page.wizard.map(inside);
    phone(view, page)
}

/// Lines of the cards: what tells an issue apart, then who and where it is planned.
const LINES: [&[&str]; 2] = [
    &["ref", "updated", "project"],
    &["status", "milestone", "assignees", "labels"],
];

/// What the selected issues can do together, then the page's own.
fn tools(view: &ViewContext) -> Option<Value> {
    let n = Model::of(view).selected().len();
    let mut items = Vec::new();
    if n > 0 {
        for (label, mode) in [
            ("Assign", "assign"),
            ("Milestone of", "milestone"),
            ("Labels of", "labels"),
            ("Parent of", "parent"),
        ] {
            let label = format!("{label} {n}…");
            items.push(vett_ui::button(&label, view::open_form(view, mode)));
        }
    }
    items.extend(view::tools(view));
    toolbar(items)
}

pub(super) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    page(
        view,
        Phone {
            header: Some(view::header(model)),
            toolbar: tools(view),
            main: cards(&view::empty_text(view), "title", &LINES),
            detail: Some(selection_note(view, view::detail(view))),
            actions: toolbar(view::actions(view)),
            wizard: view::drafted(view)
                .or_else(|| (!gone(view)).then(|| view::wizard(view)).flatten()),
        },
    )
}

#[cfg(test)]
mod tests {
    use vett_ui::{block, component, fill, kv, len, pair, prune, scroll};

    use super::*;

    #[test]
    fn a_flowing_tree_has_no_heights_to_share_and_titles_that_wrap() {
        let facts = kv(vec![
            pair("state", "open", None),
            pair("url", "https://x", None),
        ]);
        let inner = col(
            vec![component("c", &[]), facts],
            vec![json!({ "len": 116 }), fill(1)],
        );
        let tree = block(
            Some("o/web#10"),
            scroll(col(vec![inner], vec![len(1)]), None, None),
            None,
        );
        let got = prune(flow(tree));
        assert_eq!(
            got,
            json!({ "type": "block", "child": { "type": "col", "children": [
                { "type": "text", "text": "o/web#10", "bold": true },
                { "type": "col", "children": [{ "type": "col", "children": [
                    { "type": "component", "id": "c", "keys": [], "height": 116 },
                    { "type": "kv", "pairs": [{ "key": "state", "value": "open" }] },
                ] }] },
            ] } })
        );
    }
}
