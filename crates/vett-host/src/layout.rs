//! Which tab each page shows in: `tabs` of `vett.ron` over the pages the packages offer.

use std::collections::{BTreeMap, BTreeSet};

use crate::files::TabEntry;
use crate::reference::{self, Place};

/// A page of a running package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    pub package: String,
    pub page: String,
    /// Where its package would like its tab (see [`arrange`]).
    pub position: i64,
    pub shortcut: Option<String>,
    /// The tab its package puts it in: with its other pages of the same.
    pub tab: Option<String>,
}

impl Offered {
    /// The tab it has when `vett.ron` does not say.
    fn own_tab(&self) -> (&str, Option<&str>) {
        (&self.package, self.tab.as_deref())
    }

    /// `package:page`, its name outside the package.
    pub fn id(&self) -> String {
        format!("{}:{}", self.package, self.page)
    }
}

/// A tab of the bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placed {
    /// From `vett.ron`; else its first page's.
    pub title: Option<String>,
    pub shortcut: Option<String>,
    /// `package:page`, at least one.
    pub pages: Vec<String>,
}

/// The tabs of the bar in order, and what in `tabs` could not be done. `offered` has each
/// package's pages together, in the package's order. What a package puts in one tab, and
/// `tabs` has no page of, gets that tab after the others, by the position of its first page.
pub fn arrange(tabs: &[TabEntry], offered: &[Offered]) -> (Vec<Placed>, Vec<String>) {
    let mut problems = Vec::new();
    let mut placed: Vec<Placed> = Vec::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut mentioned: BTreeSet<(&str, Option<&str>)> = BTreeSet::new();
    for entry in tabs {
        let (title, shortcut, pages) = match entry {
            TabEntry::Page(page) => (None, None, std::slice::from_ref(page)),
            TabEntry::Tab(t) => (Some(t.title.clone()), t.key.clone(), t.pages.as_slice()),
        };
        let mut tab = Placed {
            title,
            shortcut,
            pages: Vec::new(),
        };
        for written in pages {
            let Some(Place::Page { package, page }) = reference::place(written) else {
                problems.push(format!("tabs: `{written}` is not `page:package:page`"));
                continue;
            };
            let package = reference::current(package, |p| offered.iter().any(|o| o.package == p));
            let id = format!("{package}:{page}");
            let Some(o) = offered
                .iter()
                .find(|o| o.package == package && o.page == page)
            else {
                problems.push(format!("tabs: no running package has `{written}`"));
                continue;
            };
            mentioned.insert(o.own_tab());
            if used.insert(id.clone()) {
                tab.pages.push(id);
            } else {
                problems.push(format!(
                    "tabs: `{written}` is placed twice; the first place counts"
                ));
            }
        }
        if !tab.pages.is_empty() {
            placed.push(tab);
        }
    }
    for o in offered {
        if mentioned.contains(&o.own_tab()) && !used.contains(&o.id()) {
            problems.push(format!("tabs: `page:{}` is in no tab", o.id()));
        }
    }
    let mut rest: Vec<(i64, Placed)> = Vec::new();
    let mut of_package: BTreeMap<(&str, Option<&str>), usize> = BTreeMap::new();
    for o in offered {
        if mentioned.contains(&o.own_tab()) {
            continue;
        }
        let at = *of_package.entry(o.own_tab()).or_insert_with(|| {
            rest.push((o.position, Placed::default()));
            rest.len() - 1
        });
        rest[at].1.pages.push(o.id());
    }
    rest.sort_by(|a, b| (a.0, &a.1.pages).cmp(&(b.0, &b.1.pages)));
    placed.extend(rest.into_iter().map(|(_, tab)| tab));
    shortcuts(&mut placed, offered, &mut problems);
    (placed, problems)
}

/// Gives each tab its key: the ones written first, then the first page's own where that is
/// still free.
fn shortcuts(placed: &mut [Placed], offered: &[Offered], problems: &mut Vec<String>) {
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    for tab in placed.iter_mut() {
        let Some(key) = tab.shortcut.clone() else {
            continue;
        };
        let title = tab.title.clone().unwrap_or_default();
        if let Some(owner) = owners.get(&key) {
            problems.push(format!(
                "tabs: `{title}`: the key `{key}` is already `{owner}`'s"
            ));
            tab.shortcut = Some(String::new());
        } else {
            owners.insert(key, title);
        }
    }
    for tab in placed.iter_mut() {
        if tab.shortcut.is_none() {
            tab.shortcut = offered
                .iter()
                .find(|o| Some(&o.id()) == tab.pages.first())
                .and_then(|o| o.shortcut.clone())
                .filter(|key| owners.insert(key.clone(), String::new()).is_none());
        }
        // Refused above: it gets none rather than its page's.
        tab.shortcut = tab.shortcut.take().filter(|key| !key.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::RootConfig;

    fn offered() -> Vec<Offered> {
        [
            ("reviews", "requests", 30, Some("r")),
            ("reviews", "runs", 31, None),
            ("tasks", "tasks", 50, Some("t")),
            ("prs", "prs", 20, Some("p")),
        ]
        .map(|(package, page, position, shortcut)| Offered {
            package: package.into(),
            page: page.into(),
            position,
            shortcut: shortcut.map(str::to_owned),
            tab: None,
        })
        .to_vec()
    }

    /// Each tab as `title(shortcut)=page,page`, and the problems.
    fn arranged(tabs: &str) -> (Vec<String>, Vec<String>) {
        let root: RootConfig = crate::files::ron_options()
            .from_str(&format!("(tabs: [{tabs}])"))
            .unwrap();
        let (placed, problems) = arrange(&root.tabs.unwrap(), &offered());
        let shown = placed
            .into_iter()
            .map(|t| {
                format!(
                    "{}({})={}",
                    t.title.unwrap_or_default(),
                    t.shortcut.unwrap_or_default(),
                    t.pages.join(",")
                )
            })
            .collect();
        (shown, problems)
    }

    #[test]
    fn without_tabs_each_package_has_one() {
        let (tabs, problems) = arranged("");
        assert_eq!(
            tabs,
            [
                "(p)=prs:prs",
                "(r)=reviews:requests,reviews:runs",
                "(t)=tasks:tasks"
            ]
        );
        assert_eq!(problems, [""; 0]);
    }

    #[test]
    fn tabs_mix_packages_and_the_unmentioned_follow() {
        let (tabs, problems) = arranged(
            r#"(title: "Work", key: "w", pages: ["page:tasks:tasks", "page:reviews:runs"]),
               "page:reviews:requests""#,
        );
        assert_eq!(
            tabs,
            [
                "Work(w)=tasks:tasks,reviews:runs",
                "(r)=reviews:requests",
                "(p)=prs:prs"
            ]
        );
        assert_eq!(problems, [""; 0]);
    }

    #[test]
    fn what_cannot_be_placed_is_reported() {
        for (written, tabs, problem) in [
            (
                r#""page:prs:prs", "page:tasks:tasks", "page:reviews:requests""#,
                vec!["(p)=prs:prs", "(t)=tasks:tasks", "(r)=reviews:requests"],
                "`page:reviews:runs` is in no tab",
            ),
            (
                r#""page:prs:prs", "page:tasks:tasks", (title: "X", pages: ["page:prs:prs", "page:reviews:requests", "page:reviews:runs"])"#,
                vec![
                    "(p)=prs:prs",
                    "(t)=tasks:tasks",
                    "X(r)=reviews:requests,reviews:runs",
                ],
                "`page:prs:prs` is placed twice",
            ),
            (
                r#"(title: "Gone", pages: ["page:nobody:x"]), "page:prs:prs", "page:tasks:tasks", (title: "R", pages: ["page:reviews:requests", "page:reviews:runs"])"#,
                vec![
                    "(p)=prs:prs",
                    "(t)=tasks:tasks",
                    "R(r)=reviews:requests,reviews:runs",
                ],
                "no running package has `page:nobody:x`",
            ),
            (
                r#"(title: "A", key: "p", pages: ["page:tasks:tasks"]), (title: "B", key: "p", pages: ["page:reviews:requests", "page:reviews:runs"])"#,
                vec![
                    "A(p)=tasks:tasks",
                    "B()=reviews:requests,reviews:runs",
                    "()=prs:prs",
                ],
                "`B`: the key `p` is already `A`'s",
            ),
            (
                r#""prs", "page:prs:prs", "page:tasks:tasks", (title: "R", pages: ["page:reviews:requests", "page:reviews:runs"])"#,
                vec![
                    "(p)=prs:prs",
                    "(t)=tasks:tasks",
                    "R(r)=reviews:requests,reviews:runs",
                ],
                "`prs` is not `page:package:page`",
            ),
        ] {
            let (got, problems) = arranged(written);
            assert_eq!(got, tabs, "{written}");
            assert_eq!(problems.len(), 1, "{written}: {problems:?}");
            assert!(problems[0].contains(problem), "{written}: {problems:?}");
        }
    }

    /// Everything `arranged` would report as unplaced, placed.
    const REST: &str = r#""page:tasks:tasks", "page:reviews:requests", "page:reviews:runs""#;

    #[test]
    fn a_tab_without_pages_is_none() {
        let (tabs, problems) = arranged(&format!(r#"(title: "E", pages: []), {REST}"#));
        assert_eq!(
            tabs,
            [
                "(t)=tasks:tasks",
                "(r)=reviews:requests",
                "()=reviews:runs",
                "(p)=prs:prs"
            ]
        );
        assert_eq!(problems, [""; 0]);
    }

    #[test]
    fn a_page_twice_in_one_tab_shows_once() {
        let (tabs, problems) = arranged(
            r#"(title: "P", pages: ["page:prs:prs", "page:prs:prs"]), "page:tasks:tasks""#,
        );
        assert_eq!(tabs[0], "P(p)=prs:prs");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("placed twice"), "{problems:?}");
    }

    #[test]
    fn a_written_key_beats_the_one_a_package_wishes_for() {
        // `prs` comes first and would like `p` itself.
        let (tabs, problems) = arranged(
            r#""page:prs:prs", (title: "Mine", key: "p", pages: ["page:tasks:tasks"]),
               "page:reviews:requests", "page:reviews:runs""#,
        );
        assert_eq!(tabs[..2], ["()=prs:prs", "Mine(p)=tasks:tasks"]);
        assert_eq!(problems, [""; 0]);
    }

    #[test]
    fn equal_positions_go_by_name_whatever_the_order_offered() {
        let page = |package: &str| Offered {
            tab: None,
            package: package.into(),
            page: "main".into(),
            position: 5,
            shortcut: None,
        };
        for names in [["a", "b", "c"], ["c", "a", "b"]] {
            let (placed, _) = arrange(&[], &names.map(page));
            let pages: Vec<_> = placed.into_iter().flat_map(|t| t.pages).collect();
            assert_eq!(pages, ["a:main", "b:main", "c:main"], "{names:?}");
        }
    }

    #[test]
    fn a_package_that_comes_back_has_its_place_again() {
        let tabs = [r#""page:tasks:tasks""#, r#""page:prs:prs""#].join(",");
        let root: RootConfig = crate::files::ron_options()
            .from_str(&format!("(tabs: [{tabs}])"))
            .unwrap();
        let tabs = root.tabs.unwrap();
        let all = offered();
        let before = arrange(&tabs, &all);
        let without: Vec<_> = all
            .iter()
            .filter(|o| o.package != "tasks")
            .cloned()
            .collect();
        let (placed, problems) = arrange(&tabs, &without);
        assert_eq!(placed[0].pages, ["prs:prs"]);
        assert!(problems[0].contains("no running package has `page:tasks:tasks`"));
        assert_eq!(arrange(&tabs, &all), before);
        assert_eq!(arrange(&tabs, &[]).0, []);
    }

    #[test]
    fn a_package_fills_the_tabs_it_names() {
        let page = |page: &str, position, tab: &str| Offered {
            package: "github".into(),
            page: page.into(),
            position,
            shortcut: None,
            tab: Some(tab.into()),
        };
        let mut all = vec![
            page("prs", 20, "Pull requests"),
            page("requests", 30, "Reviews"),
            page("runs", 31, "Reviews"),
            page("milestones", 60, "Milestones"),
        ];
        all.push(Offered {
            package: "tasks".into(),
            page: "tasks".into(),
            position: 50,
            shortcut: None,
            tab: None,
        });
        let pages = |tabs: &[TabEntry]| {
            let (placed, problems) = arrange(tabs, &all);
            let pages: Vec<String> = placed.iter().map(|t| t.pages.join(",")).collect();
            (pages, problems)
        };
        let (tabs, problems) = pages(&[]);
        assert_eq!(
            tabs,
            [
                "github:prs",
                "github:requests,github:runs",
                "tasks:tasks",
                "github:milestones"
            ]
        );
        assert_eq!(problems, [""; 0]);
        // Placing one page moves its tab only; written before the packages merged.
        let (tabs, problems) = pages(&[TabEntry::Page("page:reviews:runs".into())]);
        assert_eq!(
            tabs,
            [
                "github:runs",
                "github:prs",
                "tasks:tasks",
                "github:milestones"
            ]
        );
        assert_eq!(problems, ["tabs: `page:github:requests` is in no tab"]);
    }
}
