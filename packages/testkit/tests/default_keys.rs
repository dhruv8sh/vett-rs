//! The default keys of the shell and every first-party package, taken together: no key may
//! mean two things in one place, and one verb has one key.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use vett_host::bindings::{Catalog, KeyFile, Resolved};
use vett_pkg_testkit::FakeHost;
use vett_sdk::protocol::Declaration;

fn declare(package: impl vett_sdk::Package + 'static) -> Declaration {
    FakeHost::start(package, |_, _| Ok(Value::Null))
        .declaration()
        .clone()
}

fn packages() -> Vec<(&'static str, Declaration)> {
    vec![
        ("dashboard", declare(vett_pkg_dashboard::package())),
        ("git", declare(vett_pkg_git::package())),
        ("github", declare(vett_pkg_github::package())),
        ("rust", declare(vett_pkg_rust::package())),
        ("settings", declare(vett_pkg_settings::Settings::default())),
        ("tasks", declare(vett_pkg_tasks::Tasks)),
    ]
}

fn resolve(packages: &[(&str, Declaration)], file: &KeyFile) -> Resolved {
    let mut catalog = Catalog::default();
    for (name, declaration) in packages {
        catalog.add(name, declaration, &[]);
    }
    for text in [
        vett_pkg_dashboard::MANIFEST,
        vett_pkg_git::MANIFEST,
        vett_pkg_github::MANIFEST,
        vett_pkg_rust::MANIFEST,
        vett_pkg_settings::MANIFEST,
        vett_pkg_tasks::MANIFEST,
    ] {
        let m: vett_pkg_testkit::Manifest = vett_host::files::ron_options().from_str(text).unwrap();
        catalog.add_to_pages(&m.name, &m.adds);
    }
    catalog.resolve(file)
}

/// The key a command of this name has wherever it exists.
const VERBS: &[(&str, &str)] = &[
    ("open", "o"),
    ("terminal", "t"),
    ("editor", "e"),
    ("remove", "x"),
    ("delete", "x"),
    ("copy", "y"),
    ("copy_url", "y"),
    ("copy_path", "y"),
    ("copy_branch", "y"),
    ("new_from_pr", "l"),
    ("new_from_issue", "l"),
    ("build_here", "b"),
    ("post", "P"),
    ("labels", "L"),
    ("milestone", "m"),
    ("cancel", "c"),
];

/// Every conflict among the default keys, in words.
fn conflicts(packages: &[(&str, Declaration)]) -> Vec<String> {
    let resolved = resolve(packages, &KeyFile::default());
    let mut out = resolved.problems.clone();
    out.extend(resolved.not_added.iter().cloned());

    // vett's own keys, each used once.
    let mut own = BTreeMap::new();
    for (name, keys) in resolved.builtins.iter().chain(&resolved.global) {
        for key in keys {
            if let Some(other) = own.insert(key.as_str(), name.as_str()) {
                out.push(format!("`{key}` is both {other} and {name}"));
            }
        }
    }

    // Tab chords come before every other key.
    let mut shortcuts = BTreeMap::new();
    for (package, declaration) in packages {
        for (tab, spec) in &declaration.tabs {
            let Some(shortcut) = spec["shortcut"].as_str() else {
                continue;
            };
            if let Some(other) = shortcuts.insert(shortcut.to_owned(), tab.clone()) {
                out.push(format!("tabs {other} and {tab} share `{shortcut}`"));
            }
            for chord in [format!("ctrl+{shortcut}"), format!("alt+{shortcut}")] {
                if let Some(name) = own.get(chord.as_str()) {
                    out.push(format!("{package}'s tab shortcut hides {name} (`{chord}`)"));
                }
            }
        }
    }

    out.extend(resolved.problems.iter().cloned());
    for (tab, bindings) in &resolved.tabs {
        let mut used: BTreeMap<&str, &str> = BTreeMap::new();
        let mut verbs: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for b in bindings {
            let key = b.key.as_str();
            let name = b.action.rsplit(':').next().unwrap_or_default();
            verbs.entry(name).or_default().insert(key);
            if let Some(other) = used.insert(key, &b.action)
                && other != b.action
            {
                out.push(format!("{tab}: `{key}` runs both {other} and {}", b.action));
            }
            // What a package may take over from vett, and why it is harmless.
            let allowed = match own.get(key) {
                None => true,
                // Closes, or passes on to clear the selection.
                Some(&"select_none") => matches!(name, "close" | "esc"),
                // `F` focuses projects there instead.
                Some(&"focus_projects") => key == "P" && matches!(name, "post" | "parent"),
                // The same verb.
                Some(&own) => own == name,
            };
            if !allowed {
                out.push(format!("{tab}: {} hides vett's `{key}`", b.action));
            }
        }
        for (name, key) in VERBS {
            if verbs.get(name).is_some_and(|keys| !keys.contains(key)) {
                out.push(format!("{tab}: `{name}` is not on `{key}`"));
            }
        }
    }
    out
}

#[test]
fn no_default_binding_conflicts() {
    let found = conflicts(&packages());
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn a_conflicting_default_is_found() {
    let mut all = packages();
    let dashboard = &mut all[0].1;
    for c in &mut dashboard.commands {
        match c.name.as_str() {
            "remove" => c.keys = vec!["D".into()],
            "sync" => c.keys = vec!["n".into()],
            "next_panel" => c.keys = vec!["]".into()],
            _ => {}
        }
    }
    let found = conflicts(&all).join("\n");
    for expected in [
        "hides vett's `D`",
        "`n` runs both",
        "`remove` is not on `x`",
        "`action:dashboard:projects:next_panel` cannot be on `]`",
    ] {
        assert!(found.contains(expected), "{expected}: {found}");
    }
}

/// A `keymaps.ron` written before these defaults changed lists the old keys, and keeps them.
#[test]
fn an_earlier_keymaps_file_keeps_its_keys() {
    let file = KeyFile::parse(
        r#"{
            "global": { "P": "vett:shell:focus_projects", "q": "vett:shell:quit" },
            "dashboard:row": { "D": "dashboard:row:remove", "c": "dashboard:row:editor" },
            "worktrees:page": { "P": "worktrees:page:prune" },
        }"#,
    )
    .unwrap();
    let r = resolve(&packages(), &file);
    assert!(r.problems.is_empty(), "{:#?}", r.problems);
    let keys = |tab: &str, action: &str| -> Vec<String> {
        r.tabs[tab]
            .iter()
            .filter(|b| b.action == action)
            .map(|b| b.key.clone())
            .collect()
    };
    assert_eq!(keys("dashboard:projects", "dashboard:row:remove"), ["D"]);
    assert_eq!(keys("dashboard:projects", "dashboard:row:editor"), ["c"]);
    assert_eq!(keys("git:worktrees", "worktrees:page:prune"), ["P"]);
    assert_eq!(r.global["focus_projects"], ["P"]);
    assert_eq!(r.global["quit"], ["q"]);
    // Actions the file never mentioned have the new defaults.
    assert_eq!(r.global["refresh"], ["r", "f5"]);
}

#[test]
fn tasks_and_builds_start_from_the_rows_of_other_packages() {
    let resolved = resolve(&packages(), &KeyFile::default());
    for (page, key, action) in [
        ("github:prs", "l", "action:tasks:tasks:new_from_pr"),
        ("github:requests", "l", "action:tasks:tasks:new_from_pr"),
        ("github:items", "l", "action:tasks:tasks:new_from_issue"),
        ("tasks:tasks", "b", "action:rust:builds:build_here"),
        ("git:worktrees", "b", "action:rust:builds:build_here"),
    ] {
        let bound = resolved.tabs[page].iter().find(|b| b.key == key);
        let bound = bound.unwrap_or_else(|| panic!("{page} `{key}`"));
        assert_eq!(bound.action, action);
        assert!(bound.row && bound.from.is_some(), "{bound:?}");
    }
}

/// A click on a row shows its details on every page that has some, whatever `enter` does.
#[test]
fn one_command_of_a_page_is_for_clicks() {
    let mut without = Vec::new();
    for (package, d) in packages() {
        for tab in d.tabs.keys() {
            let clicks: Vec<_> = d
                .commands
                .iter()
                .filter(|c| c.tab == *tab && c.on_click)
                .collect();
            match clicks[..] {
                [] => without.push(format!("{package}:{tab}")),
                [c] => assert!(
                    c.on_item && !c.keys.is_empty(),
                    "{package}:{tab}:{}",
                    c.name
                ),
                _ => panic!("{package}:{tab} has several"),
            }
        }
    }
    assert_eq!(without, Vec::<String>::new());
}

/// `ctrl+1` and `alt+1` go to tabs; a bare digit is no package's.
#[test]
fn no_default_key_is_a_digit() {
    let digits: Vec<String> = packages()
        .into_iter()
        .flat_map(|(package, d)| {
            let of = d.commands.into_iter().filter(|c| {
                let digit = |k: &String| k.len() == 1 && k.as_bytes()[0].is_ascii_digit();
                c.keys.iter().any(digit)
            });
            of.map(|c| format!("{package}:{}:{}", c.tab, c.name))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(digits, Vec::<String>::new());
}
