//! Showing a table's rows by project: a word of the query, so that it can be typed too. A
//! page that offers it takes [`by_project_command`] and [`by_project_filter`].

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};

use crate::{Model, command, filter};

/// The word, for a tab's `initial_query`.
pub const BY_PROJECT: &str = "group:project";

fn is_on(query: &str) -> bool {
    query.split_whitespace().any(|w| w == BY_PROJECT)
}

/// The effect that turns it on or off.
pub fn toggle_by_project(view: &ViewContext) -> Value {
    let query = Model::of(view).query();
    let rest = query.split_whitespace().filter(|w| *w != BY_PROJECT);
    let mut words: Vec<&str> = rest.collect();
    if !is_on(query) {
        words.push(BY_PROJECT);
    }
    json!({ "query": words.join(" ") })
}

/// Its check box (desktop).
pub fn by_project_filter(view: &ViewContext) -> Value {
    let on = is_on(Model::of(view).query());
    filter("Group by project", on, toggle_by_project(view))
}

/// Its key: `by_project` on `p`.
pub fn by_project_command(tab: &str) -> Command {
    command(
        tab,
        "by_project",
        "p",
        "by project",
        "show the rows under their projects, or in one list",
        false,
    )
}

#[cfg(test)]
mod tests {
    use vett_sdk::protocol::{Size, Surface};

    use super::*;

    #[test]
    fn the_word_is_added_and_removed_and_the_rest_kept() {
        let toggled = |query: &str| {
            toggle_by_project(&ViewContext {
                tab: "t".into(),
                surface: Surface::Gui,
                size: Size {
                    width: 800.0,
                    height: 600.0,
                },
                model: json!({ "query": query }),
                state: json!({}),
            })
        };
        let on = json!({ "query": "is:mine group:project" });
        assert_eq!(toggled("is:mine"), on);
        assert_eq!(
            toggled("group:project sort:n"),
            json!({ "query": "sort:n" })
        );
    }
}
