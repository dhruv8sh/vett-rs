//! What is running, as every surface says it.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What a form's submit says while its action runs, in place of `action: in progress…`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitProgress {
    pub text: String,
    /// Said only when these fields have these values; text is compared trimmed.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub when: Map<String, Value>,
}

impl SubmitProgress {
    /// The text for a form sent with `values`.
    pub fn said(&self, values: &Map<String, Value>) -> Option<String> {
        let same = |wanted: &Value, given: &Value| match (wanted.as_str(), given.as_str()) {
            (Some(w), Some(g)) => w == g.trim(),
            _ => wanted == given,
        };
        self.when
            .iter()
            .all(|(k, wanted)| values.get(k).is_some_and(|given| same(wanted, given)))
            .then(|| self.text.clone())
    }
}

/// An action sent to the daemon: its name, and what it says instead if it has its own text.
pub type Sent<'a> = (&'a str, Option<&'a str>);

/// Commands of packages that did not answer at once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress(Vec<String>);

impl Progress {
    /// A command by this name started, or ended.
    pub fn set(&mut self, title: &str, on: bool) {
        if on {
            self.0.push(title.to_owned());
        } else if let Some(i) = self.0.iter().position(|t| t == title) {
            self.0.remove(i);
        }
    }

    /// The line to show for these and the `actions` sent to the daemon; `None`: all is done.
    pub fn text<'a>(&'a self, actions: impl IntoIterator<Item = Sent<'a>>) -> Option<String> {
        let running = self.0.iter().map(|t| (t.as_str(), None));
        let mut all = actions.into_iter().chain(running);
        let (first, said) = all.next()?;
        Some(match all.count() {
            0 => said.map_or_else(|| in_progress(first), str::to_owned),
            more => in_progress(&format!("{first} and {more} more")),
        })
    }
}

/// What stands in place of a form's button while its action runs.
pub fn in_progress(action: &str) -> String {
    format!("{action}: in progress…")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn names_the_first_and_counts_the_others() {
        let mut p = Progress::default();
        assert_eq!(p.text([]), None);
        p.set("a", true);
        assert_eq!(p.text([]).as_deref(), Some("a: in progress…"));
        p.set("a", true);
        assert_eq!(
            p.text([("b", Some("asking…"))]).as_deref(),
            Some("b and 2 more: in progress…")
        );
        p.set("a", false);
        assert_eq!(
            p.text([]).as_deref(),
            Some("a: in progress…"),
            "one is left"
        );
        p.set("a", false);
        p.set("never started", false);
        assert_eq!(p.text([]), None);
        assert_eq!(p.text([("b", Some("asking…"))]).as_deref(), Some("asking…"));
    }

    #[test]
    fn a_submit_says_its_text_only_for_the_values_it_names() {
        let p: SubmitProgress =
            serde_json::from_value(json!({ "text": "asking…", "when": { "base": "auto" } }))
                .unwrap();
        let said = |values: Value| p.said(values.as_object().unwrap());
        assert_eq!(
            said(json!({ "base": " auto " })).as_deref(),
            Some("asking…")
        );
        assert_eq!(said(json!({ "base": "main" })), None);
        assert_eq!(said(json!({})), None);
        let always: SubmitProgress = serde_json::from_value(json!({ "text": "wait…" })).unwrap();
        assert_eq!(always.said(&Map::new()).as_deref(), Some("wait…"));
    }
}
