//! Drop-downs for a toolbar (desktop only): a list of actions, or the values of a filter.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;

use crate::{Model, ViewState, merge, notify};

/// A button that opens `items` ([`menu_item`]) to pick from.
pub fn menu(label: &str, items: Vec<Value>) -> Value {
    json!({ "type": "menu", "label": label, "items": items })
}

/// An entry of a [`menu`]: runs `effect` when picked. Give it `"tone": "danger"` with
/// [`crate::merge`] when it cannot be undone.
pub fn menu_item(label: &str, effect: Value) -> Value {
    json!({ "label": label, "effect": effect })
}

/// A drop-down with one of `choices` (label, whether it is the one, effect) set, which its
/// button says.
pub fn choice(label: &str, choices: Vec<(String, bool, Value)>) -> Value {
    let set = choices.iter().find(|c| c.1).map(|c| c.0.clone());
    let items = choices
        .into_iter()
        .map(|(label, on, effect)| json!({ "label": label, "effect": effect, "checked": on }))
        .collect();
    let mut out = menu(label, items);
    out["value"] = json!(set);
    out
}

/// A drop-down that filters the table by `field:value`: one of `values` (what it is called,
/// the value), or any of them. `fields` are the field's key and aliases: it writes the first
/// and replaces them all. The rest of the query stays. Take `values` from the summary or a fixed list: the rows a
/// view sees already passed the filter.
pub fn filter_menu(
    view: &ViewContext,
    label: &str,
    fields: &[&str],
    values: &[(String, String)],
) -> Value {
    let field = fields.first().copied().unwrap_or_default();
    let query = Model::of(view).query();
    let is_field = |w: &&str| {
        w.split_once(':')
            .is_some_and(|(k, _)| fields.iter().any(|f| k.eq_ignore_ascii_case(f)))
    };
    let words = words(query);
    let now = words.iter().copied().find(is_field).map(|w| {
        let value = w.split_once(':').map_or("", |(_, v)| v);
        value.replace('"', "")
    });
    let rest: Vec<&str> = words.into_iter().filter(|w| !is_field(w)).collect();
    let effect = |value: Option<&str>| {
        let word = value.map(|v| {
            if v.contains(char::is_whitespace) {
                format!("{field}:\"{v}\"")
            } else {
                format!("{field}:{v}")
            }
        });
        let mut all = rest.clone();
        all.extend(word.as_deref());
        json!({ "query": all.join(" ") })
    };
    let is = |v: &str| now.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(v));
    let mut items =
        vec![json!({ "label": "Any", "effect": effect(None), "checked": now.is_none() })];
    items.extend(
        values
            .iter()
            .map(|(l, v)| json!({ "label": l, "effect": effect(Some(v)), "checked": is(v) })),
    );
    let mut out = menu(label, items);
    // Also one that was typed and is not in the list.
    let named = values.iter().find(|(_, v)| is(v)).map(|(l, _)| l.clone());
    out["value"] = json!(named.or(now));
    out
}

/// Where the view's state keeps the grouping [`group_menu`] set.
const GROUPED: &str = "grouped_by";

/// A drop-down that shows the table's rows under headings, by one of `fields` (what it is
/// called, its key) or in one list. It writes `group:key` into the filter text and changes
/// or removes what it wrote. A `group:` somebody typed is theirs: picking then only asks to
/// remove it first.
pub fn group_menu(view: &ViewContext, fields: &[(&str, &str)]) -> Value {
    let state = ViewState::of(view);
    let own = state.str(GROUPED);
    let (groups, rest): (Vec<&str>, Vec<&str>) = words(Model::of(view).query())
        .into_iter()
        .partition(|w| group_key(w).is_some());
    let now = groups.last().and_then(|w| group_key(w));
    let typed = groups.iter().find(|w| group_key(w) != own);
    let effect = |key: Option<&str>| {
        if let Some(word) = typed {
            return notify(format!("remove {word} from the filter text first"));
        }
        let word = key.map(|k| format!("group:{k}"));
        let mut all = rest.clone();
        all.extend(word.as_deref());
        merge(
            json!({ "query": all.join(" ") }),
            state.set(json!({ GROUPED: key })),
        )
    };
    let is = |key: &str| now.is_some_and(|n| n.eq_ignore_ascii_case(key));
    let mut choices = vec![("None".to_owned(), now.is_none(), effect(None))];
    choices.extend(
        fields
            .iter()
            .map(|(label, key)| ((*label).to_owned(), is(key), effect(Some(key)))),
    );
    let mut out = choice("Group by", choices);
    if now.is_none() {
        out["value"] = Value::Null;
    } else if out["value"].is_null() {
        // Typed, and not one of `fields`.
        out["value"] = json!(now);
    }
    out
}

/// A drop-down that sorts the table by one of `orders` (what it is called, `field-asc` or
/// `field-desc`), or leaves the rows as the page loaded them. It replaces the `sort:` of the
/// query, typed or not, as a page may start with one. The rest of the query stays.
pub fn sort_menu(view: &ViewContext, orders: &[(&str, &str)]) -> Value {
    let (sorts, rest): (Vec<&str>, Vec<&str>) = words(Model::of(view).query())
        .into_iter()
        .partition(|w| sort_order(w).is_some());
    let now = sorts.last().and_then(|w| sort_order(w));
    let effect = |order: Option<&str>| {
        let word = order.map(|o| format!("sort:{o}"));
        let mut all = rest.clone();
        all.extend(word.as_deref());
        json!({ "query": all.join(" ") })
    };
    let mut choices = vec![("Default".to_owned(), now.is_none(), effect(None))];
    choices.extend(orders.iter().map(|(label, order)| {
        let on = now.as_deref() == Some(*order);
        ((*label).to_owned(), on, effect(Some(order)))
    }));
    let mut out = choice("Sort", choices);
    if now.is_none() {
        out["value"] = Value::Null;
    } else if out["value"].is_null() {
        // Typed, and not one of `orders`.
        out["value"] = json!(now);
    }
    out
}

/// The order of a `sort:` word with its direction: `sort:updated` is `updated-desc`.
fn sort_order(word: &str) -> Option<String> {
    let (k, order) = word.split_once(':')?;
    if !k.eq_ignore_ascii_case("sort") {
        return None;
    }
    let order = order.to_ascii_lowercase();
    if order.ends_with("-asc") || order.ends_with("-desc") {
        Some(order)
    } else {
        Some(format!("{order}-desc"))
    }
}

/// The field of a `group:field` word.
fn group_key(word: &str) -> Option<&str> {
    let (k, key) = word.split_once(':')?;
    k.eq_ignore_ascii_case("group").then_some(key)
}

/// The words of `query` as written: a quoted text is one, spaces and all.
fn words(query: &str) -> Vec<&str> {
    let mut quoted = false;
    query
        .split(|c: char| {
            quoted ^= c == '"';
            !quoted && c.is_whitespace()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use vett_sdk::protocol::{Size, Surface};

    use super::*;

    fn status(query: &str) -> Value {
        let view = ViewContext {
            tab: "t".into(),
            surface: Surface::Gui,
            size: Size {
                width: 800.0,
                height: 600.0,
            },
            model: json!({ "query": query }),
            state: json!({}),
        };
        filter_menu(
            &view,
            "Status",
            &["status", "state"],
            &[("Done", "done"), ("In progress", "In progress")]
                .map(|(l, v)| (l.to_owned(), v.to_owned())),
        )
    }

    #[test]
    fn a_filter_changes_its_own_word_only() {
        let m = status("is:mine sort:n-desc");
        assert_eq!(
            (&m["value"], &m["items"][0]["checked"]),
            (&json!(null), &json!(true))
        );
        assert_eq!(
            m["items"][2]["effect"],
            json!({ "query": "is:mine sort:n-desc status:\"In progress\"" })
        );

        let m = status("\"two words\" status:\"in progress\" is:mine");
        assert_eq!(m["value"], "In progress");
        let on: Vec<&Value> = (0..3).map(|i| &m["items"][i]["checked"]).collect();
        assert_eq!(on, [&json!(false), &json!(false), &json!(true)]);
        let query = |i: usize| m["items"][i]["effect"]["query"].clone();
        assert_eq!(query(0), "\"two words\" is:mine");
        assert_eq!(query(1), "\"two words\" is:mine status:done");
        let m = status("state:done is:mine");
        assert_eq!(m["value"], "Done", "by its other name");
        assert_eq!(
            m["items"][2]["effect"]["query"],
            "is:mine status:\"In progress\""
        );
        assert_eq!(status("status:Later")["value"], "Later", "typed by hand");
    }

    fn grouping(query: &str, state: Value) -> Value {
        let view = ViewContext {
            tab: "t".into(),
            surface: Surface::Gui,
            size: Size {
                width: 800.0,
                height: 600.0,
            },
            model: json!({ "query": query }),
            state,
        };
        group_menu(&view, &[("Project", "project"), ("Author", "author")])
    }

    #[test]
    fn a_grouping_is_written_into_the_query_and_changed_there() {
        let m = grouping("is:mine", json!({ "page": 2 }));
        assert_eq!(
            (&m["value"], &m["items"][0]["checked"]),
            (&json!(null), &json!(true))
        );
        let set = m["items"][1]["effect"].clone();
        assert_eq!(
            set,
            json!({ "query": "is:mine group:project", "state": { "page": 2, "grouped_by": "project" } })
        );

        // What it set, it changes and removes.
        let m = grouping("is:mine group:project", set["state"].clone());
        assert_eq!(m["value"], "Project");
        assert_eq!(m["items"][2]["effect"]["query"], "is:mine group:author");
        assert_eq!(
            m["items"][0]["effect"],
            json!({ "query": "is:mine", "state": { "page": 2 } })
        );
        // Taken out of the text by hand, it is not set.
        let m = grouping("is:mine", set["state"].clone());
        assert_eq!(m["value"], Value::Null);
        assert_eq!(m["items"][2]["effect"]["query"], "is:mine group:author");
    }

    #[test]
    fn a_typed_grouping_is_to_be_removed_first() {
        let set = json!({ "grouped_by": "project" });
        for (query, state, shows) in [
            ("group:author is:mine", json!({}), "Author"),
            ("group:author is:mine", set.clone(), "Author"),
            ("Group:labels", json!({}), "labels"),
            ("group:author group:project", set, "Project"),
        ] {
            let m = grouping(query, state);
            assert_eq!(m["value"], shows, "{query}");
            for item in m["items"].as_array().unwrap() {
                let e = &item["effect"];
                assert!(e["query"].is_null() && e["state"].is_null(), "{query}: {e}");
                let says = e["notify"].to_string();
                assert!(says.contains("roup:") && says.contains("remove"), "{says}");
            }
        }
    }

    #[test]
    fn a_sort_replaces_the_one_there() {
        let sorting = |query: &str| {
            let view = ViewContext {
                tab: "t".into(),
                surface: Surface::Gui,
                size: Size {
                    width: 800.0,
                    height: 600.0,
                },
                model: json!({ "query": query }),
                state: json!({}),
            };
            sort_menu(&view, &[("Latest", "updated-desc"), ("Title", "title-asc")])
        };
        let m = sorting("is:mine");
        assert_eq!(
            (&m["value"], &m["items"][0]["checked"]),
            (&json!(null), &json!(true))
        );
        assert_eq!(
            m["items"][1]["effect"],
            json!({ "query": "is:mine sort:updated-desc" })
        );

        let m = sorting("sort:updated group:project is:mine");
        assert_eq!(m["value"], "Latest", "without a direction it is descending");
        assert_eq!(
            m["items"][2]["effect"]["query"],
            "group:project is:mine sort:title-asc"
        );
        assert_eq!(m["items"][0]["effect"]["query"], "group:project is:mine");
        assert_eq!(
            sorting("sort:number-asc")["value"],
            "number-asc",
            "typed by hand"
        );
    }

    #[test]
    fn a_choice_says_what_is_set() {
        let one = |l: &str, on| (l.to_owned(), on, json!({}));
        let m = choice("By", vec![one("action", false), one("day", true)]);
        assert_eq!((&m["label"], &m["value"]), (&json!("By"), &json!("day")));
    }
}
