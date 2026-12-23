//! The shipped packages that became part of another one, so that what names them by their
//! earlier name still finds them.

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
pub fn current(package: &str, exists: impl Fn(&str) -> bool) -> &str {
    match moved(package) {
        Some((to, _)) if !exists(package) => to,
        _ => package,
    }
}

/// Actions that went to the package that does their work, which adds them to the same page.
const ACTIONS: &[(&str, &str, &str, &str, &str)] = &[
    ("github", "prs", "task", "tasks", "tasks:new_from_pr"),
    ("github", "items", "task", "tasks", "tasks:new_from_issue"),
];

/// Where the action `name` of `package` went, if it did: the package and its `page:name`.
/// `page`: the one it was on, when known.
pub fn action(
    package: &str,
    page: Option<&str>,
    name: &str,
) -> Option<(&'static str, &'static str)> {
    let (package, had) = moved(package).map_or((package, None), |(now, had)| (now, Some(had)));
    ACTIONS
        .iter()
        .find(|(p, g, n, ..)| {
            *p == package
                && *n == name
                && page.is_none_or(|page| page == *g)
                && had.is_none_or(|had| had.contains(g))
        })
        .map(|(.., to, id)| (*to, *id))
}

/// What the page `package:page` is called now, if its package became part of another one.
pub fn page(id: &str) -> Option<String> {
    let (package, page) = id.split_once(':')?;
    let (to, pages) = moved(package)?;
    pages.contains(&page).then(|| format!("{to}:{page}"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(page("reviews:runs"), Some("github:runs".into()));
        assert_eq!(page("reviews:prs"), None);
        assert_eq!(page("tasks:tasks"), None);
    }

    #[test]
    fn an_action_went_where_its_work_is_done() {
        let pr = Some(("tasks", "tasks:new_from_pr"));
        assert_eq!(action("github", Some("prs"), "task"), pr);
        assert_eq!(action("prs", None, "task"), pr);
        let issue = Some(("tasks", "tasks:new_from_issue"));
        assert_eq!(action("milestones", None, "task"), issue);
        assert_eq!(action("github", Some("requests"), "task"), None);
        assert_eq!(action("reviews", None, "task"), None);
        assert_eq!(action("github", Some("prs"), "merge"), None);
    }
}
