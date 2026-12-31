//! The Costs page over real pipes: rows from mocked reports, what is added up for the focused
//! projects, both surfaces' trees and components, and every key.

use serde_json::{Value, json};
use vett_pkg_dashboard::package;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

const NOTE: &str = "interactive sessions launched in a terminal are not tracked";

/// `(period from which it counts, project, action, day, model, dollars)` of each call.
type Call = (
    usize,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    f64,
);

/// Today is 2026-12-19. The index is into today, 24h, 7d, 30d: the first that has the call.
const CALLS: [Call; 6] = [
    (0, "vett", "review", "2026-12-19", "opus", 2.0),
    (0, "site", "review", "2026-12-19", "opus", 1.0),
    (1, "vett", "helper", "2026-12-18", "haiku", 0.004),
    (2, "-", "pr_issue", "2026-12-15", "-", 0.5),
    (3, "site", "helper", "2026-12-01", "haiku", 4.0),
    // The day the month begins within.
    (3, "vett", "review", "2026-11-19", "opus", 8.0),
];

fn report(args: &Value) -> Value {
    let periods = ["today", "24h", "7d", "30d"];
    let since = periods.iter().position(|p| args["since"] == *p).unwrap();
    let mut rows: Vec<(String, u64, f64)> = Vec::new();
    let mut total = (0, 0.0);
    for (from, project, action, day, model, usd) in CALLS {
        if from > since || args["project"].as_str().is_some_and(|p| p != project) {
            continue;
        }
        let key = match args["by"].as_str().unwrap() {
            "project" => project,
            "action" => action,
            "day" => day,
            "model" => model,
            other => panic!("by {other}"),
        };
        total = (total.0 + 1, total.1 + usd);
        match rows.iter_mut().find(|r| r.0 == key) {
            Some(r) => (r.1, r.2) = (r.1 + 1, r.2 + usd),
            None => rows.push((key.to_owned(), 1, usd)),
        }
    }
    if args["by"] == "day" {
        rows.sort_by(|a, b| a.0.cmp(&b.0));
    } else {
        rows.sort_by(|a, b| b.2.total_cmp(&a.2));
    }
    let row = |key: &str, calls: u64, usd: f64| {
        json!({
            "key": key, "calls": calls, "cost_usd": usd, "input_tokens": 1_234_567,
            "output_tokens": 900, "cache_read_tokens": 0, "cache_write_tokens": 0,
        })
    };
    json!({
        "since": "2026-12-19T00:00:00Z", "by": args["by"],
        "rows": rows.iter().map(|r| row(&r.0, r.1, r.2)).collect::<Vec<_>>(),
        "total": row("total", total.0, total.1), "note": NOTE,
    })
}

fn cap(cap: Option<f64>, spent: f64, level: &str, scope: &str) -> Value {
    json!({
        "daily": [{"day": "2026-12-18", "cost_usd": 0.004}, {"day": "2026-12-19", "cost_usd": 3.0}],
        "cap": {"cap_usd": cap, "spent_usd": spent, "level": level, "scope": scope}, "note": NOTE,
    })
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "the signature the fake host takes"
)]
fn answer(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "cost.report" => report(args),
        "cost.summary" if args["project"] == "vett" => cap(Some(2.0), 2.0, "reached", "project"),
        "cost.summary" => cap(Some(10.0), 3.0, "under", "global"),
        "project.list" => json!([{"name": "vett"}, {"name": "site"}, {"name": "idle"}]),
        other => panic!("{other} is not for this page"),
    })
}

fn host() -> FakeHost {
    FakeHost::start(package(), answer)
}

fn open(host: &mut FakeHost, surface: Surface, query: &str) -> Screen {
    let mut s = Screen::open(host, "costs", surface);
    s.query = query.into();
    s
}

/// Presses `key` and follows the query it sets.
fn turn(s: &mut Screen, host: &mut FakeHost, key: &str) -> String {
    let effects = s.press(host, key);
    s.query = effects["query"].as_str().expect("a query").into();
    s.query.clone()
}

/// Has the page follow the focus, as the frontends do with the component's effects.
fn focus(s: &mut Screen, host: &mut FakeHost, projects: &[&str]) {
    s.focus = projects.iter().map(|p| (*p).to_owned()).collect();
    let tree = s.render(host).to_string();
    assert!(tree.contains(r#""id":"follow""#), "{tree}");
    let surface = std::mem::replace(&mut s.surface, Surface::Gui);
    let effects = s.click(host, "follow", "loading…");
    s.surface = surface;
    s.query = effects["query"].as_str().expect("a query").into();
    let tree = s.render(host).to_string();
    assert!(!tree.contains(r#""id":"follow""#), "{tree}");
}

fn has(text: &str, wanted: &[&str]) {
    for w in wanted {
        assert!(text.contains(w), "`{w}` not on screen:\n{text}");
    }
}

const START: &str = "by:action since:7d scope:all";

#[test]
fn it_starts_with_one_grouping_of_one_period() {
    assert_eq!(host().declaration().tabs["costs"]["initial_query"], START);
}

#[test]
fn every_grouping_and_period_is_loaded_once_and_only_read() {
    let mut host = host();
    let rows = host.source("costs");
    let calls = host.take_calls();
    assert!(calls.iter().all(|(name, _)| name == "cost.report"));
    for by in ["project", "action", "day", "model"] {
        for since in ["today", "24h", "7d", "30d"] {
            let wanted = json!({ "by": by, "since": since });
            assert_eq!(
                calls.iter().filter(|c| c.1 == wanted).count(),
                1,
                "{wanted}"
            );
        }
    }
    // The others are of each project with calls, by all but the project.
    assert_eq!(calls.len(), 16 + 4 * 2 * 3);

    let of = |by: &str, since: &str, project: Option<&str>| -> Vec<(String, String, String)> {
        rows.iter()
            .filter(|r| r["by"] == by && r["since"] == since && r["project"].as_str() == project)
            .map(|r| {
                let text = |k: &str| r[k].as_str().unwrap().to_owned();
                (text(by), text("cost"), text("share"))
            })
            .collect()
    };
    let row = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
    assert_eq!(
        of("action", "7d", None),
        [
            row("review", "$3.00", "86%"),
            row("pr_issue", "$0.50", "14%"),
            row("helper", "$0.0040", "<1%")
        ]
    );
    assert_eq!(
        of("action", "7d", Some("vett")),
        [
            row("review", "$2.00", "100%"),
            row("helper", "$0.0040", "<1%")
        ]
    );
    // The newest day first.
    assert_eq!(of("day", "7d", None)[0].0, "2026-12-19");
    assert_eq!(of("model", "7d", None)[1].0, "unknown");
    // What belongs to no project must not pass a focus on one.
    assert_eq!(of("project", "7d", Some("no project")).len(), 1);
}

#[test]
fn a_single_project_needs_no_reports_of_its_own() {
    let mut host = FakeHost::start(package(), |name, args| {
        let mut args = args.clone();
        assert!(args["project"].is_null(), "{args}");
        args["project"] = json!("vett");
        answer(name, &args)
    });
    let rows = host.source("costs");
    assert_eq!(host.take_calls().len(), 16);
    let own = |r: &&Value| r["project"] == "vett" && r["by"] == "model" && r["since"] == "7d";
    assert_eq!(rows.iter().filter(own).count(), 2);
}

#[test]
fn totals_never_add_up_groupings_or_what_is_not_in_focus() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Tui, START);
    for by in ["project", "action", "day", "model"] {
        s.query = format!("by:{by} since:7d scope:all");
        has(&s.text(&mut host), &["$3.50 for 4 calls, last 7 days"]);
    }
    // A filter of one's own narrows the table, not what the period cost.
    s.query = format!("{START} review");
    has(&s.text(&mut host), &["(1)", "$3.50 for 4 calls"]);

    s.query = START.into();
    focus(&mut s, &mut host, &["VETT"]);
    assert_eq!(s.query, "by:action since:7d scope:project");
    let text = s.text(&mut host);
    has(
        &text,
        &[
            "$2.00 for 2 calls",
            "By action, last 7 days (2)",
            "$2.00 of $2.00 used today by this project (100%)",
        ],
    );
    assert!(!text.contains("pr_issue"), "{text}");

    s.focus = vec!["vett".into(), "site".into()];
    let text = s.text(&mut host);
    has(
        &text,
        &[
            "$3.00 for 3 calls",
            "of the row's own project",
            "$3.00 of $10.00 used today by all projects (30%)",
            "site",
        ],
    );
    s.focus = vec!["idle".into()];
    has(
        &s.text(&mut host),
        &["$0.00 for 0 calls", "no agent calls in the last 7 days"],
    );
    focus(&mut s, &mut host, &[]);
    assert_eq!(s.query, START);
    has(&s.text(&mut host), &["$3.50 for 4 calls"]);

    // By project, a focus needs no other rows.
    s.query = "by:project since:7d scope:all".into();
    has(&s.text(&mut host), &["vett", "site", "no project", "(3)"]);
    s.focus = vec!["vett".into()];
    let text = s.text(&mut host);
    has(&text, &["(1)", "of the cost of all projects"]);
    assert!(!text.contains("no project"), "{text}");
}

#[test]
fn groupings_are_never_mixed_in_one_table() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Tui, "");
    for query in [
        "",
        "review",
        "by:day by:model since:7d scope:all",
        "by:day since:7d scope:all OR review",
    ] {
        s.query = query.into();
        has(&s.text(&mut host), &["the query must name one"]);
        assert_eq!(s.press(&mut host, "l")["query"], START);
    }
}

#[test]
fn keys_turn_the_grouping_and_the_period() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Tui, START);
    has(&s.text(&mut host), &["[action]", "[7d]"]);
    assert_eq!(turn(&mut s, &mut host, "l"), "by:day since:7d scope:all");
    assert_eq!(
        turn(&mut s, &mut host, "right"),
        "by:model since:7d scope:all"
    );
    assert_eq!(
        turn(&mut s, &mut host, "l"),
        "by:project since:7d scope:all"
    );
    assert_eq!(turn(&mut s, &mut host, "h"), "by:model since:7d scope:all");
    assert_eq!(turn(&mut s, &mut host, "left"), "by:day since:7d scope:all");
    assert_eq!(turn(&mut s, &mut host, "p"), "by:day since:30d scope:all");
    has(&s.text(&mut host), &["[day]", "[30d]", "2026-12-01"]);
    // The period keeps a filter; another grouping has other rows.
    s.query.push_str(" 2026-12");
    assert_eq!(
        turn(&mut s, &mut host, "p"),
        "by:day since:today scope:all 2026-12"
    );
    assert_eq!(
        turn(&mut s, &mut host, "h"),
        "by:action since:today scope:all"
    );
    s.focus = vec!["vett".into()];
    assert_eq!(
        turn(&mut s, &mut host, "p"),
        "by:action since:24h scope:project"
    );
}

#[test]
fn a_row_opens_and_closes() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Tui, START);
    s.focus("7d/action//review");
    assert_eq!(s.press(&mut host, "esc"), json!({"pass": true}));
    s.press(&mut host, "enter");
    has(
        &s.text(&mut host),
        &[
            "Agent calls",
            "all together",
            "per call",
            "$1.50",
            "1,234,567",
        ],
    );
    s.press(&mut host, "esc");
    assert!(!s.text(&mut host).contains("per call"));
    s.query = "by:action since:7d scope:all nothing".into();
    assert_eq!(
        s.press(&mut host, "enter"),
        json!({"notify": "no row selected"})
    );
    has(&s.text(&mut host), &["nothing matches the query"]);
}

#[test]
fn the_cap_leads_to_its_setting() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Tui, START);
    let at = |scope: &str| {
        json!({"open_tab": {
            "tab": "page:settings:settings",
            "query": format!("key:cost.daily_cap_usd scope:{scope}"),
        }})
    };
    assert_eq!(s.press(&mut host, "V"), at("global"));
    s.focus = vec!["vett".into()];
    assert_eq!(s.press(&mut host, "V"), at("vett"), "it has its own");
    s.focus = vec!["site".into()];
    assert_eq!(s.press(&mut host, "V"), at("global"));

    s.focus.clear();
    s.extras["cap"] =
        json!({"cap_usd": null, "spent_usd": 3.0, "level": "under", "scope": "global"});
    has(&s.text(&mut host), &["none; $3.00 spent today"]);
    // An unknown cap is not no cap.
    s.extras["cap"] = Value::Null;
    has(&s.text(&mut host), &["unknown"]);
}

#[test]
fn both_apps_draw_the_days() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Gui, START);
    let texts = |s: &Screen, host: &mut FakeHost| -> Vec<String> {
        s.texts(host, "days").into_iter().map(|t| t.0).collect()
    };
    let week = texts(&s, &mut host);
    assert_eq!(week.first().map(String::as_str), Some("12-13"));
    assert!(week.contains(&"$3.00".to_owned()), "{week:?}");
    s.query = "by:action since:30d scope:all".into();
    let month = texts(&s, &mut host);
    // Not the day the month begins within, though it cost the most; dates keep apart.
    assert!(month.contains(&"$4.00".to_owned()), "{month:?}");
    assert!(
        month.contains(&"12-19".to_owned()) && month.len() < 31,
        "{month:?}"
    );
    let tree = s.render(&mut host).to_string();
    for wanted in ["By project", "Last 30 days", "Daily cap…", "Inspect", NOTE] {
        assert!(tree.contains(wanted), "{wanted}: {tree}");
    }

    s.surface = Surface::Tui;
    for size in [(160, 48), (80, 24)] {
        s.size = size;
        has(
            &s.text(&mut host),
            &[
                "Cost by day, last 30 days",
                "$4.00",
                "12-19",
                "█",
                "Not counted",
            ],
        );
    }
    s.query = "by:action since:30d scope:project".into();
    s.focus = vec!["vett".into()];
    has(&s.text(&mut host), &["$2.00"]);
    s.focus = vec!["idle".into()];
    has(&s.text(&mut host), &["no agent cost in the last 30 days"]);
}

#[test]
fn a_project_that_cannot_be_read_does_not_hide_the_others() {
    let mut host = FakeHost::start(package(), |name, args| {
        if args["project"] == "site" {
            return Err(Error::failed("site is gone"));
        }
        answer(name, args)
    });
    let mut s = open(&mut host, Surface::Tui, START);
    has(&s.text(&mut host), &["review", "$3.50 for 4 calls"]);
    s.query = "by:action since:7d scope:project".into();
    s.focus = vec!["vett".into()];
    has(&s.text(&mut host), &["review", "$2.00 for 2 calls"]);
    s.focus = vec!["site".into()];
    has(
        &s.text(&mut host),
        &[
            "could not be read",
            "could not read the days of site",
            "unknown",
            "$1.00 for 1 call,",
        ],
    );
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["site is gone"]);
}

#[test]
fn without_calls_it_says_what_to_do() {
    let mut host = FakeHost::start(package(), |name, args| match name {
        "cost.report" => Ok(json!({"rows": [], "total": {"calls": 0, "cost_usd": 0.0}})),
        _ => answer(name, args),
    });
    for size in [(160, 48), (80, 24)] {
        let mut s = open(&mut host, Surface::Tui, START);
        s.size = size;
        has(&s.text(&mut host), &["start a review to see its cost"]);
    }
}

#[test]
fn every_state_draws_on_both_surfaces() {
    let mut host = host();
    check_every_state(&mut host, "costs");
    // That is without a query; these are the tables.
    for surface in [Surface::Tui, Surface::Gui, Surface::Mobile] {
        for by in ["project", "action", "day", "model"] {
            let mut s = open(&mut host, surface, &format!("by:{by} since:30d scope:all"));
            for size in [(160, 48), (80, 24), (40, 10), (20, 5)] {
                s.size = size;
                s.render(&mut host);
            }
            s.press(&mut host, "enter");
            s.render(&mut host);
        }
    }
    let mut s = Screen::with_rows(&host, "costs", Surface::Tui, &[]);
    s.query = START.into();
    s.loading = true;
    has(&s.text(&mut host), &["loading"]);
}

#[test]
fn a_phone_picks_the_grouping_and_the_period() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Mobile, START);
    let tree = s.render(&mut host).to_string();
    has(
        &tree,
        &[
            "$3.50 for 4 calls, last 7 days",
            "$3.00 of $10.00 used today",
            r#""title":"action""#,
            r#"["cost","share","count"]"#,
        ],
    );
    let mut pick = |s: &mut Screen, label: &str| {
        s.query = s.tap(&mut host, label)["query"].as_str().unwrap().into();
        s.query.clone()
    };
    assert_eq!(
        pick(&mut s, "Last 30 days"),
        "by:action since:30d scope:all"
    );
    assert_eq!(pick(&mut s, "Today"), "by:action since:today scope:all");
    assert_eq!(pick(&mut s, "model"), "by:model since:today scope:all");
    let cap = s.tap(&mut host, "Daily cap…");
    assert_eq!(cap["open_tab"]["tab"], "page:settings:settings");
    has(
        &s.render(&mut host).to_string(),
        &["for 2 calls, today", r#""title":"model""#],
    );

    s.query = START.into();
    s.focus("7d/action//review");
    s.press(&mut host, "enter");
    has(&s.render(&mut host).to_string(), &["Agent calls", "$1.50"]);
    s.tap(&mut host, "Back");
    assert!(!s.render(&mut host).to_string().contains("Agent calls"));
}

#[test]
fn a_phone_draws_the_days_and_follows_the_focus() {
    let mut host = host();
    let mut s = open(&mut host, Surface::Mobile, START);
    s.state = json!({ "page": 2 });
    has(
        &s.render(&mut host).to_string(),
        &["Cost by day, last 7 days", r#""id":"days""#, NOTE],
    );
    s.query = "by:action since:30d scope:all".into();
    let texts = s.texts(&mut host, "days");
    assert!(texts.iter().any(|t| t.0 == "$4.00") && texts.iter().any(|t| t.0 == "12-19"));

    s.state = json!({});
    s.focus = vec!["vett".into(), "site".into()];
    s.query = START.into();
    let effects = s.click(&mut host, "follow", "loading…");
    s.query = effects["query"].as_str().unwrap().into();
    has(&s.render(&mut host).to_string(), &[r#"["project"]"#]);

    s.focus.clear();
    for (query, wanted) in [
        ("", "pick what to group by"),
        ("by:day since:7d scope:all zzz", "nothing matches"),
    ] {
        s.query = query.into();
        has(&s.render(&mut host).to_string(), &[wanted]);
    }
}
