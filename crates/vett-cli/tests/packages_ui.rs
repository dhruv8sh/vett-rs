//! Package executables end to end: a daemon with packages of this test's own, and the terminal
//! UI's own state machine driving them over the daemon's sockets. vett's packages are tested
//! the same way in their repository, `vett-packages`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use vett_daemon::agent::FixedAgent;
use vett_daemon::config::Config;
use vett_daemon::executables::ExecutableHost;
use vett_daemon::packages::PackageRuntime;
use vett_daemon::state::{AppState, Ports};
use vett_paths::Paths;
use vett_protocol::{ClientInfo, ClientMsg, Surface, TabId};
use vett_testkit::fakes::{
    FakeForge, FakeLoad, FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};
use vett_tui::scripted::{Out, ScriptedApp, host_factory};
use vett_view::{Remote, ViewEvent};

/// The daemon's HTTP and tab-model sockets over `ports`.
async fn serve(ports: Ports, paths: &Paths, host: ExecutableHost) -> Arc<PackageRuntime> {
    let state = AppState::new(ports, paths.clone(), Config::default()).unwrap();
    vett_paths::ensure_private_dir(paths.socket().parent().unwrap()).unwrap();
    let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
    let app = vett_daemon::app(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let models = vett_daemon::models_server::bind(&paths.models_socket()).unwrap();
    let runtime = PackageRuntime::start(&state, Arc::new(host)).await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let serving = runtime.clone();
    tokio::spawn(async move {
        let _stop = stop;
        vett_daemon::models_server::serve(models, serving, stopped).await;
    });
    runtime
}

struct Ui {
    app: ScriptedApp,
    remote: Remote,
    events: tokio::sync::mpsc::UnboundedReceiver<ViewEvent>,
    session: vett_client::models::ModelSession,
}

impl Ui {
    /// The terminal UI connected to the daemon at `paths`, as `vett tui` sets it up.
    async fn open(paths: &Paths, client: vett_client::Client) -> Self {
        let (remote, events) = Remote::new(client, Surface::Tui);
        tokio::spawn(remote.clone().follow());
        let app = ScriptedApp::new(host_factory(remote.clone())).await;
        let session = vett_client::models::connect(
            &paths.models_socket(),
            ClientInfo {
                surface: Surface::Tui,
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
        )
        .await
        .unwrap();
        let mut ui = Ui {
            app,
            remote,
            events,
            session,
        };
        let out = ui
            .app
            .connect(ui.session.catalogue.clone(), ui.session.diagnostics.clone())
            .await;
        ui.send(out).await;
        ui
    }

    /// Connects again after the daemon went away, as the event loop does.
    async fn reconnect(&mut self, paths: &Paths) {
        let deadline = Instant::now() + Duration::from_secs(20);
        self.session = loop {
            let info = ClientInfo {
                surface: Surface::Tui,
                version: env!("CARGO_PKG_VERSION").to_owned(),
            };
            match vett_client::models::connect(&paths.models_socket(), info).await {
                Ok(session) => break session,
                Err(e) => assert!(Instant::now() < deadline, "{e}"),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let (catalogue, diagnostics) = (
            self.session.catalogue.clone(),
            self.session.diagnostics.clone(),
        );
        let out = self.app.connect(catalogue, diagnostics).await;
        self.send(out).await;
    }

    async fn send(&self, out: Vec<Out>) {
        for o in out {
            let Out::Send(m) = o else { continue };
            let s = &self.session.sender;
            match m {
                ClientMsg::Subscribe { tab } => s.subscribe(tab).await,
                ClientMsg::Unsubscribe { tab } => s.unsubscribe(tab).await,
                ClientMsg::Resync { tab } => s.resync(tab).await,
                ClientMsg::Refresh { tab } => s.refresh(tab).await,
                ClientMsg::Action(a) => s.action(a).await,
                ClientMsg::Confirm(c) => s.confirm(c).await,
                _ => Ok(()),
            }
            .unwrap();
        }
    }

    /// Takes what arrived from the daemon, as the event loop does.
    async fn pump(&mut self) {
        let out = tokio::select! {
            Some(m) = self.session.messages.recv() => self.app.server(m).await,
            Some(e) = self.events.recv() => {
                match &e {
                    ViewEvent::Invalidate(tab) => self.remote.invalidate(Some(tab)),
                    ViewEvent::Changed => self.remote.invalidate(None),
                    _ => {}
                }
                self.app.view_event(e).await
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {
                self.app.refresh().await;
                Vec::new()
            }
        };
        self.send(out).await;
    }

    async fn screen(&mut self) -> String {
        let mut terminal = Terminal::new(TestBackend::new(160, 45)).unwrap();
        let mut drawn = None;
        terminal.draw(|f| drawn = Some(self.app.draw(f))).unwrap();
        let drawn = drawn.unwrap();
        let resized = self
            .remote
            .set_size(f32::from(drawn.body.width), f32::from(drawn.body.height));
        if self.app.set_table_height(drawn.table_height).await || resized {
            self.app.refresh().await;
            terminal.draw(|f| drop(self.app.draw(f))).unwrap();
        }
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }

    /// Waits for the screen to show all of `wanted`.
    async fn until(&mut self, wanted: &[&str]) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let screen = self.screen().await;
            if wanted.iter().all(|w| screen.contains(w)) {
                return screen;
            }
            assert!(
                Instant::now() < deadline,
                "never showed {wanted:?}; mode {:?}, notice {:?}, diagnostics {:?}\n{screen}",
                self.app.mode(),
                self.app.notice(),
                self.app.host().diagnostics(),
            );
            self.pump().await;
        }
    }

    async fn press(&mut self, code: KeyCode) {
        let out = self.app.key(KeyEvent::new(code, KeyModifiers::NONE)).await;
        self.send(out).await;
    }

    async fn type_key(&mut self, c: char) {
        self.press(KeyCode::Char(c)).await;
    }
}

/// Ports on fakes, with nothing in them.
fn ports() -> Ports {
    let store = Arc::new(MemStore::default());
    Ports {
        store: store.clone(),
        tasks: store.clone(),
        workflows: store.clone(),
        steps: None,
        builds: store.clone(),
        reviews: store.clone(),
        agent: Arc::new(FixedAgent(Arc::new(FakeReviewAgent::default()))),
        runner: Arc::new(FakeRunner::default()),
        load: Arc::new(FakeLoad::idle()),
        forge: Arc::new(FakeForge::with_user("octocat")),
        vcs: Arc::new(FakeVcs::default()),
        clock: Arc::new(FixedClock::at("2026-11-20T00:00:00Z")),
        ids: Arc::new(SeqIds::default()),
        inhibitor: Arc::new(vett_testkit::fakes::FakeInhibitor::default()),
        processes: Arc::new(vett_testkit::fakes::FakeProcesses::default()),
        notifier: Arc::new(vett_testkit::fakes::FakeNotifier::default()),
        state: store.clone(),
        costs: store,
        remotes: Arc::new(|_, _| unreachable!("no remotes configured")),
        releases: Arc::new(vett_testkit::fakes::FakeReleases::default()),
    }
}

/// Two pages, each a table of the same two rows.
const BIRDS: &str = r#"#!/bin/sh
respond() { printf '{"type":"response","id":%s,%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  case $line in
    '{"type":"request"'*) ;;
    *) continue ;;
  esac
  id=${line#*\"id\":}; id=${id%%,*}
  case $line in
    *'"method":"init"'*)
      respond "$id" '"ok":{"protocol":2,"tabs":{"robins":{"title":"Robins","fields":[{"key":"id","kind":"text","text":true}],"columns":[{"key":"id"}]},"wrens":{"title":"Wrens","fields":[{"key":"id","kind":"text","text":true}],"columns":[{"key":"id"}]}}}' ;;
    *'"method":"source"'*) respond "$id" '"ok":[{"id":"brown.one"},{"id":"grey.one"}]' ;;
    *'"method":"summary"'*) respond "$id" '"ok":{}' ;;
    *'"method":"render"'*) respond "$id" '"ok":{"type":"table"}' ;;
    *'"method":"shutdown"'*) respond "$id" '"ok":null'; exit 0 ;;
    *) respond "$id" '"ok":null' ;;
  esac
done
"#;

/// Installs and approves a package whose program is `script`.
fn install(paths: &Paths, name: &str, script: &str, rest: &str) {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("run.sh"), script).unwrap();
    std::fs::write(
        source.path().join("package.ron"),
        format!(r#"(name: "{name}", version: "1", binary: "run.sh", {rest})"#),
    )
    .unwrap();
    vett_host::files::scaffold(paths).unwrap();
    let sums = vett_host::install::Checksums::parse([vett_host::trust::hash_file(
        &source.path().join("run.sh"),
    )
    .unwrap()])
    .unwrap();
    vett_host::install::add(paths, source.path(), None, Vec::new(), false, &sums, None).unwrap();
    let (_, grant, hash) = vett_host::install::pending_approval(paths, name).unwrap();
    vett_host::install::approve(paths, name, &hash, &grant).unwrap();
}

const BIRDS_PAGES: &str =
    r#"pages: [(id: "robins", title: "Robins"), (id: "wrens", title: "Wrens", tab: "own")]"#;

/// Declares one tab with rows and never answers `render`.
const WEDGED: &str = r#"#!/bin/sh
respond() { printf '{"type":"response","id":%s,%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  case $line in
    '{"type":"request"'*) ;;
    *) continue ;;
  esac
  id=${line#*\"id\":}; id=${id%%,*}
  case $line in
    *'"method":"init"'*)
      respond "$id" '"ok":{"protocol":2,"tabs":{"slow":{"title":"Slowpoke","fields":[{"key":"id","kind":"text"}],"columns":[{"key":"id"}]}}}' ;;
    *'"method":"source"'*) respond "$id" '"ok":[{"id":"one"}]' ;;
    *'"method":"summary"'*) respond "$id" '"ok":{}' ;;
    *'"method":"render"'*) ;;
    *) respond "$id" '"ok":null' ;;
  esac
done
"#;

/// A package that stops answering shows as loading, then as its error, and the UI keeps
/// taking keys all along.
#[tokio::test(flavor = "multi_thread")]
async fn a_wedged_package_never_blocks_the_ui() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::from_home(&std::fs::canonicalize(home.path()).unwrap());
    install(&paths, "slow", WEDGED, "timeout_secs: 8");

    let host = ExecutableHost::new(paths.clone());
    let runtime = serve(ports(), &paths, host).await;
    let mut ui = Ui::open(&paths, vett_client::Client::new(paths.socket())).await;
    let out = ui.app.switch(&TabId::from("slow:slow")).await;
    ui.send(out).await;

    let started = Instant::now();
    ui.until(&["Slowpoke", "loading"]).await;
    let pressed = Instant::now();
    ui.type_key('j').await;
    ui.type_key('?').await;
    ui.until(&["help"]).await;
    ui.press(KeyCode::Esc).await;
    assert!(pressed.elapsed() < Duration::from_secs(2), "keys waited");
    ui.until(&["view error", "did not answer within 8s"]).await;
    assert!(started.elapsed() < Duration::from_secs(25));
    runtime.stop().await;
}

/// `vett.ron` with `tabs` as its list of tabs.
fn write_tabs(paths: &Paths, plain: &str, tabs: &str) {
    let end = plain.rfind(')').unwrap();
    let text = format!("{}tabs: {tabs},\n)\n", &plain[..end]);
    std::fs::write(paths.config_dir.join("vett.ron"), text).unwrap();
}

/// The bar of an open UI follows `vett.ron`, and a mistake there leaves it as it was.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_ui_follows_vett_ron() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::from_home(&std::fs::canonicalize(home.path()).unwrap());
    install(&paths, "birds", BIRDS, BIRDS_PAGES);
    let host = ExecutableHost::new(paths.clone());
    let runtime = serve(ports(), &paths, host).await;
    let mut ui = Ui::open(&paths, vett_client::Client::new(paths.socket())).await;
    ui.until(&["Robins", "Wrens"]).await;
    let out = ui.app.switch(&TabId::from("birds:wrens")).await;
    ui.send(out).await;
    ui.until(&["grey.one"]).await;

    let plain = std::fs::read_to_string(paths.config_dir.join("vett.ron")).unwrap();
    let together =
        r#"[(title: "Mine", key: "u", pages: ["page:birds:robins", "page:birds:wrens"])]"#;
    write_tabs(&paths, &plain, together);
    // A row near the top: the query and the second line of tabs take from the table.
    let screen = ui.until(&["Mine ▾", "Robins", "Wrens", "grey.one"]).await;
    assert!(screen.contains("switch page"), "{screen}");
    assert_eq!(
        ui.app.active(),
        Some(&TabId::from("birds:wrens")),
        "stays on its page"
    );
    ui.type_key('[').await;
    assert_eq!(ui.app.active(), Some(&TabId::from("birds:robins")));

    // Half an edit saved: the tabs go on as they were.
    std::fs::write(paths.config_dir.join("vett.ron"), "(tabs: [").unwrap();
    let client = vett_client::Client::new(paths.socket());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let now = client.packages().await.unwrap();
        if now.diagnostics.iter().any(|d| d.contains("vett.ron")) {
            let birds = now.packages.iter().find(|p| p.name == "birds").unwrap();
            assert_eq!(birds.tabs["birds:wrens"]["parent"], "birds:robins");
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", now.diagnostics);
        ui.pump().await;
    }
    ui.until(&["Mine ▾", "Robins", "Wrens"]).await;

    write_tabs(&paths, &plain, r#"["page:birds:wrens"]"#);
    ui.until(&["1 Wrens"]).await;
    let screen = ui.screen().await;
    assert!(!screen.contains("Mine"), "{screen}");
    runtime.stop().await;
}

/// Runs the built `vett` for the home at `root`.
fn vett(root: &Path, args: &[&str]) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_vett"))
        .args(args)
        .env("VETT_HOME", root)
        .env_remove("VETT_RUNTIME_DIR")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "vett {args:?}: {stderr}");
}

/// Stops the daemon of a home, whatever became of the test.
struct StopDaemon<'a>(&'a Path);

impl Drop for StopDaemon<'_> {
    fn drop(&mut self) {
        let _ = std::process::Command::new(env!("CARGO_BIN_EXE_vett"))
            .args(["daemon", "stop", "--force"])
            .env("VETT_HOME", self.0)
            .env_remove("VETT_RUNTIME_DIR")
            .output();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_ui_survives_a_daemon_restart() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let root = std::fs::canonicalize(home.path()).unwrap();
    let paths = Paths::from_home(&root);
    install(&paths, "birds", BIRDS, BIRDS_PAGES);
    let _stop = StopDaemon(&root);
    vett(&root, &["daemon", "--detach"]);
    let mut ui = Ui::open(&paths, vett_client::Client::new(paths.socket())).await;
    ui.until(&["Robins", "Wrens"]).await;
    let out = ui.app.switch(&TabId::from("birds:wrens")).await;
    ui.send(out).await;
    ui.until(&["grey.one", "brown.one"]).await;
    for c in "/grey".chars() {
        ui.type_key(c).await;
    }
    ui.press(KeyCode::Enter).await;
    assert!(!ui.screen().await.contains("brown.one"));

    vett(&root, &["daemon", "stop", "--force"]);
    while ui.session.messages.recv().await.is_some() {}
    ui.app.disconnect();
    let screen = ui.until(&["offline"]).await;
    assert!(screen.contains("grey.one"), "what it had stays: {screen}");

    vett(&root, &["daemon", "--detach"]);
    ui.reconnect(&paths).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    // The packages start again; the page comes back with its search.
    loop {
        let screen = ui.until(&["Wrens"]).await;
        if screen.contains("grey.one") && !screen.contains("offline") {
            assert!(!screen.contains("brown.one"), "{screen}");
            break;
        }
        assert!(Instant::now() < deadline, "{screen}");
        ui.pump().await;
    }
    assert_eq!(ui.app.active(), Some(&TabId::from("birds:wrens")));
}
