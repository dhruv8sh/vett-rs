//! What is running, as every surface says it.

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
    pub fn text<'a>(&'a self, actions: impl IntoIterator<Item = &'a str>) -> Option<String> {
        let mut all = actions.into_iter().chain(self.0.iter().map(String::as_str));
        let first = all.next()?;
        Some(match all.count() {
            0 => in_progress(first),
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
    use super::*;

    #[test]
    fn names_the_first_and_counts_the_others() {
        let mut p = Progress::default();
        assert_eq!(p.text([]), None);
        p.set("a", true);
        assert_eq!(p.text([]).as_deref(), Some("a: in progress…"));
        p.set("a", true);
        assert_eq!(p.text(["b"]).as_deref(), Some("b and 2 more: in progress…"));
        p.set("a", false);
        assert_eq!(
            p.text([]).as_deref(),
            Some("a: in progress…"),
            "one is left"
        );
        p.set("a", false);
        p.set("never started", false);
        assert_eq!(p.text([]), None);
    }
}
