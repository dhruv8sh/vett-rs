//! The filter and grouping drop-downs of the Pull requests and Issues pages (desktop).

use serde_json::{Map, Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{Model, filter_menu, s};

/// A drop-down that filters by one field.
pub(crate) struct Filter {
    pub label: &'static str,
    /// The field of the rows.
    pub field: &'static str,
    /// The words of the query that mean it; it writes the first.
    pub words: &'static [&'static str],
    /// The values with another name on screen, in their order; empty: those of the rows.
    pub names: &'static [(&'static str, &'static str)],
}

/// The values in use of each filter's field, over all `rows`: a view only gets the rows that
/// pass the filter. For a page's summary.
pub(crate) fn values(filters: &[Filter], rows: &[Value]) -> Value {
    let of = |f: &Filter| {
        let mut all: Vec<String> = rows
            .iter()
            .flat_map(|r| match &r[f.field] {
                Value::Array(list) => list.iter().map(s).collect(),
                one => vec![s(one)],
            })
            .filter(|v| !v.is_empty())
            .collect();
        all.sort_by_cached_key(|v| v.to_lowercase());
        all.dedup_by_key(|v| v.to_lowercase());
        (f.field.to_owned(), json!(all))
    };
    Value::Object(filters.iter().map(of).collect::<Map<_, _>>())
}

/// The drop-downs of `filters` that have something to choose or are set, from [`values`] in
/// the summary's `filters`.
pub(crate) fn menus(view: &ViewContext, filters: &[Filter]) -> Vec<Value> {
    let model = Model::of(view);
    let menu = |f: &Filter| {
        let used = model.extras()["filters"][f.field].as_array();
        let used: Vec<String> = used.into_iter().flatten().map(s).collect();
        let named = f.names.iter().filter(|(v, _)| used.iter().any(|u| u == v));
        let mut choices: Vec<(String, String)> = named
            .map(|(v, name)| ((*name).to_owned(), (*v).to_owned()))
            .collect();
        choices.extend(
            used.iter()
                .filter(|u| !f.names.iter().any(|(v, _)| u == v))
                .map(|u| (u.clone(), u.clone())),
        );
        let menu = filter_menu(view, f.label, f.words, &choices);
        (!choices.is_empty() || !menu["value"].is_null()).then_some(menu)
    };
    filters.iter().filter_map(menu).collect()
}
