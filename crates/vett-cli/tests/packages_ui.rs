//! The package executables end to end: a daemon with the first-party package binaries vett
//! installs itself (a temporary config, a fake forge and review agent), and the terminal
//! UI's own state machine driving them over the daemon's sockets.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use vett_core::review::{DraftComment, ReviewDraft, ReviewOutcome, Severity, Side, Verdict};
use vett_daemon::agent::FixedAgent;
use vett_daemon::config::Config;
use vett_daemon::executables::ExecutableHost;
use vett_daemon::packages::PackageRuntime;
use vett_daemon::state::{AppState, Ports};
use vett_host::first_party::FirstParty;
use vett_paths::Paths;
use vett_protocol::{ClientInfo, ClientMsg, Surface, TabId};
use vett_testkit::builders::{repo_info, review_request};
use vett_testkit::fakes::{
    FakeForge, FakeLoad, FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};
use vett_tui::scripted::{Out, ScriptedApp, host_factory};
use vett_view::{Remote, ViewEvent};

const PR7: &str = "https://github.com/acme/widget/pull/7";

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
    client: vett_client::Client,
}

impl Ui {
    /// The terminal UI connected to the daemon at `paths`, as `vett tui` sets it up.
    async fn open(paths: &Paths, client: vett_client::Client) -> Self {
        let (remote, events) = Remote::new(client.clone(), Surface::Tui);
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
            client,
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

fn draft() -> ReviewDraft {
    ReviewDraft {
        verdict: Verdict::RequestChanges,
        summary: "Two problems found.".into(),
        comments: vec![DraftComment {
            path: "src/lib.rs".into(),
            line: 3,
            side: Side::Right,
            body: "This panics on empty input.".into(),
            severity: Severity::Major,
            included: true,
        }],
    }
}

/// The package binaries cargo built beside `vett`.
fn shipped() -> FirstParty {
    let reviews = Path::new(env!("CARGO_BIN_EXE_vett-pkg-reviews"));
    FirstParty {
        bin_dir: reviews.parent().unwrap().to_path_buf(),
        manifests: vec![
            vett_pkg_builds::MANIFEST,
            vett_pkg_dashboard::MANIFEST,
            vett_pkg_milestones::MANIFEST,
            vett_pkg_prs::MANIFEST,
            vett_pkg_reviews::MANIFEST,
            vett_pkg_settings::MANIFEST,
            vett_pkg_tasks::MANIFEST,
            vett_pkg_worktrees::MANIFEST,
        ],
    }
}

struct Fakes {
    ports: Ports,
    agent: Arc<FakeReviewAgent>,
    forge: Arc<FakeForge>,
}

/// One repository at `repo` with pull request #7 waiting for a review.
fn fakes(repo: &str) -> Fakes {
    let agent = Arc::new(FakeReviewAgent::default());
    let forge = Arc::new(FakeForge::with_user("octocat"));
    let vcs = Arc::new(FakeVcs::default());
    let store = Arc::new(MemStore::default());
    vcs.add_repo(repo, repo_info(repo, Some("acme/widget")));
    vcs.set_pr_head(repo, 7, "head-7");
    forge.add_review_request(review_request("acme/widget", 7, "2026-11-20T00:00:00Z"));
    // A clock ahead of real time: a run queued by the test is never "before the request".
    let later = (jiff::Timestamp::now() + Duration::from_secs(3600)).to_string();
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        builds: store.clone(),
        reviews: store.clone(),
        agent: Arc::new(FixedAgent(agent.clone())),
        runner: Arc::new(FakeRunner::default()),
        load: Arc::new(FakeLoad::idle()),
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::at(&later)),
        ids: Arc::new(SeqIds::default()),
        inhibitor: Arc::new(vett_testkit::fakes::FakeInhibitor::default()),
        processes: Arc::new(vett_testkit::fakes::FakeProcesses::default()),
        notifier: Arc::new(vett_testkit::fakes::FakeNotifier::default()),
        state: store.clone(),
        costs: store.clone(),
        remotes: Arc::new(|_, _| unreachable!("no remotes configured")),
        releases: Arc::new(vett_testkit::fakes::FakeReleases::default()),
    };
    Fakes {
        ports,
        agent,
        forge,
    }
}

const EVERY_PAGE: [&str; 10] = [
    "dashboard:projects",
    "tasks:tasks",
    "prs:prs",
    "worktrees:worktrees",
    "builds:builds",
    "milestones:milestones",
    "milestones:items",
    "reviews:requests",
    "reviews:runs",
    "settings:settings",
];

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines, reason = "one session, start to finish")]
async fn first_party_packages_work_from_rows_to_a_posted_review() {
    // Built by cargo for this test, so `shipped` finds all of them.
    let _ = [
        env!("CARGO_BIN_EXE_vett-pkg-builds"),
        env!("CARGO_BIN_EXE_vett-pkg-dashboard"),
        env!("CARGO_BIN_EXE_vett-pkg-milestones"),
        env!("CARGO_BIN_EXE_vett-pkg-prs"),
        env!("CARGO_BIN_EXE_vett-pkg-settings"),
        env!("CARGO_BIN_EXE_vett-pkg-tasks"),
        env!("CARGO_BIN_EXE_vett-pkg-worktrees"),
    ];
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let root = std::fs::canonicalize(home.path()).unwrap();
    let repo = root.join("widget");
    std::fs::create_dir(&repo).unwrap();
    let repo = repo.display().to_string();
    let paths = Paths::from_home(&root);

    // The person's own bindings: a key of the reviews tab running another package's action,
    // and one that cannot work.
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(
        paths.config_dir.join("keymaps.ron"),
        r#"{
            "reviews:row": {
                "T": (action: "tasks:row:new_from_pr", params: {"title": "Follow up {row.pr}"}),
                "B": (action: "tasks:row:new_from_pr", params: {"title": "{row.nothing}"}),
                "N": "tasks:row:no_such_thing",
            },
        }"#,
    )
    .unwrap();

    let fakes = fakes(&repo);
    let (agent, forge) = (fakes.agent, fakes.forge);
    let ports = fakes.ports;
    let host = ExecutableHost::new(paths.clone()).with_first_party(shipped());
    let runtime = serve(ports, &paths, host).await;

    let client = vett_client::Client::new(paths.socket());
    let _: vett_api::ProjectDto = client
        .post(
            vett_api::routes::PROJECTS,
            &vett_api::RegisterProjectReq { path: repo.clone() },
        )
        .await
        .unwrap();

    // Installed, approved and running, with no `vett package` command.
    let deadline = Instant::now() + Duration::from_secs(20);
    let packages = loop {
        let packages = client.packages().await.unwrap();
        let state = |name: &str| {
            let p = packages.packages.iter().find(|p| p.name == name);
            p.unwrap_or_else(|| panic!("no {name}")).state
        };
        let names = ["reviews", "tasks", "dashboard", "settings"];
        // A busy machine may still be starting them.
        if names.map(state) == [vett_api::PackageState::Running; 4] {
            break packages;
        }
        assert!(Instant::now() < deadline, "{:?}", packages.packages);
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    // The mistake, and that the file is in the earlier spelling.
    assert_eq!(packages.diagnostics.len(), 2, "{:?}", packages.diagnostics);
    assert!(
        packages.diagnostics[0].contains("no action `row:no_such_thing`"),
        "{:?}",
        packages.diagnostics
    );
    // Recorded as each package comes up.
    let deadline = Instant::now() + Duration::from_secs(20);
    let keymaps = loop {
        let text = std::fs::read_to_string(paths.config_dir.join("keymaps.ron")).unwrap();
        if text.contains("\"page:prs:prs\"") {
            break text;
        }
        assert!(Instant::now() < deadline, "no defaults added: {text}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(keymaps.contains("Follow up {row.pr}"), "theirs kept");

    let mut ui = Ui::open(&paths, client).await;
    // Every page loads without being visited.
    let deadline = Instant::now() + Duration::from_secs(30);
    for page in EVERY_PAGE {
        let page = TabId::from(page);
        while ui.app.tab(&page.0).is_none_or(|t| t.view.loading()) {
            assert!(Instant::now() < deadline, "`{page}` did not load");
            ui.pump().await;
        }
        assert_ne!(ui.app.active(), Some(&TabId::from("reviews:requests")));
    }
    let out = ui.app.switch(&TabId::from("reviews:requests")).await;
    ui.send(out).await;

    // Rows from the package, drawn by the package.
    ui.until(&["acme/widget#7", "J runs", "Needs review 1"])
        .await;

    // Start a review, and let the agent draft it.
    ui.type_key('s').await;
    ui.until(&["Start 1 review", "[ Start ]"]).await;
    // Closed and opened again, the form has the keys again; its button is one back.
    ui.press(KeyCode::Esc).await;
    ui.press(KeyCode::Esc).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while ui.screen().await.contains("Start 1 review") {
        assert!(Instant::now() < deadline, "the wizard did not close");
        ui.pump().await;
    }
    ui.type_key('s').await;
    ui.until(&["Start 1 review", "[ Start ]"]).await;
    ui.press(KeyCode::BackTab).await;
    ui.press(KeyCode::Enter).await;
    ui.until(&["Confirm start", "review.start"]).await;
    ui.type_key('y').await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while agent.running().is_empty() {
        let screen = ui.screen().await;
        assert!(Instant::now() < deadline, "no review started\n{screen}");
        ui.pump().await;
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while ui.screen().await.contains("Start 1 review") {
        assert!(Instant::now() < deadline, "the wizard did not close");
        ui.pump().await;
    }
    agent.finish(PR7, ReviewOutcome::Drafted(draft()));
    ui.until(&["drafted"]).await;

    // Another package's action from this row, with a parameter from it.
    ui.type_key('B').await;
    ui.until(&["no `nothing`"]).await;
    ui.type_key('T').await;
    ui.until(&["Follow up", "#7"]).await;
    assert_eq!(ui.app.active(), Some(&TabId::from("tasks:tasks")));
    ui.press(KeyCode::Esc).await;
    let out = ui.app.switch(&TabId::from("reviews:requests")).await;
    ui.send(out).await;
    ui.until(&["drafted"]).await;

    // enter shows the run, P posts it after asking.
    ui.press(KeyCode::Enter).await;
    ui.until(&["Two problems found."]).await;
    assert_eq!(forge.posted().len(), 0);
    ui.type_key('P').await;
    ui.until(&["Confirm"]).await;
    assert!(forge.posted().is_empty(), "nothing posts before the answer");
    ui.type_key('y').await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while forge.posted().is_empty() {
        let screen = ui.screen().await;
        assert!(Instant::now() < deadline, "nothing posted\n{screen}");
        ui.pump().await;
    }
    assert_eq!(forge.posted().len(), 1);
    ui.until(&["posted"]).await;

    // Every tab draws without an error.
    for tab in EVERY_PAGE {
        let out = ui.app.switch(&TabId::from(tab)).await;
        ui.send(out).await;
        let deadline = Instant::now() + Duration::from_secs(30);
        let screen = loop {
            ui.pump().await;
            let screen = ui.screen().await;
            if !screen.contains("loading") || Instant::now() > deadline {
                break screen;
            }
        };
        println!("==== {tab}\n{screen}");
        assert!(!screen.contains("loading"), "{tab}\n{screen}");
        let shown = ui.app.active_tab().unwrap().shown();
        assert!(shown.is_ok(), "{tab}: {shown:?}");
    }
    drop(ui.client);
    runtime.stop().await;
}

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
      respond "$id" '"ok":{"protocol":1,"tabs":{"slow":{"title":"Slowpoke","fields":[{"key":"id","kind":"text"}],"columns":[{"key":"id"}]}}}' ;;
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
    let source = home.path().join("src");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("run.sh"), WEDGED).unwrap();
    std::fs::write(
        source.join("package.ron"),
        r#"(name: "slow", version: "1", binary: "run.sh", timeout_secs: 8)"#,
    )
    .unwrap();
    vett_host::files::scaffold(&paths).unwrap();
    vett_host::install::add(&paths, &source, None, Vec::new(), false).unwrap();
    let (_, grant, hash) = vett_host::install::pending_approval(&paths, "slow").unwrap();
    vett_host::install::approve(&paths, "slow", &hash, &grant).unwrap();

    let ports = fakes("/nowhere").ports;
    let host = ExecutableHost::new(paths.clone());
    let runtime = serve(ports, &paths, host).await;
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
    vett_host::files::scaffold(&paths).unwrap();
    let ports = fakes("/nowhere").ports;
    let host = ExecutableHost::new(paths.clone()).with_first_party(shipped());
    let runtime = serve(ports, &paths, host).await;
    let mut ui = Ui::open(&paths, vett_client::Client::new(paths.socket())).await;
    ui.until(&["Settings", "Builds", "Worktrees"]).await;
    let out = ui.app.switch(&TabId::from("settings:settings")).await;
    ui.send(out).await;
    ui.until(&["apps.editor"]).await;

    let plain = std::fs::read_to_string(paths.config_dir.join("vett.ron")).unwrap();
    let together =
        r#"[(title: "Mine", key: "u", pages: ["page:builds:builds", "page:settings:settings"])]"#;
    write_tabs(&paths, &plain, together);
    let screen = ui
        .until(&["Mine ▾", "1 Builds", "2 Settings", "apps.editor"])
        .await;
    assert!(screen.contains("switch page"), "{screen}");
    assert_eq!(
        ui.app.active(),
        Some(&TabId::from("settings:settings")),
        "stays on its page"
    );
    ui.type_key('[').await;
    assert_eq!(ui.app.active(), Some(&TabId::from("builds:builds")));

    // Half an edit saved: the tabs go on as they were.
    std::fs::write(paths.config_dir.join("vett.ron"), "(tabs: [").unwrap();
    let client = vett_client::Client::new(paths.socket());
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let now = client.packages().await.unwrap();
        if now.diagnostics.iter().any(|d| d.contains("vett.ron")) {
            let settings = now.packages.iter().find(|p| p.name == "settings").unwrap();
            assert_eq!(
                settings.tabs["settings:settings"]["parent"],
                "builds:builds"
            );
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", now.diagnostics);
        ui.pump().await;
    }
    ui.until(&["Mine ▾", "1 Builds", "2 Settings"]).await;

    write_tabs(&paths, &plain, r#"["page:settings:settings"]"#);
    ui.until(&["1 Settings"]).await;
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
            .args(["daemon", "stop"])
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
    let _stop = StopDaemon(&root);
    vett(&root, &["daemon", "--detach"]);
    let mut ui = Ui::open(&paths, vett_client::Client::new(paths.socket())).await;
    ui.until(&["Settings", "Builds"]).await;
    let out = ui.app.switch(&TabId::from("settings:settings")).await;
    ui.send(out).await;
    ui.until(&["apps.editor", "apps.browser"]).await;
    for c in "/editor".chars() {
        ui.type_key(c).await;
    }
    ui.press(KeyCode::Enter).await;
    assert!(!ui.screen().await.contains("apps.browser"));

    vett(&root, &["daemon", "stop"]);
    while ui.session.messages.recv().await.is_some() {}
    ui.app.disconnect();
    let screen = ui.until(&["offline"]).await;
    assert!(
        screen.contains("apps.editor"),
        "what it had stays: {screen}"
    );

    vett(&root, &["daemon", "--detach"]);
    ui.reconnect(&paths).await;
    let deadline = Instant::now() + Duration::from_secs(20);
    // The packages start again; the page comes back with its search.
    loop {
        let screen = ui.until(&["Settings"]).await;
        if screen.contains("apps.editor") && !screen.contains("offline") {
            assert!(!screen.contains("apps.browser"), "{screen}");
            break;
        }
        assert!(Instant::now() < deadline, "{screen}");
        ui.pump().await;
    }
    assert_eq!(ui.app.active(), Some(&TabId::from("settings:settings")));
}
