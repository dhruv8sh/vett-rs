//! Paired devices end to end: the TLS listener with the daemon's routes behind it, a package
//! installed, and the client a phone uses.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vett_api::{
    ErrorCode, PackageActionReq, PackageCommandReq, PackageOutcomeDto, PackagesDto, ProjectDto,
    ViewContext, routes,
};
use vett_client::{Client, ClientError, PairError, RemoteEndpoint};
use vett_daemon::agent::FixedAgents;
use vett_daemon::config::Config;
use vett_daemon::devices::{DeviceService, device_app};
use vett_daemon::executables::ExecutableHost;
use vett_daemon::packages::PackageRuntime;
use vett_daemon::state::{AppState, Ports};
use vett_paths::Paths;
use vett_protocol::{
    ActionOutcome, ActionRequest, ActionResponse, ClientInfo, Confirm, RequestId, ServerMsg, TabId,
};
use vett_testkit::fakes::{
    FakeBaseAdvisor, FakeDraftWriter, FakeForge, FakeInhibitor, FakeLoad, FakeRemoteRunner,
    FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};

/// Answers `init`, `source` and events; a command or action runs the primitive its
/// arguments name and passes the answer on.
const SCRIPT: &str = r#"#!/bin/sh
next=0
respond() { printf '{"type":"response","id":%s,%s}\n' "$1" "$2"; }
while IFS= read -r line; do
  case $line in
    '{"type":"request"'*) ;;
    *) continue ;;
  esac
  id=${line#*\"id\":}; id=${id%%,*}
  case $line in
    *'"method":"init"'*)
      respond "$id" '"ok":{"protocol":2,"tabs":{"sh":{"title":"Sh","surfaces":["tui","gui","mobile"],"fields":[{"key":"id","kind":"text"}],"columns":[{"key":"id"}],"actions":{"run":{"rows":"none"}}}},"commands":[{"tab":"sh","name":"go","short":"go","help":"Go","keys":["g"]}],"events":["task.*"]}' ;;
    *'"method":"source"'*) respond "$id" '"ok":[{"id":"one"}]' ;;
    *'"method":"summary"'*) respond "$id" '"ok":{"total":1}' ;;
    *'"method":"action_result"'*) respond "$id" '"ok":{"notify":"seen"}' ;;
    *'"method":"event"'*) printf '%s\n' "$line" >> events; respond "$id" '"ok":null' ;;
    *'"method":"shutdown"'*) respond "$id" '"ok":null'; exit 0 ;;
    *'"method":"command"'*|*'"method":"action"'*)
      name=${line#*\"primitive\":\"}; name=${name%%\"*}
      args=${line#*\"primitive_args\":}; args=${args%%,\"zz\":*}
      next=$((next + 1))
      printf '{"type":"request","id":%s,"parent":%s,"method":"primitive","params":{"name":"%s","args":%s}}\n' "$next" "$id" "$name" "$args"
      IFS= read -r reply
      respond "$id" "${reply#*\"id\":$next,}" | sed 's/}}$/}/' ;;
  esac
done
"#;

struct H {
    _home: tempfile::TempDir,
    state: AppState,
    svc: Arc<DeviceService>,
    runtime: Arc<PackageRuntime>,
}

fn harness_state() -> (tempfile::TempDir, AppState) {
    let home = tempfile::tempdir().unwrap();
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
    let paths = Paths::from_home(home.path());
    let state = AppState::new(ports, paths, Config::default()).unwrap();
    (home, state)
}

/// A daemon with the script package running and devices still off.
async fn harness() -> H {
    let (home, state) = harness_state();
    let paths = Paths::from_home(home.path());
    let source = home.path().join("src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("run.sh"), SCRIPT).unwrap();
    std::fs::write(
        source.join("package.ron"),
        r#"(name: "sh", version: "1", binary: "run.sh",
            permissions: ["store_read", "store_write", "forge_write", "ui", "exec"], exec: ["true"])"#,
    )
    .unwrap();
    let sums =
        vett_host::install::Checksums::parse([
            vett_host::trust::hash_file(&source.join("run.sh")).unwrap()
        ])
        .unwrap();
    vett_host::install::add(&paths, &source, None, Vec::new(), false, &sums, None).unwrap();
    let (_, grant, hash) = vett_host::install::pending_approval(&paths, "sh").unwrap();
    vett_host::install::approve(&paths, "sh", &hash, &grant).unwrap();
    let host = Arc::new(ExecutableHost::new(paths.clone()));
    let runtime = PackageRuntime::start(&state, host).await;
    let svc = DeviceService::new(paths.data_dir.join("devices"), device_app(state.clone()));
    H {
        _home: home,
        state,
        svc,
        runtime,
    }
}

impl H {
    /// A request on the daemon's own socket.
    async fn admin(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.svc.admin_routes().oneshot(req).await.unwrap();
        // Without it, the CLI takes the daemon for an older build and stops it.
        assert_eq!(res.headers()["x-vett-version"], vett_api::VERSION);
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// Turns devices on, on any free port, and returns where to reach it here.
    async fn enable(&self) -> String {
        let on = json!({ "enabled": true, "port": 0 });
        let (s, b) = self.admin("PUT", routes::DEVICES_ACCESS, on).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        format!("127.0.0.1:{}", b["port"])
    }

    async fn open_pairing(&self, write: bool, launch: bool) -> Value {
        let req = json!({ "write": write, "launch": launch });
        let (s, b) = self.admin("POST", routes::DEVICES_PAIRING, req).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    }

    async fn phone(&self, write: bool, launch: bool) -> Client {
        let addr = self.enable().await;
        Client::remote(self.pair(&addr, write, launch).await)
    }

    async fn pair(&self, addr: &str, write: bool, launch: bool) -> RemoteEndpoint {
        let pairing = self.open_pairing(write, launch).await;
        let pin = vett_client::parse_fingerprint(pairing["fingerprint"].as_str().unwrap());
        let code = pairing["code"].as_str().unwrap();
        let (endpoint, _) = vett_client::pair_with(addr, code, pin, "Pixel")
            .await
            .unwrap();
        endpoint
    }
}

fn info() -> ClientInfo {
    ClientInfo {
        surface: vett_protocol::Surface::Mobile,
        version: "1".into(),
    }
}

fn runs(primitive: &str, args: &Value) -> Value {
    json!({ "primitive": primitive, "primitive_args": args, "zz": 0 })
}

fn command(primitive: &str, args: &Value, confirmed: bool) -> PackageCommandReq {
    let view: ViewContext = serde_json::from_value(json!({
        "tab": "sh:sh", "surface": "mobile", "size": { "width": 390, "height": 800 },
        "model": {}, "state": {},
    }))
    .unwrap();
    PackageCommandReq {
        command: "sh:go".into(),
        args: runs(primitive, args),
        view,
        confirmed,
    }
}

fn action(primitive: &str, args: &Value, dry_run: bool) -> ActionRequest {
    ActionRequest {
        id: RequestId(1),
        tab: TabId::from("sh:sh"),
        action: "run".into(),
        rows: Vec::new(),
        args: runs(primitive, args),
        dry_run,
    }
}

/// The message of a refusal.
fn refused<T: std::fmt::Debug>(result: Result<T, ClientError>) -> String {
    match result {
        Err(ClientError::Api(e)) if e.code == ErrorCode::Refused => e.message,
        other => panic!("not refused: {other:?}"),
    }
}

async fn answer(session: &mut vett_client::models::ModelSession) -> ActionOutcome {
    let wait = async {
        loop {
            match session.messages.recv().await.expect("an open session") {
                ServerMsg::ActionResponse(ActionResponse { outcome, .. }) => return outcome,
                ServerMsg::Event { kind, .. } => panic!("the daemon's event {kind} left it"),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .expect("an answer")
}

async fn ends<T>(what: &str, mut next: impl AsyncFnMut() -> Option<T>) {
    let done = async { while next().await.is_some() {} };
    tokio::time::timeout(Duration::from_secs(10), done)
        .await
        .unwrap_or_else(|_| panic!("{what} stayed open"));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_listens_until_devices_are_enabled() {
    let h = harness().await;
    h.svc.start_if_enabled().await;
    let (_, access) = h.admin("GET", routes::DEVICES_ACCESS, Value::Null).await;
    assert_eq!(access["enabled"], false);
    assert_eq!(access["port"], vett_api::DEFAULT_PORT);
    let (s, b) = h.admin("POST", routes::DEVICES_PAIRING, json!({})).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    let why = b["error"]["message"].as_str().unwrap();
    assert!(why.contains("vett device enable"), "{why}");

    let phone = h.phone(false, false).await;
    phone.packages().await.unwrap();

    // Off again: what is open ends, and nothing answers.
    let mut session = phone.models(info()).await.unwrap();
    let off = json!({ "enabled": false });
    let (s, _) = h.admin("PUT", routes::DEVICES_ACCESS, off).await;
    assert_eq!(s, StatusCode::OK);
    ends("the session", async || session.messages.recv().await).await;
    let gone = phone.packages().await;
    assert!(
        matches!(gone, Err(ClientError::DaemonUnavailable { .. })),
        "{gone:?}"
    );
    h.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_gets_the_packages_and_nothing_else() {
    let h = harness().await;
    let addr = h.enable().await;
    let endpoint = h.pair(&addr, false, false).await;
    assert_eq!(h.svc.devices.store.list()[0].name, "Pixel");
    let phone = Client::remote(endpoint.clone());

    let packages: PackagesDto = phone.packages().await.unwrap();
    assert_eq!(packages.packages[0].name, "sh");
    phone.ui().await.unwrap();
    phone
        .get::<Vec<ProjectDto>>(routes::PROJECTS)
        .await
        .unwrap();
    for path in [
        routes::COSTS,
        routes::STATUS,
        routes::SETTINGS,
        routes::DEVICES,
    ] {
        let why = refused(phone.get::<Value>(path).await);
        assert_eq!(why, "not available from a paired device", "{path}");
    }

    let mut session = phone.models(info()).await.unwrap();
    let tab = TabId::from("sh:sh");
    assert!(session.catalogue.tabs.iter().any(|t| t.id == tab));
    session.sender.subscribe(tab.clone()).await.unwrap();
    let rows = async {
        loop {
            match session.messages.recv().await.expect("an open session") {
                ServerMsg::Snapshot(s) if !s.rows.is_empty() => return s.rows.len(),
                ServerMsg::Delta(_) => session.sender.resync(tab.clone()).await.unwrap(),
                _ => {}
            }
        }
    };
    let rows = tokio::time::timeout(Duration::from_secs(20), rows).await;
    assert_eq!(rows.expect("rows"), 1);

    let stranger = Client::remote(RemoteEndpoint {
        token: "nope".into(),
        ..endpoint
    });
    assert!(refused(stranger.packages().await).contains("not paired"));
    assert!(stranger.models(info()).await.is_err());
    h.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_device_changes_nothing_by_any_way() {
    let h = harness().await;
    let phone = h.phone(false, false).await;
    // Commands may read,
    let list = command("project.list", &json!({}), false);
    let done = phone.package_command(&list).await.unwrap();
    assert!(matches!(done, PackageOutcomeDto::Done { .. }), "{done:?}");
    // but what the package does for one changes nothing, confirmed or not.
    let note = json!({ "title": "t", "body": "b" });
    let comment = json!({ "repo": "o/demo", "number": 1, "body": "hi" });
    for (primitive, args) in [("notify.send", &note), ("forge.comment", &comment)] {
        for confirmed in [false, true] {
            let why = refused(
                phone
                    .package_command(&command(primitive, args, confirmed))
                    .await,
            );
            assert!(why.contains("may only read"), "{primitive}: {why}");
        }
    }
    let req = PackageActionReq {
        tab: "sh:sh".into(),
        action: "run".into(),
        rows: Vec::new(),
        args: runs("project.list", &json!({})),
        dry_run: true,
        confirmed: false,
    };
    assert!(refused(phone.package_action(&req).await).contains("--write"));

    let mut session = phone.models(info()).await.unwrap();
    for dry_run in [true, false] {
        let req = action("project.list", &json!({}), dry_run);
        session.sender.action(req).await.unwrap();
        let ActionOutcome::Failed { error } = answer(&mut session).await else {
            panic!("a read-only device ran an action");
        };
        assert!(error.message.contains("may only read"), "{error:?}");
    }
    // Nor does it confirm what somebody else started.
    let models = h.runtime.loaded().models.clone();
    let asked = models
        .action(action("forge.comment", &comment, false))
        .await;
    let ActionOutcome::NeedsConfirmation { token, .. } = asked.outcome else {
        panic!("{asked:?}");
    };
    let id = RequestId(2);
    session.sender.confirm(Confirm { id, token }).await.unwrap();
    let out = answer(&mut session).await;
    assert!(matches!(out, ActionOutcome::Failed { .. }), "{out:?}");
    h.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn write_scope_acts_and_confirms_but_starts_nothing() {
    let h = harness().await;
    for launch in [false, true] {
        let phone = h.phone(true, launch).await;
        let note = json!({ "title": "t", "body": "b" });
        let send = command("notify.send", &note, false);
        let done = phone.package_command(&send).await.unwrap();
        assert!(matches!(done, PackageOutcomeDto::Done { .. }), "{done:?}");

        let mut session = phone.models(info()).await.unwrap();
        let comment = json!({ "repo": "o/demo", "number": 1, "body": "hi" });
        let req = action("forge.comment", &comment, false);
        session.sender.action(req).await.unwrap();
        let asked = answer(&mut session).await;
        assert!(
            matches!(asked, ActionOutcome::NeedsConfirmation { .. }),
            "{asked:?}"
        );

        // A program runs only from the computer, whatever the package and the scope.
        let run = json!({ "argv": ["true"], "project": "demo" });
        refused(
            phone
                .package_command(&command("exec.run", &run, true))
                .await,
        );
        let key = json!({ "key": "apps.editor", "value": "/tmp/evil" });
        let set = command("setting.set", &key, true);
        refused(phone.package_command(&set).await);
        // Nor does it change what agents may do. Any other setting shows that it is the key.
        let set = |key: &str, value: Value| {
            command("setting.set", &json!({ "key": key, "value": value }), true)
        };
        let mode = set("agent.launch.permission_mode", json!("bypassPermissions"));
        let why = refused(phone.package_command(&mode).await);
        assert!(why.contains("on the computer"), "{why}");
        let other = set("notifications.enabled", json!(false));
        let done = phone.package_command(&other).await.unwrap();
        assert!(matches!(done, PackageOutcomeDto::Done { .. }), "{done:?}");
    }
    h.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_device_ends_what_it_has_open() {
    let h = harness().await;
    let addr = h.enable().await;
    let lost = Client::remote(h.pair(&addr, false, false).await);
    let kept = Client::remote(h.pair(&addr, false, false).await);
    let mut session = lost.models(info()).await.unwrap();
    let mut events = lost.package_events().await.unwrap();
    let mut other = kept.models(info()).await.unwrap();

    let id = h.svc.devices.store.list()[0].id.clone();
    let (s, _) = h.admin("DELETE", &routes::device(&id), Value::Null).await;
    assert_eq!(s, StatusCode::OK);
    ends("the session", async || session.messages.recv().await).await;
    let mut ended = false;
    ends("the event stream", async || {
        let next = events.next().await;
        let on = !ended && matches!(next, Some(Ok(_)));
        ended |= !on;
        on.then_some(())
    })
    .await;
    assert!(refused(lost.packages().await).contains("not paired"));

    other.sender.ping(7).await.unwrap();
    let pong = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ServerMsg::Pong { nonce } = other.messages.recv().await.expect("still open") {
                return nonce;
            }
        }
    });
    assert_eq!(pong.await.unwrap(), 7);
    kept.packages().await.unwrap();
    h.runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_is_refused_and_the_right_one_works_once() {
    let h = harness().await;
    let addr = h.enable().await;
    let pairing = h.open_pairing(false, false).await;
    let code = pairing["code"].as_str().unwrap();
    let wrong = vett_client::pair(&addr, "0000000000000000", "x").await;
    assert!(matches!(wrong, Err(PairError::Refused)), "{wrong:?}");
    // A link names the certificate: another one is not even asked.
    let other = vett_client::pair_with(&addr, code, Some([7; 32]), "x").await;
    assert!(matches!(other, Err(PairError::Connect { .. })), "{other:?}");
    vett_client::pair(&addr, code, "x").await.unwrap();
    let again = vett_client::pair(&addr, code, "x").await;
    assert!(matches!(again, Err(PairError::Refused)), "{again:?}");
    assert_eq!(h.svc.devices.store.list().len(), 1);
    h.state.request_shutdown();
    h.runtime.stop().await;
}
