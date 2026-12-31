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
use vett_core::event::{Event, EventKind, NewEvent};
use vett_daemon::agent::FixedAgents;
use vett_daemon::config::Config;
use vett_daemon::executables::ExecutableHost;
use vett_daemon::packages::PackageRuntime;
use vett_daemon::state::{AppState, Ports};
use vett_host::install::Checksums;
use vett_paths::Paths;
use vett_protocol::{
    ActionOutcome, ActionRequest, Catalogue, ClientInfo, Confirm, RequestId, ServerMsg, Surface,
    TabId,
};
use vett_testkit::builders::repo_info;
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
      respond "$id" '"ok":{"protocol":2,"tabs":{"sh":{"title":"Sh","fields":[{"key":"id","kind":"text"}],"columns":[{"key":"id"}],"actions":{"run":{"rows":"none"}}}},"commands":[{"tab":"sh","name":"go","short":"go","help":"Go","keys":["g"]}],"events":["task.*"]}' ;;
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
    home: tempfile::TempDir,
    state: AppState,
    app: Router,
    vcs: Arc<FakeVcs>,
}

fn harness() -> H {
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
    let app = vett_daemon::app(state.clone());
    H {
        home,
        state,
        app,
        vcs,
    }
}

fn sums(files: &[std::path::PathBuf]) -> Checksums {
    let of = |f: &std::path::PathBuf| vett_host::trust::hash_file(f).unwrap();
    Checksums::parse(files.iter().map(of)).unwrap()
}

impl H {
    fn paths(&self) -> Paths {
        Paths::from_home(self.home.path())
    }

    /// Installs and approves the script package with `permissions`.
    fn install(&self, permissions: &str, exec: &str) {
        self.add("sh", SCRIPT, permissions, exec);
        self.approve("sh");
    }

    /// Installs `script` as the package `name`.
    fn add(&self, name: &str, script: &str, permissions: &str, exec: &str) {
        let source = self.home.path().join("src").join(name);
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("run.sh"), script).unwrap();
        std::fs::write(
            source.join("package.ron"),
            format!(
                "(name: \"{name}\", version: \"1\", binary: \"run.sh\", permissions: {permissions}, exec: {exec})"
            ),
        )
        .unwrap();
        let sums = sums(&[source.join("run.sh")]);
        vett_host::install::add(&self.paths(), &source, None, Vec::new(), false, &sums, None)
            .unwrap();
    }

    /// Confirms the program that is there now and approves it.
    fn approve(&self, name: &str) {
        let program = self.paths().packages_dir().join(name).join("run.sh");
        vett_host::install::confirm(&self.paths(), name, &sums(&[program])).unwrap();
        let (_, grant, hash) = vett_host::install::pending_approval(&self.paths(), name).unwrap();
        vett_host::install::approve(&self.paths(), name, &hash, &grant).unwrap();
    }

    async fn start(&self) -> Arc<PackageRuntime> {
        let host = Arc::new(ExecutableHost::new(self.paths()));
        PackageRuntime::start(&self.state, host).await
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
            "tab": "sh:sh",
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
    h.install("[\"store_read\", \"forge_write\", \"exec\"]", "[\"true\"]");
    let runtime = h.start().await;

    let (s, b) = h.call("GET", "/v1/packages", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let p = &b["packages"][0];
    assert_eq!(p["state"], "running", "{b}");
    assert_eq!(p["tabs"]["sh:sh"]["title"], "Sh");
    assert_eq!(p["commands"][0]["keys"], json!(["g"]));

    let (s, b) = h
        .call("POST", "/v1/packages/source", json!({ "tab": "sh:sh" }))
        .await;
    assert_eq!((s, &b), (StatusCode::OK, &json!([{ "id": "one" }])));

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

    // Only the programs the person approved may run.
    let (s, b) = h
        .action("exec.run", json!({ "argv": ["rm"] }), false, false)
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(
        b["error"]["message"]
            .as_str()
            .unwrap()
            .contains("exec allowlist"),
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
    runtime.stop().await;
}

/// The package's tab is a tab model like any other: rows through `source`, actions through
/// the preview and confirmation flow.
#[tokio::test(flavor = "multi_thread")]
async fn package_tabs_are_tab_models() {
    let h = harness();
    // Confirmed actions comment on a registered project's repository.
    let root = h.home.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(root)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    h.vcs.add_repo(&root, repo_info(&root, Some("o/demo")));
    let (s, b) = h
        .call("POST", "/v1/projects", json!({ "path": root }))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    h.install("[\"forge_write\"]", "[]");
    let runtime = h.start().await;
    let models = runtime.loaded().models.clone();
    let tab = TabId::from("sh:sh");
    assert!(models.tab(&tab).is_some(), "{:?}", runtime.diagnostics());
    models.refresh(&tab).await.unwrap();
    let snap = models.snapshot(&tab).unwrap();
    assert_eq!((snap.rows.len(), &snap.error), (1, &None), "{snap:?}");

    let comment = json!({ "repo": "o/demo", "number": 1, "body": "hi" });
    let request = |dry_run| ActionRequest {
        id: RequestId(1),
        tab: tab.clone(),
        action: "run".into(),
        rows: Vec::new(),
        args: json!({ "primitive": "forge.comment", "primitive_args": comment, "zz": 0 }),
        dry_run,
    };
    let preview = models.action(request(true)).await.outcome;
    assert!(
        matches!(preview, ActionOutcome::Preview { .. }),
        "{preview:?}"
    );
    let ActionOutcome::NeedsConfirmation { token, .. } =
        models.action(request(false)).await.outcome
    else {
        panic!("a destructive action ran without asking");
    };
    let done = models
        .confirm(Confirm {
            id: RequestId(2),
            token,
        })
        .await
        .outcome;
    assert!(matches!(done, ActionOutcome::Done { .. }), "{done:?}");
    runtime.stop().await;
}

/// A method plugin: JSON-RPC framed by `Content-Length`, one echoing method.
const PLUGIN: &str = r#"#!/bin/sh
cr=$(printf '\r')
reply() {
  body="{\"jsonrpc\":\"2.0\",\"id\":$1,\"result\":$2}"
  printf 'Content-Length: %s\r\n\r\n%s' "${#body}" "$body"
}
while IFS= read -r header; do
  n=${header#Content-Length: }; n=${n%"$cr"}
  IFS= read -r _
  body=$(dd bs=1 count="$n" 2>/dev/null)
  id=${body#*\"id\":}; id=${id%%[,\}]*}
  case $body in
    *'"method":"initialize"'*) reply "$id" '{"name":"echo","version":"1","protocol":1,"methods":[{"name":"say","doc":"Says it.","effect":"read","caps":[]}]}' ;;
    *'"method":"call"'*) reply "$id" '"said"' ;;
    *'"method":"shutdown"'*) reply "$id" null ;;
    *'"method":"exit"'*) exit 0 ;;
  esac
done
"#;

/// Waits for the daemon to report the package in `state`.
async fn package_state(h: &H, state: &str) {
    package_is(h, "sh", state).await;
}

async fn package_is(h: &H, name: &str, state: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (_, b) = h.call("GET", "/v1/packages", Value::Null).await;
        let packages = b["packages"].as_array().unwrap();
        if packages
            .iter()
            .any(|p| p["name"] == name && p["state"] == state)
        {
            return;
        }
        assert!(Instant::now() < deadline, "never {state}: {b}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A method plugin from `package.ron`, a program the person allowed, arguments left out
/// either way, and a changed binary that runs again only once approved again.
#[tokio::test(flavor = "multi_thread")]
async fn plugins_programs_and_a_changed_binary() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness();
    let root = h.home.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap().display().to_string();
    h.vcs.add_repo(&root, repo_info(&root, Some("o/demo")));
    let (s, b) = h
        .call("POST", "/v1/projects", json!({ "path": root }))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let source = h.home.path().join("src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("run.sh"), SCRIPT).unwrap();
    std::fs::write(source.join("plug.sh"), PLUGIN).unwrap();
    std::fs::set_permissions(
        source.join("plug.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(
        source.join("package.ron"),
        r#"(name: "sh", version: "1", binary: "run.sh", permissions: ["store_read", "exec", "plugin"],
            exec: ["echo"], plugins: [(name: "echo", command: ["./plug.sh"])])"#,
    )
    .unwrap();
    // Every program it ships needs its sum.
    let add = |sums: &Checksums| {
        vett_host::install::add(&h.paths(), &source, None, Vec::new(), false, sums, None)
    };
    let refused = add(&sums(&[source.join("run.sh")])).unwrap_err();
    assert!(refused.to_string().contains("./plug.sh"), "{refused}");
    add(&sums(&[source.join("run.sh"), source.join("plug.sh")])).unwrap();
    let approve = || {
        let programs = ["run.sh", "plug.sh"].map(|f| h.paths().packages_dir().join("sh").join(f));
        vett_host::install::confirm(&h.paths(), "sh", &sums(&programs)).unwrap();
        let (_, grant, hash) = vett_host::install::pending_approval(&h.paths(), "sh").unwrap();
        vett_host::install::approve(&h.paths(), "sh", &hash, &grant).unwrap();
    };
    approve();
    let runtime = h.start().await;
    package_state(&h, "running").await;

    let (s, b) = h.action("plugin.echo.say", json!({}), false, false).await;
    assert_eq!((s, &b["result"]), (StatusCode::OK, &json!("said")), "{b}");
    for args in [Value::Null, json!({})] {
        let (s, b) = h.action("project.list", args.clone(), false, false).await;
        assert_eq!(s, StatusCode::OK, "{args}: {b}");
        assert_eq!(b["result"][0]["name"], "demo", "{args}: {b}");
    }
    let run = json!({ "argv": ["echo", "hi"], "project": "demo" });
    let (s, b) = h.action("exec.run", run.clone(), false, false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = if b["outcome"] == "needs_confirmation" {
        h.action("exec.run", run, false, true).await
    } else {
        (s, b)
    };
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["result"]["stdout"], "hi\n", "{b}");

    let binary = h.paths().packages_dir().join("sh/run.sh");
    let changed = std::fs::read_to_string(&binary).unwrap() + "# changed\n";
    std::fs::write(&binary, changed).unwrap();
    let (s, b) = h.call("POST", "/v1/packages/reload", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    package_state(&h, "needs_approval").await;
    let (s, b) = h.action("project.list", json!({}), false, false).await;
    assert_ne!(s, StatusCode::OK, "ran unapproved: {b}");
    approve();
    let (s, b) = h.call("POST", "/v1/packages/reload", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    package_state(&h, "running").await;
    let (s, b) = h.action("project.list", json!({}), false, false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    runtime.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn apps_hear_when_projects_groups_or_the_status_change() {
    let h = harness();
    let _runtime = h.start().await;
    let req = Request::get("/v1/packages/events").body(Body::empty());
    let resp = h.app.clone().oneshot(req.unwrap()).await.unwrap();
    let mut notices = resp.into_body();
    let mut heard = async |kind: &str| {
        let notice = format!(r#"{{"type":"{kind}"}}"#);
        let wait = Duration::from_secs(5);
        loop {
            let frame = tokio::time::timeout(wait, notices.frame()).await;
            let data = frame.expect("a notice").unwrap().unwrap().into_data();
            let text = String::from_utf8_lossy(&data.unwrap()).into_owned();
            if text.contains(&notice) {
                return;
            }
        }
    };
    let root = "/src/widget";
    h.vcs.add_repo(root, repo_info(root, Some("acme/widget")));
    let (s, b) = h
        .call("POST", "/v1/projects", json!({ "path": root }))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    heard("projects").await;
    let group = json!({ "projects": ["widget"] });
    let (s, b) = h.call("PUT", "/v1/focus-groups/Shop", group).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    heard("projects").await;
    let (s, _) = h.call("DELETE", "/v1/projects/widget", Value::Null).await;
    assert_eq!(s, StatusCode::OK);
    heard("projects").await;
    for kind in [EventKind::UpdateAvailable, EventKind::KeepAwakeChanged] {
        let (seq, at) = (1, jiff::Timestamp::UNIX_EPOCH);
        let event = Event {
            seq,
            at,
            kind,
            project: None,
            payload: Value::Null,
        };
        h.state.bus.send(event).unwrap();
        heard("status").await;
    }
}

/// The script with these pages instead, all for phones.
fn phone_script(pages: &[&str]) -> String {
    let start = SCRIPT.find(r#""tabs":{"#).unwrap();
    let end = SCRIPT.find(r#","events":"#).unwrap();
    let tabs: serde_json::Map<String, Value> = pages
        .iter()
        .map(|p| {
            let spec = json!({ "title": p, "surfaces": ["tui", "gui", "mobile"] });
            ((*p).to_owned(), spec)
        })
        .collect();
    let tabs = Value::Object(tabs);
    format!(
        "{}\"tabs\":{tabs},\"commands\":[]{}",
        &SCRIPT[..start],
        &SCRIPT[end..]
    )
}

/// The bar as `name=page+page`, in order.
fn bar(catalogue: &Catalogue, surface: &Surface) -> Vec<String> {
    let pages = |tab: &TabId| {
        let pages = catalogue.pages(tab, surface);
        let ids: Vec<&str> = pages.iter().map(|p| p.id.0.as_str()).collect();
        ids.join("+")
    };
    let bar = catalogue.bar(surface).into_iter();
    bar.map(|t| format!("{}={}", t.bar_name(), pages(&t.id)))
        .collect()
}

/// An app on the models socket.
struct App {
    session: vett_client::models::ModelSession,
    surface: Surface,
    catalogue: Catalogue,
}

impl App {
    async fn connect(socket: &std::path::Path, surface: Surface) -> Self {
        let info = ClientInfo {
            surface: surface.clone(),
            version: "t".into(),
        };
        let session = vett_client::models::connect(socket, info).await.unwrap();
        Self {
            catalogue: session.catalogue.clone(),
            session,
            surface,
        }
    }

    fn bar(&self) -> Vec<String> {
        bar(&self.catalogue, &self.surface)
    }

    /// Waits for a catalogue with this bar, each one newer than the last.
    async fn until(&mut self, wanted: &[&str]) {
        let limit = tokio::time::Instant::now() + Duration::from_secs(20);
        while self.bar() != wanted {
            let next = tokio::time::timeout_at(limit, self.session.messages.recv()).await;
            let Ok(msg) = next else {
                panic!("wanted {wanted:?}, have {:?}", self.bar());
            };
            if let ServerMsg::Catalogue(c) = msg.expect("the session ended") {
                assert!(c.rev > self.catalogue.rev, "{} again", c.rev);
                self.catalogue = c;
            }
        }
    }
}

/// `mobile.ron` arranges a phone's pages, and a phone that stays connected follows what
/// happens to the packages and to the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_has_its_own_tabs_and_keeps_up() {
    let h = harness();
    vett_host::files::scaffold(&h.paths()).unwrap();
    h.install("[]", "[]");
    h.add("one", &phone_script(&["a", "b"]), "[]", "[]");
    h.approve("one");
    let mobile = h.paths().config_dir.join("mobile.ron");
    let write = |text: &str| std::fs::write(&mobile, text).unwrap();
    write(r#"(tabs: [(title: "Mine", icon: "star", pages: ["page:one:b", "page:one:a"])])"#);

    let mut options = vett_host::Options::new(h.paths());
    options.timings.watch = Duration::from_millis(50);
    let runtime =
        PackageRuntime::start(&h.state, Arc::new(ExecutableHost::with_options(options))).await;
    let socket = h.home.path().join("m.sock");
    let listener = vett_daemon::models_server::bind(&socket).unwrap();
    tokio::spawn(vett_daemon::models_server::serve(
        listener,
        runtime.clone(),
        h.state.shutdown.subscribe(),
    ));

    // Everything is there on connecting, each surface's own.
    let mut phone = App::connect(&socket, Surface::Mobile).await;
    let desktop = App::connect(&socket, Surface::Gui).await;
    assert_eq!(phone.bar(), ["Mine=one:b+one:a"]);
    assert_eq!(phone.catalogue.tabs.len(), 2, "only what a phone shows");
    let first = phone.catalogue.bar(&Surface::Mobile)[0];
    assert_eq!(first.icon.as_deref(), Some("star"));
    let desktops = ["a=one:a+one:b", "Sh=sh:sh"];
    assert_eq!(desktop.bar(), desktops);

    // What HTTP says of a page has both places.
    let (_, b) = h.call("GET", "/v1/packages", Value::Null).await;
    let page = &b["packages"][1]["tabs"]["one:a"];
    assert_eq!(page["parent"], Value::Null, "{b}");
    assert_eq!(page["mobile"]["parent"], "one:b", "{b}");
    assert!(b["packages"][0]["tabs"]["sh:sh"]["mobile"].is_null(), "{b}");

    write(r#"(tabs: [(title: "New", pages: ["page:one:a", "page:one:b"])])"#);
    phone.until(&["New=one:a+one:b"]).await;
    assert_eq!(
        App::connect(&socket, Surface::Tui).await.bar(),
        desktops,
        "mobile.ron is the phone's alone"
    );

    // Added, it waits for approval; approved, it is there.
    h.add("two", &phone_script(&["c"]), "[]", "[]");
    package_is(&h, "two", "needs_approval").await;
    assert_eq!(phone.bar(), ["New=one:a+one:b"]);
    h.approve("two");
    phone.until(&["New=one:a+one:b", "c=two:c"]).await;

    // Other pages in a new build, once that is approved.
    let binary = h.paths().packages_dir().join("two/run.sh");
    std::fs::write(binary, phone_script(&["d"])).unwrap();
    phone.until(&["New=one:a+one:b"]).await;
    h.approve("two");
    phone.until(&["New=one:a+one:b", "d=two:d"]).await;

    vett_host::install::remove(&h.paths(), "one", true).unwrap();
    phone.until(&["d=two:d"]).await;
    runtime.stop().await;
}
