//! The Stacks page over a fake host: which pull requests build on which, what holds them up,
//! and merging one with those below it.

#![allow(
    clippy::needless_pass_by_value,
    reason = "fixtures read better with owned json! values"
)]

use serde_json::{Value, json};
use vett_pkg_github::Stacks;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Call, Error, Surface};

fn pr(n: u64, base: &str, extra: Value) -> Value {
    let mut pr = json!({
        "repo": "o/vett", "number": n, "title": format!("Part {n}"), "author": "me",
        "state": "open", "draft": false, "head_ref": format!("b{n}"), "base_ref": base,
        "url": format!("https://github.com/o/vett/pull/{n}"),
        "updated_at": "2026-12-18T12:00:00Z", "mergeable": "mergeable", "labels": [],
        "review_status": { "status": "none", "comments": 0 },
        "ci_status": { "state": "success", "total": 1, "pending": 0, "failed": [] },
    });
    pr.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    pr
}

/// 1 ← 2 ← 3, with 4 on 1 too and 9 in no stack; 2 fails its checks and 4 conflicts.
fn stack() -> Vec<Value> {
    vec![
        pr(9, "main", json!({})),
        pr(4, "b1", json!({ "mergeable": "conflicting" })),
        pr(
            3,
            "b2",
            json!({ "mergeable": "unknown", "review_status": { "status": "pending" } }),
        ),
        pr(
            2,
            "b1",
            json!({ "ci_status": {
                "state": "failure", "total": 1, "pending": 0,
                "failed": [{ "name": "lint", "detail": "2 errors" }],
            } }),
        ),
        pr(
            1,
            "main",
            json!({ "review_status": { "status": "approved" } }),
        ),
    ]
}

fn projects() -> Value {
    json!([
        { "repo": "o/vett", "name": "vett", "default_branch": "main" },
        { "repo": "o/app", "name": "app", "default_branch": "main" },
    ])
}

/// A host listing `prs`, whose merges answer with checks of the pull requests `merges`.
fn host_of(prs: Vec<Value>, merges: &'static [u64]) -> FakeHost {
    FakeHost::start(Stacks::default(), move |name, args| {
        Ok(match name {
            "project.list" => projects(),
            "pr.list" => {
                let from = usize::try_from(args["offset"].as_u64().unwrap_or(0)).unwrap();
                let page: Vec<&Value> = prs.iter().skip(from).take(500).collect();
                json!({ "items": page, "warnings": [] })
            }
            "pr.merge" => {
                let checks: Vec<Value> = merges
                    .iter()
                    .flat_map(|n| {
                        ["draft", "conflicts"]
                            .map(|c| json!({ "pr": n, "name": c, "status": "ok", "detail": "" }))
                    })
                    .collect();
                json!({ "dry_run": true, "preview": { "checks": checks } })
            }
            _ => json!({ "ok": name }),
        })
    })
}

fn host() -> FakeHost {
    host_of(stack(), &[1, 2, 3])
}

fn column(rows: &[Value], key: &str) -> Vec<Value> {
    rows.iter().map(|r| r[key].clone()).collect()
}

/// The texts of a cell of tags.
fn texts(tags: &Value) -> String {
    let all = tags.as_array().into_iter().flatten();
    let texts: Vec<&str> = all.filter_map(|t| t["text"].as_str()).collect();
    texts.join(", ")
}

const ONE: &str = "o/vett#1";
const TWO: &str = "o/vett#2";
const THREE: &str = "o/vett#3";
const FOUR: &str = "o/vett#4";

#[test]
fn stacks_come_bottom_up_with_what_holds_them() {
    let mut h = host();
    let rows = h.source("stacks");
    assert_eq!(
        column(&rows, "chain"),
        ["#1 Part 1", "└ #2 Part 2", "  └ #3 Part 3", "└ #4 Part 4"]
    );
    let needs: Vec<String> = column(&rows, "needs").iter().map(texts).collect();
    assert_eq!(
        needs,
        [
            "✔ CI, ✔ approved",
            "holds up, ✘ CI",
            "waits, ✔ CI, ? conflicts, review asked",
            "holds up, conflict, ✔ CI"
        ]
    );
    assert_eq!(column(&rows, "holds"), [false, true, false, true]);
    assert_eq!(column(&rows, "waits"), [false, false, true, false]);
    assert_eq!(rows[2]["why"], "#2 (CI failing)");
    assert_eq!(rows[3]["why"], "conflicts with b1");
    assert_eq!(rows[2]["below"], json!(["#1", "#2"]));
    assert!(rows.iter().all(|r| r["stack"] == ONE));
    for key in ["project", "number", "title"] {
        assert!(rows.iter().all(|r| !r[key].is_null()), "{key}");
    }
    assert_eq!(rows[1]["project"], "vett");
    let calls = h.take_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[1].1,
        json!({ "scope": "all", "state": "open", "limit": 500 })
    );
}

#[test]
fn a_repository_s_branches_do_not_stack_on_another_s() {
    let other = pr(5, "b1", json!({ "repo": "o/app" }));
    let mut prs = vec![other, pr(6, "b5", json!({ "repo": "o/app" }))];
    prs.extend(stack());
    let rows = host_of(prs, &[]).source("stacks");
    assert_eq!(
        column(&rows, "id"),
        ["o/app#5", "o/app#6", ONE, TWO, THREE, FOUR]
    );
}

#[test]
fn a_stack_is_found_across_pages_of_the_list() {
    let mut prs = vec![pr(1000, "b1", json!({}))];
    prs.extend((2..600).map(|n| pr(n, "main", json!({}))));
    prs.push(pr(1, "main", json!({})));
    let mut h = host_of(prs, &[]);
    let rows = h.source("stacks");
    assert_eq!(column(&rows, "number"), [1, 1000]);
    let calls = h.take_calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].1["offset"], 500);
}

#[test]
fn what_could_not_be_read_is_said_and_hides_nothing() {
    for full in [false, true] {
        let mut h = host();
        h.set_primitives(move |name, args| match name {
            "project.list" => Ok(projects()),
            _ if !args["offset"].is_null() => Err(Error::failed("rate limited")),
            _ => {
                let mut items = stack();
                if full {
                    items.extend((100..595).map(|n| pr(n, "main", json!({}))));
                }
                Ok(json!({ "items": items, "warnings": [
                    { "repo": "o/app", "code": "forge", "message": "gone" },
                    { "repo": "o/vett", "code": "forge", "message": "no board", "board": true },
                ] }))
            }
        });
        let s = Screen::open(&mut h, "stacks", Surface::Tui);
        let text = s.text(&mut h);
        assert!(text.contains("Part 3"), "{text}");
        assert!(text.contains("not read: o/app: gone"), "{text}");
        assert!(!text.contains("no board"), "{text}");
        assert_eq!(text.contains("newest 500"), full, "{text}");
    }
}

#[test]
fn nothing_readable_is_an_error_and_not_an_empty_page() {
    let mut h = host();
    h.set_primitives(|name, _| match name {
        "project.list" => Ok(projects()),
        _ => Err(Error::failed("gh is not logged in")),
    });
    let out = h.request(Call::Source {
        tab: "stacks".into(),
    });
    assert!(out.unwrap_err().message.contains("not logged in"));
}

#[test]
fn merging_takes_what_is_below_and_asks_about_what_was_shown() {
    let mut h = host();
    let s = Screen::open(&mut h, "stacks", Surface::Tui);
    let input = |id: &str| s.action_input(&[id.to_owned()]);
    let run = |h: &mut FakeHost, id: &str, dry_run: bool| {
        h.request(Call::Action {
            tab: "stacks".into(),
            action: "merge".into(),
            rows: input(id),
            args: json!({ "method": "rebase", "force": true }),
            dry_run,
        })
    };
    h.take_calls();
    for dry_run in [true, false] {
        run(&mut h, THREE, dry_run).unwrap();
        let sent = json!({
            "repo": "o/vett", "number": 3, "method": "rebase", "stack": true, "force": true,
        });
        assert_eq!(h.take_calls(), [("pr.merge".to_owned(), sent)]);
    }
    // GitHub's stack is another one than the person saw.
    let refused = run(&mut h, TWO, true).unwrap_err();
    assert!(
        refused
            .message
            .contains("#1, #2, #3, but this page shows #1, #2:"),
        "{refused}"
    );
    assert!(h.action("stacks", "nope", input(ONE), Value::Null).is_err());
}

#[test]
fn keys_open_copy_jump_and_merge() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "stacks", Surface::Tui);
    s.focus(TWO);
    let url = "https://github.com/o/vett/pull/2";
    assert_eq!(s.press(&mut h, "o")["open_url"], url);
    assert_eq!(s.press(&mut h, "y")["copy"], url);
    assert_eq!(
        s.press(&mut h, "V")["open_tab"],
        json!({ "tab": "page:github:prs", "query": "repo:o/vett number:2" })
    );
    s.press(&mut h, "enter");
    let text = s.text(&mut h);
    for w in [
        "PR o/vett#2",
        "above #1; 1 builds on it",
        "CI failing",
        "lint: 2 errors",
        "no conflicts with b1; it may be behind it",
        "M merge",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.press(&mut h, "esc");
    assert_eq!(s.state["detail"], false);
    assert_eq!(s.press(&mut h, "esc"), json!({ "pass": true }));

    s.focus(THREE);
    s.press(&mut h, "M");
    let text = s.text(&mut h);
    assert!(
        text.contains("Merge o/vett #1, #2, #3, in this order?"),
        "{text}"
    );
    let done = s.submit(&mut h, "merge", json!({ "method": "merge" }));
    assert_eq!(
        (done.action.as_str(), done.rows),
        ("merge", vec![THREE.into()])
    );
    s.press(&mut h, "esc");

    // The form is about the row the action takes, not the highlighted one.
    s.select(&[ONE]);
    s.press(&mut h, "M");
    assert!(s.text(&mut h).contains("Merge o/vett#1?"));
    s.press(&mut h, "esc");
    s.select(&[ONE, TWO]);
    let refused = s.press(&mut h, "M");
    assert!(refused["notify"].as_str().unwrap().contains("select one"));
}

#[test]
fn what_cannot_merge_says_why() {
    let mut prs = stack();
    prs[4]["draft"] = json!(true);
    // 21 and 22 are based on each other.
    prs.extend([pr(21, "b22", json!({})), pr(22, "b21", json!({}))]);
    let mut h = host_of(prs, &[]);
    let mut s = Screen::open(&mut h, "stacks", Surface::Tui);
    let text = s.text(&mut h);
    assert!(text.contains("Loop"), "{text}");
    for (id, why) in [
        (ONE, "#1 is a draft"),
        (THREE, "#1 is a draft"),
        ("o/vett#22", "#21's base leads back to itself"),
    ] {
        s.focus(id);
        let effects = s.press(&mut h, "M");
        assert!(effects["notify"].as_str().unwrap().contains(why), "{id}");
        assert!(s.state.get("mode").is_none());
    }
    let mut h = host();
    let mut s = Screen::open(&mut h, "stacks", Surface::Tui);
    s.focus(FOUR);
    let effects = s.press(&mut h, "M");
    assert!(
        effects["notify"]
            .as_str()
            .unwrap()
            .contains("#4 conflicts with b1")
    );
    s.press(&mut h, "enter");
    assert!(s.text(&mut h).contains("needed: it conflicts with b1"));
}

#[test]
fn a_narrow_terminal_shows_chain_needs_and_what_holds_it() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "stacks", Surface::Tui);
    s.size = (80, 24);
    let text = s.text(&mut h);
    for w in ["└ #2 Part 2", "✘ CI", "holds up", "waits"] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.press(&mut h, "enter");
    let mut s = Screen::with_rows(&h, "stacks", Surface::Tui, &[]);
    s.size = (80, 24);
    let text = s.text(&mut h);
    assert!(text.contains("one's branch to start one"), "{text}");
}

#[test]
fn the_desktop_has_buttons_for_the_same() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "stacks", Surface::Gui);
    s.focus(THREE);
    let tree = s.render(&mut h).to_string();
    for w in [
        "Merge with those below…",
        "Go to pull request",
        "Copy URL",
        "Open on GitHub",
        "waits for",
    ] {
        assert!(tree.contains(w), "`{w}` in {tree}");
    }
    s.focus(FOUR);
    assert!(!s.render(&mut h).to_string().contains("those below…"));
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "stacks");
}

#[test]
fn nothing_is_built_on_a_fork_s_branch_of_the_same_name() {
    let rows = |fork: bool| {
        let mut host = FakeHost::start(vett_pkg_github::package(), move |name, _| {
            Ok(match name {
                "project.list" => json!([{ "name": "vett", "repo": "o/vett" }]),
                "pr.list" => json!({ "items": [
                    pr(1, "main", json!({ "head_ref": "dev", "cross_repository": fork })),
                    pr(2, "dev", json!({})),
                ] }),
                _ => json!({}),
            })
        });
        host.source("stacks").len()
    };
    assert_eq!((rows(false), rows(true)), (2, 0));
}

#[test]
fn a_phone_opens_a_pull_request_and_merges_it_with_those_below() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "stacks", Surface::Mobile);
    let list = s.render(&mut h).to_string();
    assert!(list.contains(r#""title":"chain""#), "{list}");
    s.focus(THREE);
    s.press(&mut h, "enter");
    let detail = s.render(&mut h).to_string();
    for w in ["o/vett#3", "Part 3", "waits for", "above #1, #2"] {
        assert!(detail.contains(w), "`{w}` in {detail}");
    }
    assert_eq!(
        s.tap(&mut h, "Copy URL")["copy"],
        "https://github.com/o/vett/pull/3"
    );
    assert_eq!(
        s.tap(&mut h, "Go to pull request")["open_tab"]["query"],
        "repo:o/vett number:3"
    );
    s.tap(&mut h, "Merge with those below…");
    let form = s.render(&mut h).to_string();
    assert!(
        form.contains("Merge o/vett #1, #2, #3, in this order?"),
        "{form}"
    );
    let done = s.submit(&mut h, "merge", json!({ "method": "rebase" }));
    assert_eq!(
        (done.action.as_str(), done.rows),
        ("merge", vec![THREE.into()])
    );
    s.tap(&mut h, "Back");

    // With another one selected the merge would be of that one.
    s.select(&[ONE]);
    let refused = s.tap(&mut h, "Merge with those below…");
    assert!(refused["notify"].as_str().unwrap().contains("others"));
    s.select(&[]);
    s.tap(&mut h, "Back");
    assert_eq!(s.render(&mut h).to_string(), list);

    s.focus(FOUR);
    s.press(&mut h, "enter");
    let detail = s.render(&mut h).to_string();
    assert!(!detail.contains("Merge with"), "it conflicts: {detail}");
    assert!(detail.contains("rebase or merge the base first"));
}
