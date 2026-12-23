//! How `keymaps.ron` names things: `page:PACKAGE:PAGE`, `pane:PACKAGE:PAGE:PANE`,
//! `action:PACKAGE:PAGE:ACTION` and `shell:GROUP:VERB`, the first word saying what it is.
//! The spelling before that (`package:context:action`, `vett:list:…`, `vett:shell:…`) is
//! still read. This is the only place that takes either apart.

/// First words with a meaning of their own, which no package may be called.
pub const RESERVED: &[&str] = &["action", "global", "page", "pane", "shell", "vett"];

/// Something vett does itself, by the name frontends know it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Own {
    List(&'static str),
    Shell(&'static str),
}

/// Where in its package an action is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At<'a> {
    Page(&'a str),
    /// The earlier spelling: `row`, `page`, or a name the package made up.
    Context(&'a str),
}

/// What a key is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    Own(Own),
    /// Go to this page.
    Page {
        package: &'a str,
        page: &'a str,
    },
    Action {
        package: &'a str,
        at: At<'a>,
        name: &'a str,
    },
}

/// Where a key is pressed: a group of `keymaps.ron`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place<'a> {
    Global,
    Page {
        package: &'a str,
        page: &'a str,
    },
    Pane {
        package: &'a str,
        page: &'a str,
        pane: &'a str,
    },
    /// The earlier spelling, `package:context`.
    Context {
        package: &'a str,
        context: &'a str,
    },
}

/// A shipped package that is part of another one now, with the pages it had.
struct Moved {
    from: &'static str,
    to: &'static str,
    pages: &'static [&'static str],
}

/// Pages and actions kept their names, so only the package differs.
const MOVED: &[Moved] = &[
    Moved {
        from: "prs",
        to: "github",
        pages: &["prs"],
    },
    Moved {
        from: "reviews",
        to: "github",
        pages: &["requests", "runs"],
    },
    Moved {
        from: "milestones",
        to: "github",
        pages: &["milestones", "items"],
    },
    Moved {
        from: "worktrees",
        to: "git",
        pages: &["worktrees"],
    },
    Moved {
        from: "builds",
        to: "rust",
        pages: &["builds"],
    },
];

/// The package that `package` is part of now, and the pages it had.
pub fn moved(package: &str) -> Option<(&'static str, &'static [&'static str])> {
    let m = MOVED.iter().find(|m| m.from == package)?;
    Some((m.to, m.pages))
}

/// What the package of `page` was called before, if `package` took it over.
pub fn formerly(package: &str, page: &str) -> Option<&'static str> {
    let m = MOVED
        .iter()
        .find(|m| m.to == package && m.pages.contains(&page))?;
    Some(m.from)
}

/// The packages that are part of `package` now.
pub fn parts(package: &str) -> impl Iterator<Item = &'static str> {
    MOVED
        .iter()
        .filter(move |m| m.to == package)
        .map(|m| m.from)
}

/// `package`, or the one it is part of now unless a package of that name `exists`.
pub fn current<'a>(package: &'a str, exists: impl Fn(&str) -> bool) -> &'a str {
    match moved(package) {
        Some((to, _)) if !exists(package) => to,
        _ => package,
    }
}

/// What vett does itself: `shell:GROUP:VERB`, and what it is.
const OWN: &[(&str, &str, Own)] = &[
    ("list", "up", Own::List("up")),
    ("list", "down", Own::List("down")),
    ("list", "top", Own::List("top")),
    ("list", "bottom", Own::List("bottom")),
    ("list", "page_up", Own::List("page_up")),
    ("list", "page_down", Own::List("page_down")),
    ("list", "select", Own::List("toggle_select")),
    ("list", "select_all", Own::List("select_all")),
    ("list", "clear", Own::List("select_none")),
    ("list", "query", Own::List("focus_query")),
    ("tab", "next", Own::Shell("next_tab")),
    ("tab", "prev", Own::Shell("prev_tab")),
    ("switch", "next", Own::Shell("next_page")),
    ("switch", "prev", Own::Shell("prev_page")),
    ("switch_alt", "next", Own::Shell("next_page_alt")),
    ("switch_alt", "prev", Own::Shell("prev_page_alt")),
    ("app", "projects", Own::Shell("focus_projects")),
    ("app", "diagnostics", Own::Shell("diagnostics")),
    ("app", "refresh", Own::Shell("refresh")),
    ("app", "help", Own::Shell("help")),
    ("app", "quit", Own::Shell("quit")),
];

/// The words between the colons; `None` when one is empty.
fn words(r: &str) -> Option<Vec<&str>> {
    let words: Vec<&str> = r.split(':').collect();
    words.iter().all(|w| !w.is_empty()).then_some(words)
}

/// Whether `r` names something of vett's own, known or not.
pub fn is_own(r: &str) -> bool {
    r.starts_with("shell:") || r.starts_with("vett:")
}

fn own(words: &[&str]) -> Option<Own> {
    OWN.iter()
        .find(|(group, verb, own)| match (words, own) {
            (["shell", g, v], _) => g == group && v == verb,
            (["vett", "list", n], Own::List(name)) | (["vett", "shell", n], Own::Shell(name)) => {
                n == name
            }
            _ => false,
        })
        .map(|(_, _, own)| *own)
}

/// How `own` is written.
pub fn name(own: Own) -> String {
    OWN.iter()
        .find(|(_, _, o)| *o == own)
        .map(|(group, verb, _)| format!("shell:{group}:{verb}"))
        .unwrap_or_default()
}

/// Whether `r` is spelt as before references said what they name.
pub fn is_old(r: &str) -> bool {
    r.starts_with("vett:")
        || matches!(
            target(r),
            Ok(Target::Action {
                at: At::Context(_),
                ..
            })
        )
}

/// Reads what a key is bound to.
pub fn target(r: &str) -> Result<Target<'_>, String> {
    let words = words(r).unwrap_or_default();
    if is_own(r) {
        return own(&words)
            .map(Target::Own)
            .ok_or_else(|| format!("no action `{r}`"));
    }
    match words[..] {
        ["action", package, page, name] => Ok(Target::Action {
            package,
            at: At::Page(page),
            name,
        }),
        ["page", package, page] => Ok(Target::Page { package, page }),
        ["pane", _, _, _] => Err(format!("`{r}` is a pane, not an action")),
        [package, context, name] if !RESERVED.contains(&package) => Ok(Target::Action {
            package,
            at: At::Context(context),
            name,
        }),
        _ => Err(format!("`{r}` is not `action:package:page:action`")),
    }
}

/// Reads the name of a group of keys.
pub fn place(group: &str) -> Option<Place<'_>> {
    match words(group)?[..] {
        ["global"] => Some(Place::Global),
        ["page", package, page] => Some(Place::Page { package, page }),
        ["pane", package, page, name] => Some(Place::Pane {
            package,
            page,
            pane: name,
        }),
        [package, context] if !RESERVED.contains(&package) => {
            Some(Place::Context { package, context })
        }
        _ => None,
    }
}

impl<'a> Place<'a> {
    /// The package whose keys these are; `None` for `global`.
    pub fn package(self) -> Option<&'a str> {
        match self {
            Place::Global => None,
            Place::Page { package, .. }
            | Place::Pane { package, .. }
            | Place::Context { package, .. } => Some(package),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{BUILTINS, GLOBAL};

    #[test]
    fn both_spellings_name_an_action() {
        let action = |at, package, name| Ok(Target::Action { package, at, name });
        assert_eq!(
            target("action:reviews:runs:post"),
            action(At::Page("runs"), "reviews", "post")
        );
        assert_eq!(
            target("reviews:run:post"),
            action(At::Context("run"), "reviews", "post")
        );
    }

    #[test]
    fn a_shipped_packages_earlier_name_still_leads_to_it() {
        assert_eq!(current("reviews", |_| false), "github");
        assert_eq!(current("reviews", |p| p == "reviews"), "reviews", "theirs");
        assert_eq!(current("tasks", |_| false), "tasks");
        assert_eq!(formerly("github", "runs"), Some("reviews"));
        assert_eq!(formerly("github", "nope"), None);
        assert_eq!(formerly("tasks", "tasks"), None);
        assert_eq!(
            parts("github").collect::<Vec<_>>(),
            ["prs", "reviews", "milestones"]
        );
    }

    #[test]
    fn a_page_is_somewhere_to_go() {
        assert_eq!(
            target("page:reviews:runs"),
            Ok(Target::Page {
                package: "reviews",
                page: "runs"
            })
        );
    }

    #[test]
    fn vetts_own_actions_have_two_spellings() {
        for (new, old, own) in [
            ("shell:list:down", "vett:list:down", Own::List("down")),
            (
                "shell:list:select",
                "vett:list:toggle_select",
                Own::List("toggle_select"),
            ),
            (
                "shell:list:clear",
                "vett:list:select_none",
                Own::List("select_none"),
            ),
            (
                "shell:list:query",
                "vett:list:focus_query",
                Own::List("focus_query"),
            ),
            (
                "shell:tab:next",
                "vett:shell:next_tab",
                Own::Shell("next_tab"),
            ),
            (
                "shell:app:projects",
                "vett:shell:focus_projects",
                Own::Shell("focus_projects"),
            ),
            ("shell:app:quit", "vett:shell:quit", Own::Shell("quit")),
        ] {
            assert_eq!(target(new), Ok(Target::Own(own)), "{new}");
            assert_eq!(target(old), Ok(Target::Own(own)), "{old}");
        }
    }

    /// A key added to either table without a name here could not be bound.
    #[test]
    fn every_key_of_vetts_own_can_be_named() {
        for (name, _) in BUILTINS {
            let r = format!("vett:list:{name}");
            assert_eq!(target(&r), Ok(Target::Own(Own::List(name))), "{r}");
        }
        for (name, _) in GLOBAL {
            let r = format!("vett:shell:{name}");
            assert_eq!(target(&r), Ok(Target::Own(Own::Shell(name))), "{r}");
        }
    }

    #[test]
    fn what_names_nothing_says_what_was_expected() {
        for (r, wanted) in [
            ("bad", "`bad` is not `action:package:page:action`"),
            ("action:reviews:post", "is not `action:package:page:action`"),
            (
                "action:reviews::post",
                "is not `action:package:page:action`",
            ),
            ("a:b:c:d", "is not `action:package:page:action`"),
            ("shell:list:fly", "no action `shell:list:fly`"),
            ("vett:list:fly", "no action `vett:list:fly`"),
            ("pane:prs:prs:detail", "is a pane, not an action"),
        ] {
            let e = target(r).unwrap_err();
            assert!(e.contains(wanted), "{r}: {e}");
        }
    }

    #[test]
    fn groups_are_places() {
        assert_eq!(place("global"), Some(Place::Global));
        assert_eq!(
            place("page:reviews:runs"),
            Some(Place::Page {
                package: "reviews",
                page: "runs"
            })
        );
        assert_eq!(
            place("pane:prs:prs:detail"),
            Some(Place::Pane {
                package: "prs",
                page: "prs",
                pane: "detail"
            })
        );
        assert_eq!(
            place("reviews:run"),
            Some(Place::Context {
                package: "reviews",
                context: "run"
            })
        );
        for bad in [
            "",
            "reviews",
            "page:reviews",
            "shell:list",
            "a:b:c",
            "page:a:",
        ] {
            assert_eq!(place(bad), None, "{bad}");
        }
    }
}
