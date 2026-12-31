//! The board page over pipes: rows, columns, keys, the mouse, moving an item and its views.

use serde_json::{Value, json};
use vett_pkg_github::Board;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, effects_are_known};
use vett_sdk::drawing::{Picture, Shape};
use vett_sdk::protocol::{Call, Error, FrameEvent, FrameReply, FrameRequest, Mods, Size, Surface};

const SURFACES: [Surface; 2] = [Surface::Tui, Surface::Gui];
const PAGE: &str = "board";
const COLUMNS: &str = "columns";

fn item(repo: &str, number: u32, title: &str, status: Option<(&str, &str)>) -> Value {
    json!({
        "repo": repo, "number": number, "title": title,
        "url": format!("https://github.com/{repo}/issues/{number}"),
        "state": "open", "milestone": null, "labels": [], "who": "ann",
        "status": status.map(|(name, color)| {
            json!({ "project": "Roadmap", "name": name, "color": color })
        }),
        "priority": null, "linked_prs": [], "parent": null, "blocked_by": [],
    })
}

const TODO: Option<(&str, &str)> = Some(("Todo", "GRAY"));
const DOING: Option<(&str, &str)> = Some(("In Progress", "YELLOW"));

fn views(repo: &str, board: u32, title: &str, views: &[(u32, &str)]) -> Value {
    let views: Vec<Value> = views
        .iter()
        .map(|(number, name)| json!({ "number": number, "name": name, "filter": null }))
        .collect();
    json!({ "repo": repo, "board": board, "title": title, "views": views })
}

/// One repository on its configured board, with two views.
#[allow(clippy::unnecessary_wraps, reason = "what answers a primitive")]
fn one(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "project.list" => json!([{ "id": "p1", "name": "demo", "repo": "o/demo" }]),
        "board.views" => json!({
            "items": [views("o/demo", 7, "Roadmap", &[(1, "All"), (4, "Bugs")])],
            "warnings": [],
        }),
        "board.get" => json!({
            "configured": true, "number": 7, "title": "Roadmap",
            "statuses": ["Todo", "In Progress", "Done"],
        }),
        "board.view_items" if args["view"] == 1 => {
            let mut crash = item("o/demo", 12, "Crash on start", DOING);
            crash["labels"] = json!(["bug"]);
            crash["priority"] = json!({ "project": "Roadmap", "name": "P1", "color": "RED" });
            crash["blocked_by"] = json!([11]);
            crash["linked_prs"] = json!([20]);
            crash["parent"] = json!(3);
            json!({ "items": [
                crash,
                item("o/demo", 10, "Write the docs", TODO),
                item("o/demo", 13, "Sort this out", None),
                item("o/demo", 11, "Faster start", TODO),
            ] })
        }
        "issue.get" => json!({ "body": "It crashes.", "comments": [
            { "author": "bob", "body": "Since v2." },
        ] }),
        "board.view_items" => json!({ "items": [item("o/demo", 12, "Crash on start", DOING)] }),
        _ => json!({ "ran": name }),
    })
}

/// Two boards; the project `loose` has a linked board but none configured, `down` fails.
fn many(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "project.list" => json!([
            { "id": "p1", "name": "demo", "repo": "o/demo" },
            { "id": "p2", "name": "loose", "repo": "q/loose" },
            { "id": "p3", "name": "down", "repo": "o/down" },
        ]),
        "board.views" => json!({
            "items": [
                views("o/demo", 7, "Roadmap", &[(1, "All")]),
                views("q/loose", 7, "Ideas", &[(1, "All")]),
            ],
            "warnings": [{
                "repo": "o/down", "code": "forge", "message": "the forge is down",
                "hint": "try later", "board": true,
            }],
        }),
        "board.get" if args["project"] == "p2" => json!({ "configured": false }),
        "board.get" if args["project"] == "p3" => return Err(Error::failed("also down")),
        "board.view_items" if args["repo"] == "q/loose" => json!({ "items": [
            item("q/loose", 1, "An idea", Some(("Later", "PURPLE"))),
            item("q/loose", 2, "A better idea", Some(("Now", "GREEN"))),
        ] }),
        other => return one(other, args),
    })
}

fn host() -> FakeHost {
    FakeHost::start(Board::default(), one)
}

fn focused(s: &Screen) -> String {
    s.action_rows().remove(0)
}

const T10: &str = "o/7:o/demo#10";
const T11: &str = "o/7:o/demo#11";
const T12: &str = "o/7:o/demo#12";
const T13: &str = "o/7:o/demo#13";

#[test]
fn rows_are_in_the_order_of_the_columns() {
    let mut host = host();
    let rows = host.source(PAGE);
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [T13, T10, T11, T12]);
    assert_eq!(
        rows[3],
        json!({
            "id": T12, "project": "demo", "repo": "o/demo", "board": "Roadmap", "number": 12,
            "ref": "#12", "title": "Crash on start", "status": "In Progress", "state": "open",
            "priority": "P1", "who": "ann", "labels": ["bug"], "prs": ["#20"], "parent": 3,
            "blocked_by": ["#11"], "url": "https://github.com/o/demo/issues/12",
        })
    );
    assert!(rows[0].get("status").is_none());
    let calls = host.take_calls();
    assert_eq!(
        calls,
        [
            ("project.list".into(), Value::Null),
            ("board.views".into(), json!({})),
            ("board.get".into(), json!({ "project": "p1" })),
            ("task.list".into(), json!({})),
            (
                "board.view_items".into(),
                json!({ "repo": "o/demo", "board": 7, "view": 1, "refresh": true })
            ),
        ]
    );
    // The summary is what the source found: it asks for nothing again.
    let about = host.summary(PAGE, &rows);
    assert_eq!(host.take_calls(), []);
    assert_eq!(about["configured"], json!({ "o/demo": "Roadmap" }));
    let board = &about["boards"][0];
    assert_eq!(board["statuses"], json!(["Todo", "In Progress", "Done"]));
    assert_eq!(board["tones"]["In Progress"], "warning");
}

#[test]
fn one_project_failing_leaves_the_others() {
    let mut host = FakeHost::start(Board::default(), many);
    let mut s = Screen::open(&mut host, PAGE, Surface::Tui);
    assert_eq!(s.extras["boards"].as_array().unwrap().len(), 2);
    assert_eq!(
        s.extras["problems"],
        json!(["o/down: the forge is down (try later)"])
    );
    let text = s.text(&mut host);
    assert!(
        text.contains("the forge is down") && text.contains("Crash on start"),
        "{text}"
    );
    // The board shown is the highlighted item's. Its columns are those its items name.
    assert!(!text.contains("An idea"), "{text}");
    s.focus("q/7:q/loose#1");
    let text = s.text(&mut host);
    for wanted in ["An idea", " Later 1", " Now 1", "Ideas · All"] {
        assert!(text.contains(wanted), "`{wanted}`:\n{text}");
    }
    assert!(!text.contains("Crash on start"), "{text}");

    // When nothing can be read, that is an error and not an empty board.
    host.set_primitives(|name, args| match name {
        "board.view_items" => Err(Error::new("forge", "rate limited")),
        other => one(other, args),
    });
    let e = host.request(Call::Source { tab: PAGE.into() }).unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("forge", "rate limited")
    );
}

#[test]
fn boards_of_one_name_are_told_apart_and_a_shared_one_is_read_once() {
    let mut host = FakeHost::start(Board::default(), |name, args| {
        Ok(match name {
            "project.list" => json!([
                { "id": "p1", "name": "demo", "repo": "o/demo" },
                { "id": "p2", "name": "tool", "repo": "o/tool" },
                { "id": "p3", "name": "other", "repo": "q/other" },
            ]),
            "board.views" => json!({ "items": [
                views("o/demo", 7, "Roadmap", &[(1, "All")]),
                views("o/tool", 7, "Roadmap", &[(1, "All")]),
                views("q/other", 7, "Roadmap", &[(1, "All")]),
            ], "warnings": [] }),
            "board.view_items" if args["repo"] == "o/demo" => json!({ "items": [
                item("o/demo", 1, "Here", TODO), item("o/tool", 1, "There", TODO),
            ] }),
            "board.view_items" => json!({ "items": [item("q/other", 1, "Else", TODO)] }),
            other => return one(other, args),
        })
    });
    let rows = host.source(PAGE);
    let of = |key: &str| rows.iter().map(|r| r[key].clone()).collect::<Vec<_>>();
    assert_eq!(of("project"), ["demo", "tool", "other"]);
    let (o, q) = ("Roadmap (o/7)", "Roadmap (q/7)");
    assert_eq!(of("board"), [o, o, q]);
}

#[test]
fn columns_show_on_both_surfaces() {
    let mut host = host();
    let mut s = Screen::open(&mut host, PAGE, Surface::Tui);
    let text = s.text(&mut host);
    for wanted in [
        "Board (4) · Roadmap · All",
        " No status 1",
        " Todo 2",
        " In Progress 1",
        " Done 0",
        "#13 Sort this out",
        "#12 Crash on start",
        "blocked · P1 · ann · bug",
        "▌",
    ] {
        assert!(text.contains(wanted), "`{wanted}`:\n{text}");
    }
    // Three columns fit 80 cells: those around the highlighted item.
    s.size = (80, 24);
    let text = s.text(&mut host);
    assert!(
        text.contains("No status") && !text.contains(" Done "),
        "{text}"
    );
    assert!(text.contains('›') && !text.contains('‹'), "{text}");
    s.focus(T12);
    let text = s.text(&mut host);
    assert!(text.contains("#12 Crash"), "{text}");
    // A narrow terminal has the table, until asked for columns.
    s.size = (60, 20);
    let text = s.text(&mut host);
    assert!(
        text.contains("status") && !text.contains(" Todo 2"),
        "{text}"
    );
    s.press(&mut host, "T");
    let text = s.text(&mut host);
    assert!(text.contains(" In Progress 1"), "{text}");

    let mut s = Screen::open(&mut host, PAGE, Surface::Gui);
    let drawn: Vec<String> = s
        .texts(&mut host, COLUMNS)
        .into_iter()
        .map(|t| t.0)
        .collect();
    for wanted in [
        "No status",
        "Todo",
        "2",
        "Done",
        "0",
        "#12",
        "Crash on start",
        "blocked",
    ] {
        assert!(drawn.iter().any(|t| t == wanted), "`{wanted}`: {drawn:?}");
    }
    s.focus(T10);
    let tree = s.render(&mut host).to_string();
    for wanted in [
        "Move to In Progress",
        "Copy URL",
        "Choose view…",
        r#""label":"Table""#,
    ] {
        assert!(tree.contains(wanted), "`{wanted}`: {tree}");
    }
    // The first status has none before it.
    assert!(!tree.contains("Move back"), "{tree}");

    // Without items there is no empty column for those without a status.
    host.set_primitives(|name, args| match name {
        "board.view_items" => Ok(json!({ "items": [item("o/demo", 1, "One", TODO)] })),
        other => one(other, args),
    });
    let s = Screen::open(&mut host, PAGE, Surface::Tui);
    let text = s.text(&mut host);
    assert!(
        text.contains(" Done 0") && !text.contains("No status"),
        "{text}"
    );
}

#[test]
fn long_columns_scroll_to_the_highlighted_item() {
    let mut host = FakeHost::start(Board::default(), |name, args| match name {
        "board.view_items" => {
            let items: Vec<Value> = (1..=40)
                .map(|n| item("o/demo", n, &format!("Item {n} of many"), TODO))
                .collect();
            Ok(json!({ "items": items }))
        }
        other => one(other, args),
    });
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, PAGE, surface);
        let shows = |s: &Screen, host: &mut FakeHost| match surface {
            Surface::Tui => s.text(host),
            Surface::Gui | Surface::Mobile => {
                let texts = s.texts(host, COLUMNS).into_iter();
                texts.map(|t| t.0).collect::<Vec<_>>().join("\n")
            }
        };
        let text = shows(&s, &mut host);
        assert!(
            text.contains("Item 1 of many") && !text.contains("Item 40 of many"),
            "{text}"
        );
        s.focus("o/7:o/demo#40");
        let text = shows(&s, &mut host);
        assert!(
            text.contains("Item 40 of many") && !text.contains("Item 1 of many"),
            "{text}"
        );
        if surface == Surface::Tui {
            assert!(text.contains('↑'), "{text}");
        } else {
            // The cards are below each other, each as wide as the column.
            assert!(text.contains("Item 39 of many"), "{text}");
        }
    }
}

#[test]
fn keys_move_the_highlight_between_columns() {
    let mut host = host();
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, PAGE, surface);
        assert_eq!(focused(&s), T13);
        s.press(&mut host, "right");
        assert_eq!(focused(&s), T10);
        s.focus(T11);
        s.press(&mut host, "right");
        assert_eq!(focused(&s), T12);
        // Nothing is in the last column, so it stays.
        s.press(&mut host, "right");
        assert_eq!(focused(&s), T12);
        s.press(&mut host, "left");
        assert_eq!(focused(&s), T10);
        // In the table these are not the page's keys.
        s.press(&mut host, "T");
        assert_eq!(s.press(&mut host, "right"), json!({ "pass": true }));
        assert!(
            s.render(&mut host)
                .to_string()
                .contains(r#""type":"table""#)
        );
        s.press(&mut host, "T");
        assert!(
            s.render(&mut host)
                .to_string()
                .contains(r#""type":"component""#)
        );
    }
}

#[test]
fn keys_open_copy_and_inspect() {
    let mut host = host();
    let url = "https://github.com/o/demo/issues/12";
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, PAGE, surface);
        s.focus(T12);
        assert_eq!(s.press(&mut host, "o"), json!({ "open_url": url }));
        assert_eq!(s.press(&mut host, "y"), json!({ "copy": url }));
        for (key, shown) in [
            ("enter", true),
            ("enter", false),
            ("enter", true),
            ("esc", false),
        ] {
            s.press(&mut host, key);
            let tree = s.render(&mut host).to_string();
            assert_eq!(
                tree.contains(r#""title":"o/demo#12""#),
                shown,
                "{surface:?} {key}"
            );
        }
        assert_eq!(s.press(&mut host, "esc"), json!({ "pass": true }));
    }
}

#[test]
fn an_item_moves_to_the_next_and_previous_status() {
    let mut host = host();
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, PAGE, surface);
        s.focus(T10);
        let e = s.press(&mut host, ">");
        assert_eq!(e["action"], "move");
        assert_eq!(e["rows"], json!([T10]));
        assert_eq!(e["args"], json!({ "status": "In Progress" }));
        // It shows there at once, marked, and is not moved twice.
        let tree = s.render(&mut host).to_string();
        assert!(tree.contains("moving #10 to In Progress…"), "{tree}");
        if surface == Surface::Tui {
            let text = s.text(&mut host);
            assert!(
                text.contains(" In Progress 2") && text.contains("▌moving…"),
                "{text}"
            );
        }
        assert_eq!(s.press(&mut host, ">")["notify"], "#10 is still on its way");

        let before = s.state.clone();
        host.take_calls();
        let rows = s.action_input(&[T10.into()]);
        let value = host.action(PAGE, "move", rows, e["args"].clone()).unwrap();
        assert_eq!(
            host.take_calls(),
            [(
                "forge.set_status".into(),
                json!({
                    "repo": "o/demo", "number": 10, "kind": "issue", "status": "In Progress",
                })
            )]
        );
        let ok = json!({ "action": "move", "ok": true, "value": value });
        let e = host.action_result(s.view(), ok);
        s.apply(&e);
        assert_eq!(e["notify"], "#10 is in In Progress");
        assert!(!s.render(&mut host).to_string().contains("moving #"));

        // A failure puts it back and stays on the page until it is closed.
        s.state = before;
        let why = "#10 was not moved to In Progress: no such status";
        let failed = json!({ "action": "move", "ok": false, "error": why });
        let e = host.action_result(s.view(), failed);
        s.apply(&e);
        let tree = s.render(&mut host).to_string();
        assert!(tree.contains(why) && !tree.contains("moving #"), "{tree}");
        s.press(&mut host, "esc");
        assert!(!s.render(&mut host).to_string().contains(why));

        assert_eq!(
            s.press(&mut host, "<")["notify"],
            "#10 is in the first status"
        );
        s.focus(T12);
        assert_eq!(s.press(&mut host, "<")["args"]["status"], "Todo");
        // An item without a status goes to the first one.
        s.focus(T13);
        assert!(s.press(&mut host, "<")["action"].is_null());
        assert_eq!(s.press(&mut host, ">")["args"]["status"], "Todo");
    }
    host.set_primitives(|_, _| Err(Error::new("invalid", "no such status")));
    let row = json!({ "id": T10, "repo": "o/demo", "number": 10 });
    let e = host.action(PAGE, "move", vec![row], json!({ "status": "Gone" }));
    assert_eq!(
        e.unwrap_err().message,
        "#10 was not moved to Gone: no such status"
    );
}

#[test]
fn moving_without_a_configured_board_names_the_setting() {
    let mut host = FakeHost::start(Board::default(), many);
    let mut s = Screen::open(&mut host, PAGE, Surface::Tui);
    s.focus("q/7:q/loose#1");
    let e = s.press(&mut host, ">");
    let how = r#"projects: {"q/loose": (board: "Title")} in config.ron"#;
    assert!(e["notify"].as_str().unwrap().contains(how), "{e}");
    assert!(e["action"].is_null());

    // Without any board the page says so itself, also in 80 columns.
    host.set_primitives(|name, args| {
        Ok(match name {
            "board.views" => json!({ "items": [], "warnings": [] }),
            "board.get" => json!({ "configured": false }),
            other => return one(other, args),
        })
    });
    let mut s = Screen::open(&mut host, PAGE, Surface::Tui);
    s.size = (80, 24);
    let text = s.text(&mut host);
    let how = r#"set projects: {"o/demo": (board: "Title")} in config.ron"#;
    assert!(
        text.contains(how) && text.contains("no board yet"),
        "{text}"
    );
    assert!(s.press(&mut host, "v")["notify"].is_string());
}

#[test]
fn a_view_is_chosen_from_a_form() {
    let mut host = host();
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, PAGE, surface);
        s.press(&mut host, "v");
        assert_eq!(s.forms["show"]["show"], "All");
        let sent = s.submit(&mut host, "show", json!({ "show": "Bugs" }));
        assert_eq!(sent.action, "show");
        // Trying it first changes nothing.
        let show = |host: &mut FakeHost, dry_run| {
            host.request(Call::Action {
                tab: PAGE.into(),
                action: "show".into(),
                rows: vec![],
                args: sent.args.clone(),
                dry_run,
            })
            .unwrap()
        };
        show(&mut host, true);
        assert_eq!(host.source(PAGE).len(), 4);
        let value = show(&mut host, false);
        assert_eq!(host.source(PAGE).len(), 1);
        let ok = json!({ "action": "show", "ok": true, "value": value });
        let e = host.action_result(s.view(), ok);
        s.apply(&e);
        assert!(s.state["mode"].is_null() && e["query"].is_null(), "{e}");
        let s = Screen::open(&mut host, PAGE, surface);
        let tree = s.render(&mut host).to_string();
        assert!(tree.contains("Roadmap · Bugs"), "{tree}");
        host.action(PAGE, "show", vec![], json!({ "show": "All" }))
            .unwrap();
    }
    assert!(
        host.action(PAGE, "show", vec![], json!({ "show": "x" }))
            .is_err()
    );
}

#[test]
fn choosing_among_boards_keeps_the_page_on_one() {
    let mut host = FakeHost::start(Board::default(), many);
    let mut s = Screen::open(&mut host, PAGE, Surface::Tui);
    s.press(&mut host, "v");
    assert_eq!(s.forms["show"]["show"], "Roadmap · All");
    let sent = s.submit(&mut host, "show", json!({ "show": "Ideas · All" }));
    let value = host.action(PAGE, "show", vec![], sent.args).unwrap();
    let ok = json!({ "action": "show", "ok": true, "value": value });
    let e = host.action_result(s.view(), ok);
    assert_eq!(e["query"], r#"board:"Ideas""#);
    assert_eq!(e["state"]["board"], "Ideas");
}

/// A frame of the columns with `events`: what it answers, and the texts on the desktop.
fn frame(
    host: &mut FakeHost,
    s: &Screen,
    at: f64,
    events: Vec<FrameEvent>,
) -> (Value, Vec<(String, f32, f32)>) {
    let (width, height) = match s.surface {
        Surface::Tui => (160.0, 40.0),
        Surface::Gui | Surface::Mobile => (900.0, 400.0),
    };
    let reply = host
        .request(Call::Frame(Box::new(FrameRequest {
            tab: PAGE.into(),
            instance: "mouse".into(),
            id: COLUMNS.into(),
            surface: s.surface,
            view: Some(s.view()),
            size: Size { width, height },
            scale: 1.0,
            time: at,
            focused: false,
            have: 0,
            events,
        })))
        .unwrap();
    let reply: FrameReply = serde_json::from_value(reply).unwrap();
    effects_are_known(&reply.effects);
    let texts = match Picture::read(reply.picture.as_deref().unwrap()).unwrap() {
        Picture::Shapes(d) => d
            .shapes
            .into_iter()
            .filter_map(|shape| match shape {
                Shape::Text(t) => Some((t.text, t.x, t.y)),
                _ => None,
            })
            .collect(),
        Picture::Cells(_) => Vec::new(),
    };
    (reply.effects, texts)
}

fn button(x: f32, y: f32, down: bool) -> FrameEvent {
    FrameEvent::Button {
        x,
        y,
        button: 1,
        down,
        mods: Mods::default(),
    }
}

#[test]
fn a_click_opens_the_card_and_closes_it_again_in_both_apps() {
    let mut host = host();
    let opens = |id| json!({ "highlight": id, "action": "details", "rows": [id] });
    // Long enough after the last click not to be a double click.
    let click_later = |s: &Screen, host: &mut FakeHost| {
        for _ in 0..5 {
            s.texts(host, COLUMNS);
        }
        s.click(host, COLUMNS, "Crash on start")
    };
    let mut s = Screen::open(&mut host, PAGE, Surface::Gui);
    assert_eq!(click_later(&s, &mut host), opens(T12));
    s.focus(T12);
    s.press(&mut host, "enter");
    assert_eq!(s.state["detail"], true);
    // The second click of a double click does nothing more.
    let e = s.click(&mut host, COLUMNS, "Crash on start");
    assert_eq!(e["state"], Value::Null);
    let e = click_later(&s, &mut host);
    assert_eq!(
        (&e["state"]["detail"], &e["action"]),
        (&json!(false), &Value::Null)
    );
    // With it open, another card's opens in its place.
    s.focus(T11);
    assert_eq!(click_later(&s, &mut host), opens(T12));

    let s = Screen::open(&mut host, PAGE, Surface::Tui);
    frame(&mut host, &s, 0.0, vec![]);
    // Four columns of 40 cells: the second card of the second, then the border.
    let press = |x, y| vec![button(x, y, true), button(x, y, false)];
    let (e, _) = frame(&mut host, &s, 0.1, press(45.0, 5.0));
    assert_eq!(e, opens(T11));
    let (e, _) = frame(&mut host, &s, 0.2, press(45.0, 0.0));
    assert_eq!(e, Value::Null);
}

#[test]
fn a_card_is_dragged_to_another_column() {
    let mut host = host();
    let s = Screen::open(&mut host, PAGE, Surface::Gui);
    frame(&mut host, &s, 0.0, vec![]);
    let (_, texts) = frame(&mut host, &s, 0.1, vec![]);
    let at = |wanted: &str| {
        let t = texts.iter().find(|t| t.0 == wanted);
        let t = t.unwrap_or_else(|| panic!("no `{wanted}` in {texts:?}"));
        (t.1 + 3.0, t.2 + 3.0)
    };
    let mut drag = |start: f64, from: (f32, f32), to: (f32, f32)| {
        let there = FrameEvent::Move {
            x: from.0,
            y: from.1,
        };
        let away = FrameEvent::Move { x: to.0, y: to.1 };
        frame(&mut host, &s, start, vec![there]);
        frame(
            &mut host,
            &s,
            start + 0.1,
            vec![button(from.0, from.1, true)],
        );
        frame(&mut host, &s, start + 0.2, vec![away.clone()]);
        let (none, texts) = frame(&mut host, &s, start + 0.3, vec![away]);
        assert_eq!(none, Value::Null);
        let up = vec![button(to.0, to.1, false)];
        (frame(&mut host, &s, start + 0.4, up).0, texts)
    };
    let done = at("Done");
    let (e, texts) = drag(1.0, at("Crash on start"), done);
    // The card goes along with the pointer.
    assert!(
        texts.iter().any(|t| t.0 == "#12 Crash on start"),
        "{texts:?}"
    );
    assert_eq!(e["action"], "move");
    assert_eq!(e["rows"], json!([T12]));
    assert_eq!(e["args"], json!({ "status": "Done" }));
    assert_eq!(e["highlight"], T12);
    // Back where it was, or to "No status", nothing is done.
    let (e, _) = drag(2.0, at("Crash on start"), at("In Progress"));
    assert!(e["action"].is_null(), "{e}");
    let (e, _) = drag(3.0, at("Crash on start"), at("No status"));
    assert_eq!(e, Value::Null);
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), PAGE);
    check_every_state(&mut FakeHost::start(Board::default(), many), PAGE);
}

#[test]
fn enter_opens_the_item_with_its_text() {
    let mut host = host();
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, PAGE, surface);
        s.focus(T12);
        host.take_calls();
        s.press(&mut host, "enter");
        assert_eq!(
            host.take_calls(),
            [(
                "issue.get".to_owned(),
                json!({ "repo": "o/demo", "number": 12 })
            )]
        );
        let tree = s.render(&mut host).to_string();
        assert!(
            tree.contains("It crashes.") && tree.contains("Since v2."),
            "{surface:?}: {tree}"
        );
    }
    // The desktop's button does the same.
    let mut s = Screen::open(&mut host, PAGE, Surface::Gui);
    s.focus(T12);
    let rows = s.action_input(&[T12.to_owned()]);
    let value = host.action(PAGE, "details", rows, Value::Null).unwrap();
    let result = json!({ "action": "details", "ok": true, "value": value });
    let effects = host.action_result(s.view(), result);
    s.apply(&effects);
    let tree = s.render(&mut host).to_string();
    assert!(tree.contains("It crashes.") && tree.contains("Hide details"));
}

/// The titles of the columns a phone shows, and the cards of the one that is open.
fn columns(s: &Screen, host: &mut FakeHost) -> (Vec<String>, Value) {
    fn tabs(v: &Value) -> Option<&Value> {
        if v["type"] == "tabs" {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(tabs)
    }
    let tree = s.render(host);
    let tabs = tabs(&tree).unwrap_or_else(|| panic!("no columns: {tree}"));
    let pages = tabs["pages"].as_array().unwrap();
    let on = usize::try_from(tabs["selected"].as_u64().unwrap()).unwrap() - 1;
    let titles = pages
        .iter()
        .map(|p| p["title"].as_str().unwrap().to_owned());
    (titles.collect(), pages[on]["child"].clone())
}

#[test]
fn a_phone_has_a_tab_for_each_column() {
    let mut host = host();
    let mut s = Screen::open(&mut host, PAGE, Surface::Mobile);
    // It opens that of the highlighted card.
    let (titles, cards) = columns(&s, &mut host);
    let all = ["No status (1)", "Todo (2)", "In Progress (1)", "Done (0)"];
    assert_eq!(titles, all);
    assert_eq!(
        (&cards["type"], &cards["only"]),
        (&json!("cards"), &json!([T13]))
    );

    s.state["column"] = json!(3);
    assert_eq!(columns(&s, &mut host).1["only"], json!([T12]));
    s.state["column"] = json!(4);
    let (_, cards) = columns(&s, &mut host);
    assert_eq!(
        (&cards["empty"], &cards["only"]),
        (&json!("nothing in Done"), &json!([]))
    );

    s.tap(&mut host, "List");
    let tree = s.render(&mut host).to_string();
    assert!(
        tree.contains(r#""type":"cards""#) && !tree.contains(r#""only""#),
        "{tree}"
    );
    s.tap(&mut host, "Columns");
}

#[test]
fn a_phone_opens_a_card_and_moves_it_on_and_back() {
    let mut host = host();
    let mut s = Screen::open(&mut host, PAGE, Surface::Mobile);
    s.state["column"] = json!(3);
    s.focus(T12);
    let opens = s.press(&mut host, "enter");
    assert_eq!(
        (&opens["action"], &opens["rows"]),
        (&json!("details"), &json!([T12]))
    );
    s.apply(&opens);
    let tree = s.render(&mut host).to_string();
    for wanted in ["o/demo#12", "not loaded yet", "Show description"] {
        assert!(tree.contains(wanted), "`{wanted}`: {tree}");
    }
    let rows = s.action_input(&[T12.to_owned()]);
    let value = host.action(PAGE, "details", rows, Value::Null).unwrap();
    let done = json!({ "action": "details", "ok": true, "value": value });
    let effects = host.action_result(s.view(), done);
    s.apply(&effects);
    assert!(s.render(&mut host).to_string().contains("It crashes."));

    let on_it = s.state.clone();
    for (label, status) in [("Move to Done", "Done"), ("Move back to Todo", "Todo")] {
        s.state = on_it.clone();
        let e = s.tap(&mut host, label);
        assert_eq!(
            (&e["action"], &e["rows"], &e["args"]),
            (&json!("move"), &json!([T12]), &json!({ "status": status }))
        );
    }
    s.tap(&mut host, "Back");
    let (titles, _) = columns(&s, &mut host);
    assert_eq!(titles[1..3], ["Todo (3)", "In Progress (0)"]);
    let tree = s.render(&mut host).to_string();
    assert!(tree.contains("moving #12 to Todo…"), "{tree}");

    // A failure is said until it is put away.
    let failed = json!({ "action": "move", "ok": false, "error": "no such status" });
    let effects = host.action_result(s.view(), failed);
    s.apply(&effects);
    assert!(s.render(&mut host).to_string().contains("no such status"));
    s.tap(&mut host, "Dismiss");
    assert!(!s.render(&mut host).to_string().contains("no such status"));

    // From the first status any but the next is one menu away.
    s.focus(T10);
    s.press(&mut host, "enter");
    let e = s.tap(&mut host, "Done");
    assert_eq!(
        (&e["action"], &e["args"]["status"]),
        (&json!("move"), &json!("Done"))
    );
}

#[test]
fn a_phone_chooses_the_view() {
    let mut host = host();
    let mut s = Screen::open(&mut host, PAGE, Surface::Mobile);
    assert!(s.render(&mut host).to_string().contains("Roadmap · All"));
    s.tap(&mut host, "Choose view…");
    let sent = s.submit(&mut host, "show", json!({ "show": "Bugs" }));
    assert_eq!(sent.action, "show");
}

#[test]
fn an_issue_leads_to_its_task() {
    let mut host = FakeHost::start(Board::default(), |name, args| match name {
        "task.list" => Ok(json!([{ "slug": "crash", "repo": "o/demo", "issue": 12 }])),
        _ => one(name, args),
    });
    let jump = json!({ "tab": "page:tasks:tasks", "query": "repo:o/demo issue:12" });
    for surface in [Surface::Tui, Surface::Gui] {
        let mut s = Screen::open(&mut host, "board", surface);
        s.focus(T12);
        assert_eq!(s.press(&mut host, "V")["open_tab"], jump);
        if surface == Surface::Gui {
            assert_eq!(s.tap(&mut host, "Go to task")["open_tab"], jump);
        }
    }
}
