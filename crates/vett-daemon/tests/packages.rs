//! Package executables end to end in the daemon: the frontend routes, primitives under the
//! approved capabilities, confirmation, events. The package is a shell script, so this
//! also holds the protocol to what a program not built on the SDK would speak.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vett_core::event::{EventKind, NewEvent};
use vett_daemon::agent::FixedAgents;
use vett_daemon::config::Config;
use vett_daemon::state::{AppState, Ports};
use vett_paths::Paths;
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
      respond "$id" '"ok":{"protocol":1,"tabs":{"sh":{"title":"Sh"}},"commands":[{"tab":"sh","name":"go","short":"go","help":"Go","keys":["g"]}],"events":["task.*"]}' ;;
    *'"method":"source"'*) respond "$id" '"ok":[{"n":1}]' ;;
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
    home: tempfile::TempDir,
    state: AppState,
    app: Router,
}

fn harness() -> H {
    let home = tempfile::tempdir().unwrap();
    let store = Arc::new(MemStore::default());
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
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
    let app = vett_daemon::app(state.clone());
    H { home, state, app }
}

impl H {
    fn paths(&self) -> Paths {
        Paths::from_home(self.home.path())
    }

    /// Installs and approves the script package with `permissions`.
    fn install(&self, permissions: &str) {
        let source = self.home.path().join("src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("run.sh"), SCRIPT).unwrap();
        std::fs::write(
            source.join("package.ron"),
            format!(
                "(name: \"sh\", version: \"1\", binary: \"run.sh\", permissions: {permissions})"
            ),
        )
        .unwrap();
        vett_host::install::add(&self.paths(), &source, None, Vec::new(), false).unwrap();
        let (_, caps, hash) = vett_host::install::pending_approval(&self.paths(), "sh").unwrap();
        vett_host::install::approve(&self.paths(), "sh", &hash, caps).unwrap();
    }

    async fn start(&self) {
        let p = vett_daemon::packages::start(&self.state).await.unwrap();
        p.host.settle(Duration::from_secs(20)).await;
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(if body.is_null() {
                String::new()
            } else {
                body.to_string()
            }))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
        (status, v)
    }

    async fn action(
        &self,
        primitive: &str,
        args: Value,
        dry_run: bool,
        confirmed: bool,
    ) -> (StatusCode, Value) {
        let body = json!({
            "tab": "sh",
            "action": "run",
            "args": { "primitive": primitive, "primitive_args": args, "zz": 0 },
            "dry_run": dry_run,
            "confirmed": confirmed,
        });
        self.call("POST", "/v1/packages/action", body).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn frontends_reach_packages_through_the_daemon() {
    let h = harness();
    h.install("[\"store_read\", \"forge_write\"]");
    h.start().await;

    let (s, b) = h.call("GET", "/v1/packages", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let p = &b["packages"][0];
    assert_eq!(p["state"], "running", "{b}");
    assert_eq!(p["tabs"]["sh"]["title"], "Sh");
    assert_eq!(p["commands"][0]["keys"], json!(["g"]));

    let (s, b) = h
        .call("POST", "/v1/packages/source", json!({ "tab": "sh" }))
        .await;
    assert_eq!((s, &b), (StatusCode::OK, &json!([{ "n": 1 }])));

    // A granted primitive runs.
    let (s, b) = h.action("project.list", json!({}), false, false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["outcome"], "done");
    assert_eq!(b["result"], json!([]));

    // One whose capability was not approved is refused.
    let (s, b) = h
        .action(
            "notify.send",
            json!({ "title": "t", "body": "b" }),
            false,
            false,
        )
        .await;
    assert_eq!(
        (s, &b["error"]["code"]),
        (StatusCode::CONFLICT, &json!("refused")),
        "{b}"
    );
    assert!(
        b["error"]["message"].as_str().unwrap().contains("ui"),
        "{b}"
    );

    // A destructive one asks first, previews on a dry run, and runs once confirmed.
    let comment = json!({ "repo": "o/demo", "number": 1, "body": "hi" });
    let (s, b) = h
        .action("forge.comment", comment.clone(), false, false)
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["outcome"], "needs_confirmation", "{b}");
    assert_eq!(b["effects"][0]["primitive"], "forge.comment");
    assert_eq!(b["effects"][0]["preview"]["would_call"], "forge.comment");
    let (s, b) = h
        .action("forge.comment", comment.clone(), true, false)
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["outcome"], "done", "{b}");
    assert_eq!(b["result"]["dry_run"], true);
    let (_, b) = h.action("forge.comment", comment, false, true).await;
    assert_ne!(b["outcome"], "needs_confirmation", "{b}");

    let (s, b) = h.call("GET", "/v1/ui", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["global"]["help"], json!(["?"]));

    // Events reach subscribers.
    h.state
        .events
        .emit(NewEvent {
            kind: EventKind::TaskCreated,
            project: None,
            payload: json!({ "slug": "x" }),
        })
        .await
        .unwrap();
    let log = h.paths().packages_dir().join("sh/events");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !std::fs::read_to_string(&log).is_ok_and(|s| s.contains("task.created")) {
        assert!(Instant::now() < deadline, "no event");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (s, b) = h.call("POST", "/v1/packages/reload", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    h.state.packages.get().unwrap().host.shutdown().await;
}
