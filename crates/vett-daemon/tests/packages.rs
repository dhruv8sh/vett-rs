//! The daemon's package side end to end: a package host behind
//! [`vett_daemon::packages::PackageHost`], commands, hooks, REST, and the tab-model socket.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;
use vett_api::ScriptPackageDto;
use vett_core::event::{EventKind, NewEvent};
use vett_daemon::agent::FixedAgents;
use vett_daemon::config::Config;
use vett_daemon::packages::{HostContext, NoPackages, PackageHost, PackageRuntime, Packages};
use vett_daemon::state::{AppState, Ports};
use vett_engine::{CallOpts, Caller, Caps, Cx, ErrKind, PrimError, Source};
use vett_model::{CodeFuture, TabCode, TabDecl};
use vett_paths::Paths;
use vett_protocol::{Diagnostic, ServerMsg, TabId};
use vett_testkit::builders::repo_info;
use vett_testkit::fakes::{
    FakeBaseAdvisor, FakeDraftWriter, FakeForge, FakeInhibitor, FakeLoad, FakeRemoteRunner,
    FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};

struct H {
    home: tempfile::TempDir,
    host: Arc<FakeHost>,
    project: tempfile::TempDir,
    state: AppState,
    app: Router,
    vcs: Arc<FakeVcs>,
}

fn harness() -> H {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let vcs = Arc::new(FakeVcs::default());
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
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::default()),
        ids: Arc::new(SeqIds::default()),
        inhibitor: Arc::new(FakeInhibitor::default()),
        processes: Arc::new(vett_testkit::fakes::FakeProcesses::default()),
        notifier: Arc::new(vett_testkit::fakes::FakeNotifier::default()),
        state: store.clone(),
        costs: store,
        remotes: Arc::new(|_: &str, _: &vett_daemon::config::RemoteConfig| {
            Ok(Arc::new(FakeRemoteRunner::default())
                as Arc<dyn vett_core::ports::RemoteBuildRunner>)
        }),
        releases: Arc::new(vett_testkit::fakes::FakeReleases::default()),
    };
    let state = AppState::new(ports, Paths::from_home(home.path()), Config::default()).unwrap();
    let app = vett_daemon::app(state.clone());
    H {
        host: Arc::new(FakeHost::default()),
        home,
        project,
        state,
        app,
        vcs,
    }
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, v)
}

impl H {
    fn root(&self) -> String {
        std::fs::canonicalize(self.project.path())
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    async fn register(&self) {
        let root = self.root();
        self.vcs.add_repo(&root, repo_info(&root, Some("o/demo")));
        let (s, b) = call(
            &self.app,
            "POST",
            "/v1/projects",
            Some(json!({ "path": root })),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }

    async fn start(&self) -> Arc<PackageRuntime> {
        PackageRuntime::start(&self.state, self.host.clone()).await
    }
}

/// A host with one package: a `note` command, a hook on `task.created`, and a `cargo` tab
/// with one row. `installed` is what the next load finds.
#[derive(Default)]
struct FakeHost {
    installed: AtomicBool,
}

#[async_trait]
impl PackageHost for FakeHost {
    async fn load(&self, context: HostContext) -> Arc<dyn Packages> {
        if !self.installed.load(Ordering::SeqCst) {
            return Arc::new(NoPackages);
        }
        Arc::new(Notes(context))
    }
}

struct Notes(HostContext);

impl Notes {
    async fn write(&self, path: &str, text: Value, opts: CallOpts) -> Result<Value, PrimError> {
        let cx = Cx::new(
            self.0.services.clone(),
            self.0.journal.clone(),
            Caller::new("notes", Source::UserGlobal),
            Caps::all(),
        )
        .with_initiator(opts.initiator)
        .with_mode(opts.mode)
        .with_trace(opts.trace.unwrap_or_else(|| self.0.journal.new_trace()));
        let args = json!({ "path": path, "text": text, "create": true });
        self.0.registry.call(cx, "fs.write", args).await
    }
}

struct Manifests;

impl TabCode for Manifests {
    fn source(&self, _opts: CallOpts) -> CodeFuture<'_> {
        Box::pin(async { Ok(json!([{ "id": "Cargo.toml" }])) })
    }

    fn action<'a>(&'a self, _name: &'a str, _input: Value, _opts: CallOpts) -> CodeFuture<'a> {
        Box::pin(async { Ok(Value::Null) })
    }
}

#[async_trait]
impl Packages for Notes {
    fn list(&self) -> Vec<ScriptPackageDto> {
        vec![ScriptPackageDto {
            name: "notes".into(),
            version: "1.0.0".into(),
            layer: "user".into(),
            location: "notes".into(),
            declared: Vec::new(),
            granted: Vec::new(),
            tabs: vec!["cargo".into()],
            commands: vec!["note".into()],
            views: Vec::new(),
        }]
    }

    fn tabs(&self) -> Vec<TabDecl> {
        vec![TabDecl {
            name: "cargo".into(),
            package: "notes".into(),
            spec: json!({
                "title": "Cargo",
                "fields": [{ "key": "id", "kind": "text" }],
                "columns": [{ "key": "id" }],
                "refresh_on": ["project.*"],
            }),
            code: Arc::new(Manifests),
        }]
    }

    fn tab_order(&self) -> Option<Vec<String>> {
        None
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        Vec::new()
    }

    async fn run_command(
        &self,
        name: &str,
        args: Value,
        opts: CallOpts,
    ) -> Result<Value, PrimError> {
        if name != "note" {
            return Err(PrimError::new(ErrKind::NotFound, "no such command"));
        }
        self.write("note.txt", args["text"].clone(), opts).await
    }

    async fn on_event(&self, kind: &str, _payload: Value) {
        if kind == "task.created" {
            let _ = self
                .write("hooked.txt", json!(kind), CallOpts::default())
                .await;
        }
    }
}

async fn eventually<F: Fn() -> bool>(what: &str, f: F) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn no_packages_means_no_tabs_and_no_commands() {
    let h = harness();
    let rt = PackageRuntime::start(&h.state, Arc::new(NoPackages)).await;
    assert_eq!(rt.loaded().models.catalogue().tabs, []);
    assert_eq!(rt.diagnostics(), []);
    let (s, b) = call(&h.app, "GET", "/v1/scripts", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["packages"], json!([]));
    let (s, b) = call(
        &h.app,
        "POST",
        "/v1/scripts/run",
        Some(json!({"command": "note"})),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn commands_preview_then_run_and_are_journaled() {
    let h = harness();
    h.register().await;
    h.host.installed.store(true, Ordering::SeqCst);
    let _rt = h.start().await;
    let note = h.project.path().join("note.txt");
    let (s, b) = call(
        &h.app,
        "POST",
        "/v1/scripts/run",
        Some(json!({"command": "note", "args": {"text": "hi"}, "dry_run": true})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["outcome"], "preview");
    assert_eq!(b["effects"][0]["primitive"], "fs.write");
    assert!(!note.exists(), "a preview wrote the file");
    // A write is not destructive: it runs at once.
    let (s, b) = call(
        &h.app,
        "POST",
        "/v1/scripts/run",
        Some(json!({"command": "note", "args": {"text": "hi"}})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["outcome"], "done");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "hi");
    let (_, j) = call(&h.app, "GET", "/v1/journal", None).await;
    let modes: Vec<&str> = j
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["primitive"] == "fs.write")
        .map(|e| e["mode"].as_str().unwrap())
        .collect();
    assert!(modes.contains(&"dry_run") && modes.contains(&"live"), "{j}");
    let (s, b) = call(
        &h.app,
        "POST",
        "/v1/scripts/run",
        Some(json!({"command": "nope"})),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn daemon_events_run_hooks() {
    let h = harness();
    h.register().await;
    h.host.installed.store(true, Ordering::SeqCst);
    let _rt = h.start().await;
    h.state
        .events
        .emit(NewEvent {
            kind: EventKind::TaskCreated,
            project: None,
            payload: json!({}),
        })
        .await
        .unwrap();
    let f = h.project.path().join("hooked.txt");
    eventually("the hook to write", || f.exists()).await;
    assert_eq!(std::fs::read_to_string(f).unwrap(), "task.created");
}

#[tokio::test]
async fn reload_picks_up_new_packages() {
    let h = harness();
    let rt = h.start().await;
    let before = rt.loaded().generation;
    h.host.installed.store(true, Ordering::SeqCst);
    let (s, b) = call(&h.app, "POST", "/v1/scripts/reload", None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["generation"], before + 1);
    assert_eq!(b["packages"][0]["name"], "notes");
    assert_ne!(rt.loaded().models.catalogue().tabs, []);
}

#[tokio::test]
async fn a_reload_keeps_the_rows_on_screen() {
    let h = harness();
    h.host.installed.store(true, Ordering::SeqCst);
    let rt = h.start().await;
    let models = rt.loaded().models.clone();
    let id = models.catalogue().tabs[0].id.clone();
    models.refresh(&id).await.unwrap();
    let before = models.snapshot(&id).unwrap();
    assert!(before.rev > 0);
    rt.reload().await;
    let after = rt.loaded().models.snapshot(&id).unwrap();
    assert!(after.rev >= before.rev, "{after:?}");
    assert_eq!(after.rows, before.rows);
}

async fn line(r: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> ServerMsg {
    let mut s = String::new();
    tokio::time::timeout(Duration::from_secs(5), r.read_line(&mut s))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("{e}: {s}"))
}

#[tokio::test]
async fn model_socket_speaks_the_protocol() {
    let h = harness();
    h.host.installed.store(true, Ordering::SeqCst);
    let sc = h.start().await;
    let sock = h.home.path().join("m.sock");
    let l = vett_daemon::models_server::bind(&sock).unwrap();
    tokio::spawn(vett_daemon::models_server::serve(
        l,
        sc,
        h.state.shutdown.subscribe(),
    ));
    let s = tokio::net::UnixStream::connect(&sock).await.unwrap();
    let (rd, mut wr) = s.into_split();
    let mut rd = BufReader::new(rd);
    // Before hello.
    wr.write_all(b"{\"type\":\"ping\",\"nonce\":1}\n")
        .await
        .unwrap();
    assert!(
        matches!(line(&mut rd).await, ServerMsg::Error(e) if e.code == vett_protocol::ErrorCode::HandshakeRequired)
    );
    wr.write_all(
        b"{\"type\":\"hello\",\"version\":1,\"client\":{\"surface\":\"tui\",\"version\":\"t\"}}\n",
    )
    .await
    .unwrap();
    assert!(matches!(line(&mut rd).await, ServerMsg::Welcome(_)));
    assert!(
        matches!(line(&mut rd).await, ServerMsg::Catalogue(c) if c.tabs.iter().any(|t| t.id.0 == "cargo"))
    );
    assert!(matches!(line(&mut rd).await, ServerMsg::Diagnostics { .. }));
    wr.write_all(b"not json\n").await.unwrap();
    assert!(
        matches!(line(&mut rd).await, ServerMsg::Error(e) if e.code == vett_protocol::ErrorCode::BadRequest)
    );
    wr.write_all(b"{\"type\":\"subscribe\",\"tab\":\"carg\"}\n")
        .await
        .unwrap();
    assert!(
        matches!(line(&mut rd).await, ServerMsg::Error(e) if e.message.contains("did you mean `cargo`"))
    );
    wr.write_all(b"{\"type\":\"subscribe\",\"tab\":\"cargo\"}\n")
        .await
        .unwrap();
    assert!(matches!(line(&mut rd).await, ServerMsg::Snapshot(s) if s.tab.0 == "cargo"));
    wr.write_all(b"{\"type\":\"ping\",\"nonce\":7}\n")
        .await
        .unwrap();
    // Deltas from the initial refresh may come first.
    loop {
        match line(&mut rd).await {
            ServerMsg::Pong { nonce } => {
                assert_eq!(nonce, 7);
                break;
            }
            ServerMsg::Delta(_) | ServerMsg::Event { .. } => {}
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn the_client_library_talks_to_the_server() {
    let h = harness();
    h.host.installed.store(true, Ordering::SeqCst);
    h.register().await;
    let sc = h.start().await;
    let sock = h.home.path().join("c.sock");
    let l = vett_daemon::models_server::bind(&sock).unwrap();
    tokio::spawn(vett_daemon::models_server::serve(
        l,
        sc,
        h.state.shutdown.subscribe(),
    ));
    let mut s = vett_client::models::connect(
        &sock,
        vett_protocol::ClientInfo {
            surface: vett_protocol::Surface::Gui,
            version: "t".into(),
        },
    )
    .await
    .unwrap();
    assert!(s.catalogue.tabs.iter().any(|t| t.id.0 == "cargo"));
    s.sender.subscribe(TabId("cargo".into())).await.unwrap();
    // The snapshot, then deltas until the manifest shows (the first refresh is async).
    let mut snap = None;
    while snap
        .as_ref()
        .is_none_or(|s: &vett_protocol::ModelSnapshot| s.rows.is_empty())
    {
        match tokio::time::timeout(Duration::from_secs(5), s.messages.recv())
            .await
            .unwrap()
            .unwrap()
        {
            ServerMsg::Snapshot(x) => snap = Some(x),
            ServerMsg::Delta(d) => snap.as_mut().unwrap().apply(&d).unwrap(),
            _ => {}
        }
    }
    assert_eq!(snap.unwrap().rows.len(), 1);
}

/// What an earlier session left is not listed as if it were current: a page is loading until
/// it was fetched for this session. After that its rows stay while it is fetched again.
#[tokio::test]
async fn a_page_is_loading_until_it_was_fetched_for_this_session() {
    let h = harness();
    h.host.installed.store(true, Ordering::SeqCst);
    let rt = h.start().await;
    let cargo = TabId("cargo".into());
    let models = rt.loaded().models.clone();
    models.refresh(&cargo).await.unwrap();
    let old = models.snapshot(&cargo).unwrap();
    assert_eq!((old.rev, old.rows.len()), (1, 1));

    let sock = h.home.path().join("l.sock");
    let l = vett_daemon::models_server::bind(&sock).unwrap();
    tokio::spawn(vett_daemon::models_server::serve(
        l,
        rt.clone(),
        h.state.shutdown.subscribe(),
    ));
    let info = vett_protocol::ClientInfo {
        surface: vett_protocol::Surface::Gui,
        version: "t".into(),
    };
    let mut s = vett_client::models::connect(&sock, info).await.unwrap();
    s.sender.subscribe(cargo.clone()).await.unwrap();

    let first = next_snapshot(&mut s).await;
    assert_eq!((first.rev, first.total, first.rows.len()), (0, 0, 0));
    assert_eq!(first.columns, old.columns);
    let fetched = next_snapshot(&mut s).await;
    assert_eq!((fetched.rev, fetched.rows.len()), (2, 1));

    s.sender.unsubscribe(cargo.clone()).await.unwrap();
    s.sender.subscribe(cargo.clone()).await.unwrap();
    let again = next_snapshot(&mut s).await;
    assert_eq!(again.rows.len(), 1, "coming back to a page");

    rt.reload().await;
    let reloaded = next_snapshot(&mut s).await;
    assert_eq!(reloaded.rows.len(), 1, "a reload of the packages");
}

async fn next_snapshot(s: &mut vett_client::models::ModelSession) -> vett_protocol::ModelSnapshot {
    let next = async {
        loop {
            if let ServerMsg::Snapshot(x) = s.messages.recv().await.expect("an open session") {
                return x;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), next)
        .await
        .expect("a snapshot")
}

/// Tabs nobody watches are not refreshed (their sources may call GitHub); subscribing
/// refreshes them.
#[tokio::test]
async fn only_watched_tabs_refresh() {
    let h = harness();
    h.host.installed.store(true, Ordering::SeqCst);
    h.register().await;
    let sc = h.start().await;
    let cargo = TabId("cargo".into());
    sc.schedule(cargo.clone());
    h.state
        .events
        .emit(NewEvent {
            kind: EventKind::ProjectRemoved,
            project: None,
            payload: json!({}),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let models = sc.loaded().models.clone();
    assert_eq!(
        models.snapshot(&cargo).unwrap().rev,
        0,
        "an unwatched tab refreshed"
    );
    let (_snap, _rx) = models.subscribe(&cargo).unwrap();
    sc.schedule(cargo.clone());
    eventually("the watched tab to refresh", || {
        models.snapshot(&cargo).unwrap().rev > 0
    })
    .await;
}
