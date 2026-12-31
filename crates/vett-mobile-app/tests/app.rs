//! The whole app, headless, against a daemon with a package: paired over TLS, drawn, tapped,
//! cut off and back.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::Request;
use eframe::egui::{
    self, Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect, Shape, Vec2,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vett_api::routes;
use vett_daemon::agent::FixedAgents;
use vett_daemon::config::Config;
use vett_daemon::devices::{DeviceService, device_app};
use vett_daemon::executables::ExecutableHost;
use vett_daemon::packages::PackageRuntime;
use vett_daemon::state::{AppState, Ports};
use vett_mobile_app::system::{FromSystem, Insets, System};
use vett_mobile_app::{MobileApp, Source};
use vett_paths::Paths;
use vett_testkit::fakes::{
    FakeBaseAdvisor, FakeDraftWriter, FakeForge, FakeInhibitor, FakeLoad, FakeNotifier,
    FakeProcesses, FakeReleases, FakeRemoteRunner, FakeReviewAgent, FakeRunner, FakeVcs,
    FixedClock, MemStore, SeqIds,
};

/// A tab for phones with a button for an action, one that is not for them, and a page that
/// says how it was asked for.
const SCRIPT: &str = r#"#!/bin/sh
respond() { printf '{"type":"response","id":%s,%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  case $line in
    '{"type":"request"'*) ;;
    *) continue ;;
  esac
  id=${line#*\"id\":}; id=${id%%,*}
  case $line in
    *'"method":"init"'*)
      respond "$id" '"ok":{"protocol":2,"tabs":{"birds":{"title":"@TITLE@","surfaces":["tui","gui","mobile"],"fields":[{"key":"id","kind":"text"}],"columns":[{"key":"id"}],"actions":{"feed":{"rows":"none","confirm":"always"}}},"desk":{"title":"Desk","surfaces":["tui","gui"],"fields":[{"key":"id","kind":"text"}],"columns":[{"key":"id"}]}}}' ;;
    *'"method":"source"'*) respond "$id" '"ok":[{"id":"one"}]' ;;
    *'"method":"summary"'*) respond "$id" '"ok":{"total":1}' ;;
    *'"method":"render"'*'"surface":"mobile"'*)
      respond "$id" '"ok":{"type":"col","children":[{"type":"text","text":"a robin"},{"type":"button","label":"Feed them","effect":{"action":"feed","rows":[]}}]}' ;;
    *'"method":"render"'*) respond "$id" '"ok":{"type":"text","text":"not a phone"}' ;;
    *'"method":"action"'*) printf 'fed\n' >> fed; respond "$id" '"ok":{"notify":"they ate"}' ;;
    *'"method":"action_result"'*) respond "$id" '"ok":{"notify":"they ate"}' ;;
    *'"method":"shutdown"'*) respond "$id" '"ok":null'; exit 0 ;;
    *) respond "$id" '"ok":null' ;;
  esac
done
"#;

struct Daemon {
    home: tempfile::TempDir,
    svc: Arc<DeviceService>,
    runtime: Arc<PackageRuntime>,
    port: Value,
}

fn state(paths: &Paths) -> AppState {
    let store = Arc::new(MemStore::default());
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        workflows: store.clone(),
        steps: None,
        builds: store.clone(),
        reviews: store.clone(),
        agent: Arc::new(FixedAgents {
            review: Arc::new(FakeReviewAgent::default()),
            advisor: Arc::new(FakeBaseAdvisor::default()),
            writer: Arc::new(FakeDraftWriter::default()),
        }),
        runner: Arc::new(FakeRunner::default()),
        load: Arc::new(FakeLoad::idle()),
        forge: Arc::new(FakeForge::with_user("octocat")),
        vcs: Arc::new(FakeVcs::default()),
        clock: Arc::new(FixedClock::default()),
        ids: Arc::new(SeqIds::default()),
        inhibitor: Arc::new(FakeInhibitor::default()),
        processes: Arc::new(FakeProcesses::default()),
        notifier: Arc::new(FakeNotifier::default()),
        state: store.clone(),
        costs: store,
        remotes: Arc::new(|_: &str, _: &vett_daemon::config::RemoteConfig| {
            Ok(Arc::new(FakeRemoteRunner::default())
                as Arc<dyn vett_core::ports::RemoteBuildRunner>)
        }),
        releases: Arc::new(FakeReleases::default()),
    };
    AppState::new(ports, paths.clone(), Config::default()).unwrap()
}

fn install(home: &std::path::Path, paths: &Paths, title: &str) {
    let source = home.join("src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("run.sh"), SCRIPT.replace("@TITLE@", title)).unwrap();
    let manifest =
        r#"(name: "birds", version: "1", binary: "run.sh", permissions: ["store_read"])"#;
    std::fs::write(source.join("package.ron"), manifest).unwrap();
    let sums =
        vett_host::install::Checksums::parse([
            vett_host::trust::hash_file(&source.join("run.sh")).unwrap()
        ])
        .unwrap();
    vett_host::install::add(paths, &source, None, Vec::new(), true, &sums, None).unwrap();
    let (_, grant, hash) = vett_host::install::pending_approval(paths, "birds").unwrap();
    vett_host::install::approve(paths, "birds", &hash, &grant).unwrap();
}

impl Daemon {
    async fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(home.path());
        let state = state(&paths);
        install(home.path(), &paths, "Birds");
        let host = Arc::new(ExecutableHost::new(paths.clone()));
        let runtime = PackageRuntime::start(&state, host).await;
        let svc = DeviceService::new(paths.data_dir.join("devices"), device_app(state));
        let mut d = Self {
            home,
            svc,
            runtime,
            port: json!(0),
        };
        d.port = d.access(true).await;
        d
    }

    async fn admin(&self, method: &str, uri: &str, body: Value) -> Value {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.svc.admin_routes().oneshot(req).await.unwrap();
        assert!(res.status().is_success(), "{method} {uri}: {res:?}");
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    async fn access(&self, on: bool) -> Value {
        let req = json!({ "enabled": on, "port": self.port });
        self.admin("PUT", routes::DEVICES_ACCESS, req).await["port"].clone()
    }

    /// The link `vett device pair` shows, for this machine.
    async fn link(&self, write: bool) -> String {
        let req = json!({ "write": write, "launch": false });
        let open = self.admin("POST", routes::DEVICES_PAIRING, req).await;
        let (code, fp) = (&open["code"], &open["fingerprint"]);
        vett_api::PairLink {
            address: format!("127.0.0.1:{}", self.port),
            fingerprint: fp.as_str().unwrap().to_owned(),
            code: code.as_str().unwrap().to_owned(),
        }
        .to_string()
    }

    fn fed(&self) -> bool {
        let mut dirs = vec![self.home.path().to_owned()];
        while let Some(dir) = dirs.pop() {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                if e.file_name() == "fed" {
                    return true;
                }
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    dirs.push(e.path());
                }
            }
        }
        false
    }
}

/// What the app and a phone's system say to each other.
#[derive(Default)]
struct Told {
    events: Vec<FromSystem>,
    keyboard: Vec<bool>,
    left: usize,
}

struct FakePhone(Arc<Mutex<Told>>);

impl System for FakePhone {
    fn events(&mut self) -> Vec<FromSystem> {
        std::mem::take(&mut self.0.lock().unwrap().events)
    }
    fn insets(&self) -> Option<Insets> {
        Some(Insets {
            top: 30.0,
            bottom: 20.0,
            ..Insets::default()
        })
    }
    fn keyboard(&self, show: bool) {
        self.0.lock().unwrap().keyboard.push(show);
    }
    fn output(&self, _: Vec<OutputCommand>) -> Vec<OutputCommand> {
        Vec::new()
    }
    fn paste(&self) -> bool {
        true
    }
    fn leave(&self, _: &egui::Context) {
        self.0.lock().unwrap().left += 1;
    }
}

struct Phone {
    ctx: egui::Context,
    app: MobileApp,
    told: Arc<Mutex<Told>>,
    began: Instant,
    texts: Vec<(String, Rect)>,
}

const SCREEN: Vec2 = Vec2::new(390.0, 844.0);

impl Phone {
    fn start(dir: &std::path::Path) -> Self {
        let ctx = egui::Context::default();
        let told = Arc::new(Mutex::new(Told::default()));
        let system = Box::new(FakePhone(told.clone()));
        let app = MobileApp::new(Source::Paired(dir.to_owned()), system, &ctx);
        Self {
            ctx,
            app,
            told,
            began: Instant::now(),
            texts: Vec::new(),
        }
    }

    fn frame(&mut self, events: Vec<Event>) {
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
            time: Some(self.began.elapsed().as_secs_f64()),
            events,
            ..RawInput::default()
        };
        self.app.input(&self.ctx, &mut raw);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| app.window(ui));
        out.textures_delta.clear();
        self.texts.clear();
        for c in &out.shapes {
            walk(&c.shape, &mut self.texts);
        }
    }

    fn find(&self, text: &str) -> Option<Rect> {
        let is = |(t, _): &&(String, Rect)| t.contains(text);
        self.texts.iter().rev().find(is).map(|(_, r)| *r)
    }

    /// Draws until `text` shows.
    async fn until(&mut self, text: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.find(text).is_none() {
            assert!(
                Instant::now() < end,
                "`{text}` never came: {:?}",
                self.texts
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
            self.frame(Vec::new());
        }
        // Where it is once nothing moves.
        self.frame(Vec::new());
    }

    fn tap(&mut self, text: &str) {
        let at = self
            .find(text)
            .unwrap_or_else(|| panic!("`{text}` is not there: {:?}", self.texts))
            .center();
        for pressed in [true, false] {
            let press = Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(at), press]);
        }
        self.frame(vec![Event::PointerGone]);
    }

    fn back(&mut self) {
        self.frame(vec![Event::Key {
            key: Key::BrowserBack,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn system(&mut self, e: FromSystem) {
        self.told.lock().unwrap().events.push(e);
        self.frame(Vec::new());
    }

    async fn pair(&mut self, daemon: &Daemon, write: bool) {
        self.until("Pair with your computer").await;
        let link = daemon.link(write).await;
        self.system(FromSystem::Link(link));
        self.frame(Vec::new());
        self.tap_button("Pair");
        self.until("a robin").await;
    }

    /// Taps the last thing called exactly `text`.
    fn tap_button(&mut self, text: &str) {
        self.texts.retain(|(t, _)| t == text);
        self.tap(text);
    }
}

fn walk(s: &Shape, out: &mut Vec<(String, Rect)>) {
    match s {
        Shape::Text(t) => out.push((t.galley.text().to_owned(), t.visual_bounding_rect())),
        Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
        _ => {}
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_phone_shows_the_packages_pages_and_keeps_them() {
    let daemon = Daemon::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut phone = Phone::start(dir.path());
    phone.pair(&daemon, false).await;
    assert!(phone.find("Birds").is_some());
    assert!(phone.find("Desk").is_none(), "not a page for phones");
    for (text, at) in &phone.texts {
        let inside = at.top() >= 30.0 && at.bottom() <= SCREEN.y - 20.0;
        assert!(inside, "`{text}` is under the system's bars: {at:?}");
    }

    // The computer goes away: the page stays, and says so.
    daemon.access(false).await;
    phone.until("Offline").await;
    assert!(phone.find("a robin").is_some());

    // The app starts again without it.
    let mut again = Phone::start(dir.path());
    again.until("Offline").await;
    again.until("a robin").await;
    assert!(again.find("as synced").is_some());

    // It is back, with another title: nothing on the phone changed for that.
    let paths = Paths::from_home(daemon.home.path());
    install(daemon.home.path(), &paths, "Feathers");
    daemon.runtime.reload().await;
    daemon.access(true).await;
    again.system(FromSystem::Resumed);
    again.until("Feathers").await;
    assert!(again.find("Offline").is_none());
    daemon.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_phone_is_refused_and_one_that_may_is_asked_first() {
    let daemon = Daemon::start().await;
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut reader = Phone::start(one.path());
    reader.pair(&daemon, false).await;
    reader.tap("Feed them");
    reader.until("may only read").await;
    assert!(!daemon.fed());

    let mut writer = Phone::start(two.path());
    writer.pair(&daemon, true).await;
    writer.tap("Feed them");
    writer.until("Go back").await;
    writer.back();
    while writer.find("Go back").is_some() {
        tokio::time::sleep(Duration::from_millis(15)).await;
        writer.frame(Vec::new());
    }
    writer.tap("Feed them");
    writer.until("Go back").await;
    writer.tap_button("Feed");
    let end = Instant::now() + Duration::from_secs(10);
    while !daemon.fed() {
        assert!(Instant::now() < end, "never fed: {:?}", writer.texts);
        tokio::time::sleep(Duration::from_millis(15)).await;
        writer.frame(Vec::new());
    }
    daemon.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_phone_offers_to_pair_again() {
    let daemon = Daemon::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut phone = Phone::start(dir.path());
    phone.pair(&daemon, false).await;
    let devices = daemon.admin("GET", routes::DEVICES, Value::Null).await;
    let id = devices[0]["id"].as_str().unwrap().to_owned();
    daemon
        .admin("DELETE", &routes::device(&id), Value::Null)
        .await;
    phone.until("does not know this phone").await;
    phone.tap("Pair again");
    phone.until("Pair with your computer").await;
    // Back to the kept pages, then out of the app.
    phone.back();
    phone.until("a robin").await;
    phone.back();
    assert_eq!(phone.told.lock().unwrap().left, 1);
    daemon.runtime.stop().await;
}

#[tokio::test]
async fn typing_reaches_the_field_the_keyboard_is_up_for() {
    let dir = tempfile::tempdir().unwrap();
    let mut phone = Phone::start(dir.path());
    phone.until("192.168.1.20").await;
    phone.tap("192.168.1.20");
    let asked = phone.told.lock().unwrap().keyboard.clone();
    assert!(!asked.is_empty() && asked.iter().all(|up| *up), "{asked:?}");
    let typed = |back, text: &str| FromSystem::Text {
        back,
        text: text.into(),
    };
    phone.system(typed(0, "10.0.0.8"));
    phone.system(typed(1, "9"));
    phone.until("10.0.0.9").await;
    phone.back();
    assert_eq!(phone.told.lock().unwrap().left, 1);
}
