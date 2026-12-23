//! [`vett_view::Remote`] against a stand-in for the daemon: what a frontend sees while a
//! package is quick, slow, failing or asked twice.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, mpsc::UnboundedReceiver};
use vett_client::Client;
use vett_protocol::{RequestId, Surface, TabId};
use vett_view::remote::RENDER_GRACE;
use vett_view::{Effect, Remote, TabView, ViewEvent, ViewHost};

mod common;
use common::{Toy, info, snap};

/// One answer: held back until `gate` opens, when it has one.
#[derive(Clone)]
struct Answer {
    status: u16,
    body: Json,
    gate: Option<Arc<Notify>>,
}

fn ok(body: Json) -> Answer {
    Answer {
        status: 200,
        body,
        gate: None,
    }
}

fn failed(status: u16, code: &str) -> Answer {
    let body = json!({ "error": { "code": code, "message": format!("it is {code}") } });
    Answer { status, ..ok(body) }
}

/// `answer`, and what lets it go.
fn held(answer: Answer) -> (Answer, Arc<Notify>) {
    let gate = Arc::new(Notify::new());
    let gate_too = Some(gate.clone());
    (
        Answer {
            gate: gate_too,
            ..answer
        },
        gate,
    )
}

fn text(t: &str) -> Answer {
    ok(json!({ "type": "text", "text": t }))
}

fn done(result: &Json) -> Answer {
    ok(json!({ "outcome": "done", "result": result }))
}

#[derive(Default)]
struct Script {
    /// By the last part of the path; the last answer repeats.
    answers: HashMap<&'static str, VecDeque<Answer>>,
    asked: Vec<(String, Json)>,
}

#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<Script>>);

impl Daemon {
    fn say(&self, to: &'static str, answers: impl IntoIterator<Item = Answer>) {
        let mut s = self.0.lock().unwrap();
        s.answers.insert(to, answers.into_iter().collect());
    }

    /// The bodies sent to `to`.
    fn asked(&self, to: &str) -> Vec<Json> {
        let s = self.0.lock().unwrap();
        let of = s.asked.iter().filter(|(path, _)| path == to);
        of.map(|(_, body)| body.clone()).collect()
    }

    fn answer(&self, path: &str, body: Json) -> Answer {
        let mut s = self.0.lock().unwrap();
        s.asked.push((path.to_owned(), body));
        let Some(queue) = s.answers.get_mut(path) else {
            return failed(404, "not_found");
        };
        let next = queue.front().cloned().expect("an answer");
        if queue.len() > 1 {
            queue.pop_front();
        }
        next
    }

    async fn serve(self, listener: UnixListener) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(self.clone().respond(stream));
        }
    }

    async fn respond(self, mut stream: UnixStream) {
        let mut got = Vec::new();
        let (head, body_at) = loop {
            if stream.read_buf(&mut got).await.unwrap() == 0 {
                return;
            }
            if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                break (String::from_utf8_lossy(&got[..end]).into_owned(), end + 4);
            }
        };
        let length = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .map_or(0, |(_, v)| v.trim().parse().unwrap());
        while got.len() < body_at + length {
            stream.read_buf(&mut got).await.unwrap();
        }
        let path = head.split(' ').nth(1).unwrap().rsplit('/').next().unwrap();
        let body = serde_json::from_slice(&got[body_at..]).unwrap_or(Json::Null);
        let answer = self.answer(path, body);
        if let Some(gate) = &answer.gate {
            gate.notified().await;
        }
        let body = answer.body.to_string();
        let head = format!(
            "HTTP/1.1 {} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
            answer.status,
            body.len()
        );
        // The frontend may be gone.
        let _ = stream.write_all((head + &body).as_bytes()).await;
    }
}

struct Frontend {
    daemon: Daemon,
    remote: Remote,
    events: UnboundedReceiver<ViewEvent>,
    view: TabView<Toy>,
    _home: tempfile::TempDir,
}

/// A frontend showing the page `items` with two rows; `x` runs the package's action.
async fn frontend(surface: Surface) -> Frontend {
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    let home = tempfile::Builder::new().permissions(private).tempdir();
    let home = home.unwrap();
    let socket = home.path().join("s");
    let daemon = Daemon::default();
    tokio::spawn(daemon.clone().serve(UnixListener::bind(&socket).unwrap()));
    daemon.say(
        "packages",
        [ok(json!({ "generation": 1, "packages": [{
            "name": "p", "version": "1.0.0", "state": "running",
            "tabs": { "items": { "actions": {
                "go": { "rows": "one" }, "all": { "rows": "many" }, "new": { "rows": "none" } } } },
            "bindings": { "items": [{ "key": "x", "context": "items", "action": "items:go",
                "help": "Go", "short": "go" }] },
        }] }))],
    );
    daemon.say("render", [text("drawn")]);
    let (remote, events) = Remote::new(Client::new(&socket), surface.clone());
    let source = remote.source().await;
    assert!(
        source.diagnostics().is_empty(),
        "{:?}",
        source.diagnostics()
    );
    let host = ViewHost::with_source(surface, source);
    let mut view = host.open(info(true)).await;
    view.apply_snapshot(snap(1, &["a", "b"]));
    Frontend {
        daemon,
        remote,
        events,
        view,
        _home: home,
    }
}

impl Frontend {
    async fn drawn(&self) -> String {
        match self.view.render().await {
            Ok(Toy::Text { text } | Toy::Empty { text }) => text,
            other => format!("{other:?}"),
        }
    }

    async fn event(&mut self) -> ViewEvent {
        tokio::time::timeout(Duration::from_secs(5), self.events.recv())
            .await
            .expect("an event")
            .unwrap()
    }

    /// The next event is `Running` with these.
    async fn running(&mut self, wanted: &str, wanted_on: bool) {
        match self.event().await {
            ViewEvent::Running { title, on } => {
                assert_eq!((title.as_str(), on), (wanted, wanted_on));
            }
            other => panic!("{other:?}"),
        }
    }

    fn quiet(&mut self) {
        assert!(self.events.try_recv().is_err(), "nothing more to say");
    }
}

#[tokio::test]
async fn a_quick_drawing_is_shown_at_once_and_kept() {
    let mut f = frontend(Surface::Tui).await;
    assert_eq!(f.drawn().await, "drawn");
    assert_eq!(f.drawn().await, "drawn");
    assert_eq!(f.daemon.asked("render").len(), 1, "nothing changed");
    f.quiet();
}

#[tokio::test]
async fn a_slow_drawing_leaves_the_last_one_and_redraws_once() {
    let mut f = frontend(Surface::Tui).await;
    assert_eq!(f.drawn().await, "drawn");
    let (slow, gate) = held(text("new"));
    f.daemon.say("render", [slow]);
    f.remote.invalidate(Some(&TabId::from("items")));
    let asked = Instant::now();
    assert_eq!(f.drawn().await, "drawn");
    assert!(asked.elapsed() >= RENDER_GRACE);
    assert_eq!(f.drawn().await, "drawn", "one request at a time");
    assert_eq!(f.daemon.asked("render").len(), 2);
    gate.notify_one();
    assert!(matches!(f.event().await, ViewEvent::Redraw(t) if t.0 == "items"));
    assert_eq!(f.drawn().await, "new");
    f.quiet();
}

#[tokio::test]
async fn the_window_never_waits_for_a_drawing() {
    let mut f = frontend(Surface::Gui).await;
    let (slow, gate) = held(text("drawn"));
    f.daemon.say("render", [slow]);
    // Held back until below: whoever waits for it waits forever.
    let drawn = tokio::time::timeout(Duration::from_secs(5), f.drawn()).await;
    assert_eq!(drawn.as_deref(), Ok("loading…"));
    gate.notify_one();
    assert!(matches!(f.event().await, ViewEvent::Redraw(_)));
    assert_eq!(f.drawn().await, "drawn");
}

#[tokio::test]
async fn rows_that_change_while_drawing_are_drawn_next() {
    let mut f = frontend(Surface::Gui).await;
    let (first, gate) = held(text("two rows"));
    let (second, gate_two) = held(text("one row"));
    f.daemon.say("render", [first, second]);
    f.drawn().await;
    f.view.apply_snapshot(snap(2, &["a"]));
    f.drawn().await;
    gate.notify_one();
    assert!(matches!(f.event().await, ViewEvent::Redraw(_)));
    assert_eq!(f.drawn().await, "two rows", "the last drawing, meanwhile");
    gate_two.notify_one();
    assert!(matches!(f.event().await, ViewEvent::Redraw(_)));
    assert_eq!(f.drawn().await, "one row");
    let asked = f.daemon.asked("render");
    let shown = |i: usize| asked[i]["model"]["rows"].as_array().unwrap().len();
    assert_eq!((asked.len(), shown(0), shown(1)), (2, 2, 1));
}

#[tokio::test]
async fn a_page_without_a_view_is_its_table_and_a_failure_is_told() {
    let f = frontend(Surface::Tui).await;
    f.daemon.say("render", [failed(404, "not_found")]);
    // These widgets have no bare table; that one was asked for is enough.
    let e = f.view.render().await.unwrap_err().to_text();
    assert!(e.contains("columns") && !e.contains("not_found"), "{e}");
    f.remote.invalidate(None);
    f.daemon.say("render", [failed(503, "unavailable")]);
    let e = f.view.render().await.unwrap_err();
    assert!(e.to_text().contains("it is unavailable"), "{e:?}");
}

#[tokio::test]
async fn a_quick_command_says_nothing_but_its_answer() {
    let mut f = frontend(Surface::Tui).await;
    f.daemon.say("act", [done(&json!({ "notify": "went" }))]);
    let effects = f.view.key("x").await.unwrap().unwrap();
    assert_eq!(effects, [Effect::Notify("went".into())]);
    f.quiet();
}

#[tokio::test]
async fn a_slow_command_shows_until_its_answer_arrives() {
    let mut f = frontend(Surface::Tui).await;
    let (slow, gate) = held(done(&json!({ "notify": "went" })));
    f.daemon.say("act", [slow]);
    f.view.key("x").await.unwrap();
    f.running("items:go", true).await;
    // Pressed again, it is not sent again.
    let effects = f.view.key("x").await.unwrap().unwrap();
    assert_eq!(effects, [Effect::Notify("items:go: still working".into())]);
    assert_eq!(f.daemon.asked("act").len(), 1);
    gate.notify_one();
    f.running("items:go", false).await;
    match f.event().await {
        ViewEvent::Effects { key, out, .. } => {
            assert_eq!(
                (key.as_deref(), &out["notify"]),
                (Some("x"), &json!("went"))
            );
        }
        other => panic!("{other:?}"),
    }
    f.quiet();
}

#[tokio::test]
async fn a_slow_command_that_fails_ends_and_says_why() {
    let mut f = frontend(Surface::Tui).await;
    let (slow, gate) = held(failed(503, "unavailable"));
    f.daemon.say("act", [slow]);
    f.view.key("x").await.unwrap();
    f.running("items:go", true).await;
    gate.notify_one();
    f.running("items:go", false).await;
    assert!(
        matches!(f.event().await, ViewEvent::Failed { message, .. } if message == "it is unavailable")
    );
}

#[tokio::test]
async fn a_confirmed_command_shows_from_the_yes_to_the_answer() {
    let mut f = frontend(Surface::Tui).await;
    let asks = ok(json!({ "outcome": "needs_confirmation", "effects": [] }));
    let (slow, gate) = held(done(&json!({ "notify": "went" })));
    f.daemon.say("act", [asks, slow]);
    f.view.key("x").await.unwrap();
    let ViewEvent::Confirm(c) = f.event().await else {
        panic!("a question")
    };
    f.quiet();
    c.confirm();
    f.running("items:go", true).await;
    gate.notify_one();
    f.running("items:go", false).await;
    assert!(matches!(f.event().await, ViewEvent::Effects { .. }));
    let asked = f.daemon.asked("act");
    assert_eq!(
        asked
            .iter()
            .map(|a| a["confirmed"] == true)
            .collect::<Vec<_>>(),
        [false, true]
    );
}

#[tokio::test]
async fn an_action_naming_no_rows_gets_those_it_takes() {
    for (action, wanted) in [("go", json!(["a"])), ("new", json!([]))] {
        let mut f = frontend(Surface::Tui).await;
        f.daemon.say("act", [done(&json!({ "action": action }))]);
        let effects = f.view.key("x").await.unwrap().unwrap();
        let req = effects[0].to_request(RequestId(1), &"items".into());
        assert_eq!(json!(req.unwrap().rows), wanted, "{action}");
    }
}

#[tokio::test]
async fn focus_groups_are_changed_without_waiting() {
    use vett_view::GroupChange;
    let mut f = frontend(Surface::Tui).await;
    let shop = json!({ "id": "1", "name": "Shop", "projects": ["api"] });
    let project = json!({ "id": "p", "name": "api", "root": "/api", "repo": "acme/api",
        "default_branch": "main", "registered_at": "2026-01-01T00:00:00Z" });
    f.daemon.say("projects", [ok(json!([project]))]);
    f.daemon.say("focus-groups", [ok(json!([shop]))]);
    f.daemon.say("Shop", [ok(shop)]);
    let changes = [
        GroupChange::Save {
            name: "Shop".into(),
            projects: vec!["api".into()],
        },
        GroupChange::Rename {
            name: "Shop".into(),
            to: "Store".into(),
        },
        GroupChange::Delete {
            name: "Shop".into(),
        },
    ];
    for change in changes {
        f.remote.change_group(change);
        // The groups as they are now follow.
        let ViewEvent::Projects { projects, groups } = f.event().await else {
            panic!("no projects");
        };
        assert_eq!((projects.len(), groups[0].name.as_str()), (1, "Shop"));
    }
    assert_eq!(
        f.daemon.asked("Shop"),
        [
            json!({ "projects": ["api"] }),
            json!({ "rename_to": "Store" }),
            Json::Null,
        ]
    );
    f.daemon.say("Shop", [failed(409, "conflict")]);
    f.remote.change_group(GroupChange::Delete {
        name: "Shop".into(),
    });
    assert!(matches!(f.event().await, ViewEvent::GroupFailed(m) if m == "it is conflict"));
    f.quiet();
}

/// `n` shows as a word; the drawing a package sends as text.
fn drawing(n: u64, word: &str) -> Json {
    let picture = json!({ "shapes": { "colors": ["text"], "shapes": [
        { "t": [0, 0, 0, word, 13, "s", false, 1] }
    ] } });
    json!({ "number": n, "picture": picture.to_string(), "effects": null })
}

fn word(shown: &vett_view::Shown) -> Option<String> {
    use vett_api::drawing::{Picture, Shape};
    match &**shown.picture.as_ref()? {
        Picture::Shapes(d) => match &d.shapes[0] {
            Shape::Text(t) => Some(t.text.clone()),
            other => panic!("{other:?}"),
        },
        other @ Picture::Cells(_) => panic!("{other:?}"),
    }
}

/// The frontend's component `load` and a word for each time it changed.
struct Component {
    components: vett_view::Components,
    changes: UnboundedReceiver<()>,
    place: vett_view::Place,
}

impl Component {
    async fn of(f: &mut Frontend) -> Self {
        if f.drawn().await != "drawn" {
            // The desktop does not wait for a page.
            assert!(matches!(f.event().await, ViewEvent::Redraw(_)));
        }
        let (tx, changes) = tokio::sync::mpsc::unbounded_channel();
        let components = f.remote.components().clone();
        components.on_change(move || {
            let _ = tx.send(());
        });
        Self {
            components,
            changes,
            place: vett_view::Place {
                size: vett_api::Size {
                    width: 100.0,
                    height: 50.0,
                },
                scale: 1.0,
                focused: false,
            },
        }
    }

    fn show(&self) -> vett_view::Shown {
        self.components.show("items", "load", self.place)
    }

    async fn changed(&mut self) {
        let wait = tokio::time::timeout(Duration::from_secs(5), self.changes.recv());
        wait.await.expect("a change").unwrap();
    }

    fn moves(&self, x: f32) {
        let event = vett_api::FrameEvent::Move { x, y: 1.0 };
        self.components.send("items", "load", event);
    }
}

#[tokio::test]
async fn a_component_is_asked_for_only_when_there_is_reason() {
    let mut f = frontend(Surface::Gui).await;
    f.daemon.say("frame", [ok(drawing(1, "one"))]);
    let mut c = Component::of(&mut f).await;
    assert!(c.show().picture.is_none(), "nobody waits");
    c.changed().await;
    assert_eq!(word(&c.show()).as_deref(), Some("one"));
    c.show();
    assert_eq!(f.daemon.asked("frame").len(), 1, "nothing changed");
    // Another size, input, and a page that changed.
    c.place.size.width = 200.0;
    c.show();
    c.changed().await;
    c.moves(3.0);
    c.changed().await;
    f.view.apply_snapshot(snap(2, &["a", "b", "c"]));
    f.drawn().await;
    c.show();
    c.changed().await;
    let asked = f.daemon.asked("frame");
    assert_eq!(asked.len(), 4);
    let views: Vec<bool> = asked.iter().map(|r| r["view"].is_object()).collect();
    assert_eq!(
        views,
        [true, false, false, true],
        "the page only when it changed"
    );
    let have: Vec<_> = asked.iter().map(|r| r["have"].as_u64().unwrap()).collect();
    assert_eq!(have, [0, 1, 1, 1]);
    assert_eq!(
        asked[2]["events"],
        json!([{ "on": "move", "x": 3.0, "y": 1.0 }])
    );
    assert_eq!(asked[1]["size"]["width"], 200.0);
}

#[tokio::test]
async fn input_during_a_frame_goes_into_the_next_as_one() {
    let mut f = frontend(Surface::Gui).await;
    let (slow, gate) = held(ok(drawing(1, "one")));
    f.daemon.say("frame", [slow, ok(drawing(2, "two"))]);
    let mut c = Component::of(&mut f).await;
    c.show();
    for x in [1.0, 2.0, 3.0] {
        c.moves(x);
    }
    gate.notify_one();
    c.changed().await;
    c.changed().await;
    assert_eq!(word(&c.show()).as_deref(), Some("two"));
    let asked = f.daemon.asked("frame");
    assert_eq!(asked.len(), 2);
    assert_eq!(
        asked[1]["events"],
        json!([{ "on": "move", "x": 3.0, "y": 1.0 }])
    );
}

#[tokio::test]
async fn a_package_that_forgot_the_page_gets_it_with_the_same_input() {
    let mut f = frontend(Surface::Gui).await;
    let replies = [
        ok(drawing(1, "one")),
        failed(409, "conflict"),
        ok(drawing(1, "again")),
    ];
    f.daemon.say("frame", replies);
    let mut c = Component::of(&mut f).await;
    c.show();
    c.changed().await;
    c.moves(4.0);
    c.changed().await;
    c.changed().await;
    assert_eq!(word(&c.show()).as_deref(), Some("again"));
    assert!(c.show().error.is_none());
    let asked = f.daemon.asked("frame");
    assert_eq!(asked[1]["events"], asked[2]["events"]);
    assert!(asked[2]["view"].is_object());
}

#[tokio::test]
async fn a_failing_component_keeps_its_picture_and_says_why() {
    let mut f = frontend(Surface::Gui).await;
    let bad = json!({ "number": 2, "picture": "{\"shapes\":7}", "effects": null });
    let replies = [
        ok(drawing(1, "one")),
        failed(503, "unavailable"),
        ok(bad),
        ok(drawing(3, "three")),
    ];
    f.daemon.say("frame", replies);
    let mut c = Component::of(&mut f).await;
    c.show();
    c.changed().await;
    c.moves(1.0);
    c.changed().await;
    let shown = c.show();
    assert_eq!(shown.error.as_deref(), Some("it is unavailable"));
    assert_eq!(word(&shown).as_deref(), Some("one"));
    assert_eq!(
        f.daemon.asked("frame").len(),
        2,
        "it is not asked over and over"
    );
    c.moves(2.0);
    c.changed().await;
    assert!(c.show().error.is_some(), "not a drawing");
    c.moves(3.0);
    c.changed().await;
    assert_eq!(word(&c.show()).as_deref(), Some("three"));
    assert_eq!(c.show().error, None);
}

#[tokio::test]
async fn a_component_answers_with_effects_and_repaints_when_it_said() {
    let mut f = frontend(Surface::Gui).await;
    let mut first = drawing(1, "one");
    first["effects"] = json!({ "action": "go" });
    first["copy"] = "text".into();
    first["repaint_after"] = json!(0.0);
    first["cursor"] = "hand".into();
    f.daemon.say(
        "frame",
        [ok(first), ok(json!({ "number": 1, "effects": null }))],
    );
    let mut c = Component::of(&mut f).await;
    c.show();
    c.changed().await;
    let shown_at = Instant::now();
    assert_eq!(c.show().cursor, "hand");
    match f.event().await {
        // The highlighted row is filled in, as for a command.
        ViewEvent::Effects { key: None, out, .. } => {
            assert_eq!(
                out,
                json!({ "action": "go", "rows": ["a"], "copy": "text" })
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(f.daemon.asked("frame").len(), 1, "not before its time");
    c.changed().await;
    assert!(shown_at.elapsed() >= Duration::from_millis(10));
    c.show();
    c.changed().await;
    assert_eq!(f.daemon.asked("frame").len(), 2);
    assert_eq!(
        word(&c.show()).as_deref(),
        Some("one"),
        "the same as before"
    );
    f.quiet();
}
