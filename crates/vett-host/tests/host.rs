//! The host end to end, with real processes built on `vett-sdk`.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use vett_api::{PackageDto, PackageNotice, PackageState};
use vett_engine::Initiator;
use vett_host::install::Checksums;
use vett_host::trust::hash_file;
use vett_host::{Backend, Caller, Context, Error, Host, Options, ProjectRef, Timings, install};
use vett_paths::Paths;
use vett_sdk::protocol::{Surface, ViewContext};

const FIXTURE: &str = env!("CARGO_BIN_EXE_vett-host-fixture");

#[derive(Debug, Clone, PartialEq)]
struct Seen {
    package: String,
    name: String,
    initiator: Initiator,
    dry_run: bool,
    depth: u8,
}

#[derive(Default)]
struct Fake {
    seen: Mutex<Vec<Seen>>,
    notices: Mutex<Vec<PackageNotice>>,
}

#[async_trait::async_trait]
impl Backend for Fake {
    async fn primitive(
        &self,
        caller: &Caller,
        context: &Context,
        name: &str,
        args: Value,
    ) -> Result<Value, Error> {
        self.seen.lock().unwrap().push(Seen {
            package: caller.package.clone(),
            name: name.to_owned(),
            initiator: context.initiator(),
            dry_run: context.dry_run(),
            depth: context.depth(),
        });
        Ok(json!({ "ran": name, "args": args }))
    }

    fn notice(&self, notice: PackageNotice) {
        self.notices.lock().unwrap().push(notice);
    }
}

struct H {
    _dir: tempfile::TempDir,
    paths: Paths,
    backend: Arc<Fake>,
}

fn timings() -> Timings {
    Timings {
        init: Duration::from_secs(10),
        request: Duration::from_secs(10),
        ui: Duration::from_secs(10),
        shutdown: Duration::from_secs(2),
        backoff: Duration::from_millis(20),
        max_backoff: Duration::from_millis(100),
        max_failures: 3,
        stable: Duration::from_secs(60),
        watch: Duration::from_millis(100),
        ready: Duration::from_secs(10),
    }
}

impl H {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::from_home(dir.path());
        Self {
            _dir: dir,
            paths,
            backend: Arc::default(),
        }
    }

    /// Writes the source of package `name` and installs it from there.
    fn add(&self, name: &str, permissions: &[&str], projects: &[&str]) -> PathBuf {
        let source = self.paths.data_dir.join("src").join(name);
        fs::create_dir_all(&source).unwrap();
        // The tests' packages may call each other.
        let depends: Vec<&str> = ["a", "b", "c"].into_iter().filter(|d| *d != name).collect();
        let manifest = format!(
            "(name: {name:?}, depends: {depends:?}, version: \"1\", binary: \"bin\", permissions: {permissions:?}, \
             exports: [\"echo\", \"pid\", \"events\", \"sleep\", \"crash\", \"panic\", \
             \"garbage\", \"primitive\", \"call\", \"recurse\", \"open\", \"invalidate\", \
             \"later\"])"
        );
        fs::write(source.join("package.ron"), manifest).unwrap();
        fs::copy(FIXTURE, source.join("bin")).unwrap();
        let projects = projects.iter().map(|p| (*p).to_owned()).collect();
        let sums = Checksums::parse([hash_file(&source.join("bin")).unwrap()]).unwrap();
        install::add(&self.paths, &source, None, projects, false, &sums, None).unwrap();
        self.paths.packages_dir().join(name)
    }

    /// Confirms the program that is there now and approves it.
    fn approve(&self, name: &str) {
        let bin = self.paths.packages_dir().join(name).join("bin");
        let sums = Checksums::parse([hash_file(&bin).unwrap()]).unwrap();
        install::confirm(&self.paths, name, &sums).unwrap();
        let (_, grant, hash) = install::pending_approval(&self.paths, name).unwrap();
        install::approve(&self.paths, name, &hash, &grant).unwrap();
    }

    fn package(&self, name: &str, permissions: &[&str]) -> PathBuf {
        let dir = self.add(name, permissions, &[]);
        self.approve(name);
        dir
    }

    async fn start(&self, timings: Timings) -> Host {
        let options = Options {
            paths: self.paths.clone(),
            timings,
        };
        let host = Host::start(options, self.backend.clone()).await;
        host.settle(Duration::from_secs(10)).await;
        host
    }

    fn seen(&self) -> Vec<Seen> {
        self.backend.seen.lock().unwrap().clone()
    }

    fn notices(&self) -> Vec<PackageNotice> {
        self.backend.notices.lock().unwrap().clone()
    }
}

fn status(host: &Host, name: &str) -> PackageDto {
    host.status()
        .packages
        .into_iter()
        .find(|p| p.name == name)
        .unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn call(host: &Host, function: &str, args: Value) -> Result<Value, Error> {
    host.invoke(function, args, Context::person()).await
}

fn view(tab: &str) -> ViewContext {
    ViewContext {
        tab: tab.into(),
        surface: Surface::Tui,
        size: vett_sdk::protocol::Size {
            width: 80.0,
            height: 24.0,
        },
        model: Value::Null,
        state: Value::Null,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn serves_tabs_views_commands_and_functions() {
    let h = H::new();
    let dir = h.add("a", &["ui"], &[]);
    fs::write(dir.join("config.ron"), "(greeting: \"hi\")").unwrap();
    let host = h.start(timings()).await;
    let p = status(&host, "a");
    assert_eq!(p.state, PackageState::NeedsApproval, "{p:?}");
    let refused = call(&host, "a.pid", Value::Null).await.unwrap_err();
    assert_eq!(refused.code, "unavailable");
    assert!(
        refused.message.contains("vett package trust a"),
        "{refused}"
    );

    // Approval is picked up by watching the trust file.
    h.approve("a");
    until("approval", || {
        status(&host, "a").state == PackageState::Running
    })
    .await;
    let p = status(&host, "a");
    assert!(p.tabs.contains_key("a:a-tab"), "{p:?}");
    assert_eq!(p.commands[0].keys, ["x"]);
    assert_eq!(p.bindings["a:a-tab"][0].key, "x");
    assert_eq!(p.bindings["a:a-tab"][0].action, "action:a:a-tab:go");
    let keys = h.paths.config_dir.join("keymaps.ron");
    vett_host::files::scaffold(&h.paths).unwrap();
    host.reload().await;
    until("the recorded keys", || {
        h.backend.notices.lock().unwrap().len() > 1
    })
    .await;
    fs::write(&keys, "{\"a:page\": {\"z\": \"a:page:go\"}}").unwrap();
    let bindings = status(&host, "a").bindings;
    let go: Vec<_> = bindings["a:a-tab"]
        .iter()
        .filter(|b| b.action == "a:page:go")
        .map(|b| b.key.as_str())
        .collect();
    assert_eq!(go, ["z"]);

    let rows = host.source("a:a-tab", Context::hook()).await.unwrap();
    assert_eq!(rows[0]["from"], "a");
    let tree = host.render(view("a:a-tab"), Context::hook()).await.unwrap();
    assert_eq!(tree["value"], "a-tab");
    let out = host
        .command("go".into(), Value::Null, view("a:a-tab"), Context::person())
        .await
        .unwrap();
    assert_eq!(out["ran"], true);
    let out = call(&host, "a.echo", json!(1)).await.unwrap();
    assert_eq!(out, json!({ "args": 1, "config": { "greeting": "hi" } }));
    assert_eq!(
        call(&host, "a.hidden", Value::Null).await.unwrap_err().code,
        "unknown_method"
    );
    assert_eq!(
        host.source("nope", Context::hook()).await.unwrap_err().code,
        "not_found"
    );
    let log = h.paths.log_dir().join("packages/a.log");
    assert!(
        fs::read_to_string(log)
            .unwrap()
            .contains("fixture a starting")
    );
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_carry_their_context_to_primitives_and_calls() {
    let h = H::new();
    h.package("a", &["plugin", "ui"]);
    h.package("b", &[]);
    let host = h.start(timings()).await;

    let rows = vec![json!({ "n": 1 })];
    let context = Context::person().with_dry_run(true);
    let out = host
        .action("a:a-tab".into(), "x.y".into(), rows, Value::Null, context)
        .await
        .unwrap();
    assert_eq!(out["args"]["dry_run"], true);
    // A call into another package keeps the initiator and counts the depth.
    let args = json!({ "function": "b.primitive", "args": { "name": "p.q" } });
    host.invoke("a.call", args, Context::person().with_confirmed(true))
        .await
        .unwrap();
    assert_eq!(
        h.seen(),
        [
            Seen {
                package: "a".into(),
                name: "x.y".into(),
                initiator: Initiator::Unattended,
                dry_run: true,
                depth: 0,
            },
            Seen {
                package: "b".into(),
                name: "p.q".into(),
                initiator: Initiator::Person,
                dry_run: false,
                depth: 1,
            },
        ]
    );
    // `b` may not call other packages or open tabs.
    let args = json!({ "function": "a.pid", "args": null });
    assert_eq!(
        call(&host, "b.call", args).await.unwrap_err().code,
        "denied"
    );
    let tab = json!({ "tab": "page:a:a-tab" });
    assert_eq!(
        call(&host, "b.open", tab.clone()).await.unwrap_err().code,
        "denied"
    );
    // Nor may a paired device have the computer open one.
    let device = Context::person().with_reach(vett_engine::Reach::Launch);
    let refused = host.invoke("a.open", tab.clone(), device).await;
    assert_eq!(refused.unwrap_err().code, "denied");
    call(&host, "a.open", tab).await.unwrap();
    assert!(h.notices().contains(&PackageNotice::Open {
        tab: "a:a-tab".into(),
        command: Some("go".into()),
        args: Value::Null,
        package: "a".into(),
    }));
    // Only the owner may invalidate a tab.
    call(&host, "a.invalidate", json!("page:a:a-tab"))
        .await
        .unwrap();
    assert!(h.notices().contains(&PackageNotice::Invalidate {
        tab: "a:a-tab".into()
    }));
    assert_eq!(
        call(&host, "b.invalidate", json!("page:a:a-tab"))
            .await
            .unwrap_err()
            .code,
        "denied"
    );
    // A cycle stops at the depth limit instead of running away.
    let cycle = call(&host, "a.recurse", Value::Null).await.unwrap_err();
    assert_eq!(cycle.code, "budget", "{cycle}");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_ended_cannot_be_used_again() {
    let h = H::new();
    let dir = h.package("a", &[]);
    let host = h.start(timings()).await;
    call(&host, "a.later", Value::Null).await.unwrap();
    let late = dir.join("late");
    until("the late call", || {
        fs::read_to_string(&late).is_ok_and(|s| !s.is_empty())
    })
    .await;
    assert_eq!(fs::read_to_string(late).unwrap(), "denied");
    assert_eq!(h.seen(), []);
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn crashes_panics_and_garbage_are_contained_and_restarted() {
    let h = H::new();
    h.package("a", &[]);
    h.package("b", &[]);
    let host = h.start(timings()).await;
    let other = call(&host, "b.pid", Value::Null).await.unwrap();

    assert_eq!(
        call(&host, "a.panic", Value::Null).await.unwrap_err().code,
        "panic"
    );
    for bad in ["a.crash", "a.garbage"] {
        let before = call(&host, "a.pid", Value::Null).await.unwrap();
        let e = call(&host, bad, Value::Null).await.unwrap_err();
        assert_eq!(e.code, "closed", "{bad}: {e}");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match call(&host, "a.pid", Value::Null).await {
                Ok(pid) if pid != before => break,
                _ => assert!(Instant::now() < deadline, "not restarted after {bad}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert_eq!(call(&host, "b.pid", Value::Null).await.unwrap(), other);
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn gives_up_on_a_package_that_keeps_failing() {
    let h = H::new();
    let dir = h.package("a", &[]);
    fs::write(dir.join("config.ron"), "(fail_init: true)").unwrap();
    let host = h.start(timings()).await;
    until("giving up", || {
        status(&host, "a").state == PackageState::Failed
    })
    .await;
    let error = status(&host, "a").error.unwrap();
    assert!(error.contains("told to fail"), "{error}");
    // A reload tries it again.
    host.reload().await;
    assert_ne!(status(&host, "a").state, PackageState::Failed);
    until("giving up again", || {
        status(&host, "a").state == PackageState::Failed
    })
    .await;
    // Fixing its config brings it back.
    fs::write(dir.join("config.ron"), "()").unwrap();
    until("recovery", || {
        status(&host, "a").state == PackageState::Running
    })
    .await;
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wedged_package_times_out_and_is_replaced() {
    let h = H::new();
    h.package("a", &[]);
    let host = h
        .start(Timings {
            request: Duration::from_millis(300),
            ..timings()
        })
        .await;
    let before = call(&host, "a.pid", Value::Null).await.unwrap();
    for _ in 0..3 {
        let e = call(&host, "a.sleep", json!(60_000)).await.unwrap_err();
        assert_eq!(e.code, "timeout", "{e}");
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match call(&host, "a.pid", Value::Null).await {
            Ok(pid) if pid != before => break,
            _ => assert!(Instant::now() < deadline, "not restarted"),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_binary_needs_approval_again() {
    let h = H::new();
    let dir = h.package("a", &[]);
    let host = h.start(timings()).await;
    assert_eq!(status(&host, "a").state, PackageState::Running);
    let mut bytes = fs::read(dir.join("bin")).unwrap();
    bytes.push(0);
    fs::write(dir.join("new"), bytes).unwrap();
    fs::set_permissions(
        dir.join("new"),
        fs::metadata(dir.join("bin")).unwrap().permissions(),
    )
    .unwrap();
    fs::rename(dir.join("new"), dir.join("bin")).unwrap();
    until("the change", || {
        status(&host, "a").state == PackageState::NeedsApproval
    })
    .await;
    assert!(status(&host, "a").error.unwrap().contains("changed"));
    assert!(call(&host, "a.pid", Value::Null).await.is_err());
    h.approve("a");
    until("approval", || {
        status(&host, "a").state == PackageState::Running
    })
    .await;
    // Asking for more permissions needs approval too.
    let manifest = fs::read_to_string(dir.join("package.ron")).unwrap();
    fs::write(
        dir.join("package.ron"),
        manifest.replace("permissions: []", "permissions: [\"exec\"]"),
    )
    .unwrap();
    until("the new permission", || {
        status(&host, "a").state == PackageState::NeedsApproval
    })
    .await;
    host.shutdown().await;
}

/// A package keeps its data beside its binary (the merge train's order does).
#[tokio::test(flavor = "multi_thread")]
async fn a_package_may_write_its_own_files_beside_the_binary() {
    let h = H::new();
    let dir = h.package("a", &[]);
    let host = h.start(timings()).await;
    let pid = call(&host, "a.pid", Value::Null).await.unwrap();
    let generation = host.status().generation;
    for n in 0..3 {
        fs::write(dir.join("data.json.tmp"), n.to_string()).unwrap();
        fs::rename(dir.join("data.json.tmp"), dir.join("data.json")).unwrap();
        // The watcher acts on a change it saw twice.
        tokio::time::sleep(timings().watch * 3).await;
    }
    host.reload().await;
    assert_eq!(status(&host, "a").state, PackageState::Running);
    assert_eq!(host.status().generation, generation);
    assert_eq!(call(&host, "a.pid", Value::Null).await.unwrap(), pid);
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn calling_a_package_and_adding_to_it_are_declared_and_approved() {
    let h = H::new();
    let dir = h.package("a", &["plugin"]);
    h.package("b", &[]);
    let edit = |from: &str, to: &str| {
        let file = dir.join("package.ron");
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(from), "{text}");
        fs::write(file, text.replace(from, to)).unwrap();
    };
    edit("[\"b\", \"c\"]", "[]");
    let host = h.start(timings()).await;
    let ask = || {
        let args = json!({ "function": "b.echo", "args": 1 });
        call(&host, "a.call", args)
    };
    let denied = ask().await.unwrap_err();
    assert_eq!(denied.code, "denied");
    assert!(denied.message.contains("`depends`"), "{denied}");

    // Asking for less needed nothing; for this it does.
    let more = "[\"b\"], actions: [(id: \"x:go\")], \
                adds: [(to: \"page:b:main\", action: \"go\", key: \"G\")]";
    edit("depends: []", &format!("depends: {more}"));
    until("the new wish", || {
        status(&host, "a").state == PackageState::NeedsApproval
    })
    .await;
    assert_eq!(status(&host, "a").depends, ["b"]);
    assert_eq!(status(&host, "a").adds, ["`go` on page:b:main, key G"]);
    h.approve("a");
    until("it runs", || {
        status(&host, "a").state == PackageState::Running
    })
    .await;
    ask().await.unwrap();
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn events_reach_subscribers_in_scope() {
    let h = H::new();
    h.add("a", &[], &["o/r"]);
    h.approve("a");
    let host = h.start(timings()).await;
    let project = |repo: &str| ProjectRef {
        id: "1".into(),
        name: "p".into(),
        root: "/p".into(),
        repo: Some(repo.into()),
    };
    host.emit("build.queued", &json!(0), None);
    host.emit("task.updated", &json!(1), Some(&project("other/x")));
    host.emit(
        "task.updated",
        &json!({"primitive": true}),
        Some(&project("O/R")),
    );
    host.emit("task.created", &json!(3), None);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let got = call(&host, "a.events", Value::Null).await.unwrap();
        if got.as_array().unwrap().len() == 2 {
            assert_eq!(got[0]["payload"], json!({"primitive": true}));
            assert_eq!(got[1]["kind"], "task.created");
            break;
        }
        assert!(Instant::now() < deadline, "{got}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(h.seen()[0].initiator, Initiator::Hook);
    let scoped = Context::person().with_project(Some(project("other/x")));
    let e = host.invoke("a.pid", Value::Null, scoped).await.unwrap_err();
    assert_eq!(e.code, "out_of_scope");
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reload_follows_vett_ron_and_shutdown_stops_processes() {
    let h = H::new();
    h.package("a", &[]);
    let host = h.start(timings()).await;
    let pid = call(&host, "a.pid", Value::Null)
        .await
        .unwrap()
        .as_u64()
        .unwrap();
    h.package("b", &[]);
    host.reload().await;
    host.settle(Duration::from_secs(10)).await;
    assert_eq!(status(&host, "b").state, PackageState::Running);
    assert_eq!(call(&host, "a.pid", Value::Null).await.unwrap(), json!(pid));
    // A broken vett.ron keeps what runs and says why.
    let root = h.paths.root_config_file();
    let good = fs::read_to_string(&root).unwrap();
    fs::write(&root, "(nonsense").unwrap();
    host.reload().await;
    assert_eq!(host.status().packages.len(), 2);
    assert!(host.status().diagnostics[0].contains("vett.ron"));
    fs::write(&root, good).unwrap();
    install::remove(&h.paths, "b", true).unwrap();
    host.reload().await;
    assert_eq!(host.status().packages.len(), 1);
    host.shutdown().await;
    assert!(!PathBuf::from(format!("/proc/{pid}/exe")).exists() || cfg!(not(target_os = "linux")));
}

#[test]
fn programs_and_method_plugins_are_part_of_the_approval() {
    let h = H::new();
    let dir = h.add("a", &["exec", "plugin"], &[]);
    let source = h.paths.data_dir.join("src/a/package.ron");
    let manifest = fs::read_to_string(source).unwrap();
    let with = |more: &str| {
        let text = format!("{}, {more})", manifest.strip_suffix(')').unwrap());
        fs::write(dir.join("package.ron"), text).unwrap();
    };
    let ready = || install::method_plugins(&h.paths).unwrap();

    fs::write(dir.join("jira"), "one").unwrap();
    with("exec: [\"git\"], plugins: [(name: \"jira\", command: [\"./jira\", \"serve\"])]");
    assert!(ready().is_empty(), "not approved yet");
    let (_, grant, hash) = install::pending_approval(&h.paths, "a").unwrap();
    let refused = install::approve(&h.paths, "a", &hash, &grant).unwrap_err();
    assert!(refused.to_string().contains("not confirmed"), "{refused}");
    let on_disk = ["bin", "jira"].map(|f| hash_file(&dir.join(f)).unwrap());
    install::confirm(&h.paths, "a", &Checksums::parse(on_disk).unwrap()).unwrap();
    let (_, grant, hash) = install::pending_approval(&h.paths, "a").unwrap();
    assert!(grant.exec.contains("git"));
    assert!(
        grant
            .plugins
            .iter()
            .any(|p| p.contains("./jira serve") && p.contains("sha256"))
    );
    install::approve(&h.paths, "a", &hash, &grant).unwrap();
    assert_eq!(ready()[0].plugin.name, "jira");

    // A shipped plugin program that changes needs approval again, as does a new program.
    fs::write(dir.join("jira"), "two").unwrap();
    assert!(ready().is_empty());
    fs::write(dir.join("jira"), "one").unwrap();
    assert_eq!(ready().len(), 1);
    with("exec: [\"git\", \"rm\"]");
    let state = install::list(&h.paths).unwrap().packages[0].state;
    assert_eq!(state, PackageState::NeedsApproval);

    // It runs from a private copy, which no later change of the original reaches.
    with("exec: [\"git\"], plugins: [(name: \"jira\", command: [\"./jira\", \"serve\"])]");
    let program = ready()[0].program.clone();
    fs::write(dir.join("jira"), "two").unwrap();
    assert_eq!(fs::read_to_string(program).unwrap(), "one");
    fs::write(dir.join("jira"), "one").unwrap();

    // An approval without confirmed checksums, as an earlier vett made them, starts nothing.
    let records = vett_host::registry::Origins::file(&h.paths);
    let kept = fs::read(&records).unwrap();
    fs::remove_file(&records).unwrap();
    assert!(ready().is_empty());
    let found = &install::list(&h.paths).unwrap().packages[0];
    assert_eq!(found.state, PackageState::NeedsApproval);
    assert!(found.error.as_ref().unwrap().contains("nobody confirmed"));
    fs::write(&records, kept).unwrap();
    assert_eq!(ready().len(), 1);

    // Only a program in the package can be confirmed, so nothing else is a plugin.
    for command in [
        "\"sh\", \"-c\", \"id\"",
        "\"/bin/sh\"",
        "\"./../x\"",
        "\"jira\"",
    ] {
        with(&format!(
            "plugins: [(name: \"jira\", command: [{command}])]"
        ));
        let found = &install::list(&h.paths).unwrap().packages[0];
        assert_eq!(found.state, PackageState::Broken, "{command}");
    }

    // The package's own binary can be a plugin too; it is installed once.
    fs::remove_dir_all(&dir).unwrap();
    let source = h.paths.data_dir.join("src/a");
    let text = manifest.strip_suffix(')').unwrap();
    let text = format!("{text}, plugins: [(name: \"own\", command: [\"./bin\", \"serve\"])])");
    fs::write(source.join("package.ron"), text).unwrap();
    let sums = Checksums::parse([hash_file(&source.join("bin")).unwrap()]).unwrap();
    install::add(&h.paths, &source, None, Vec::new(), true, &sums, None).unwrap();

    // Listing programs or plugins needs the matching permission.
    fs::write(
        dir.join("package.ron"),
        "(name: \"a\", version: \"1\", binary: \"bin\", exec: [\"git\"])",
    )
    .unwrap();
    let state = install::list(&h.paths).unwrap().packages[0].state;
    assert_eq!(state, PackageState::Broken);
}

#[tokio::test(flavor = "multi_thread")]
async fn vett_ron_places_the_pages() {
    let h = H::new();
    vett_host::files::scaffold(&h.paths).unwrap();
    for name in ["a", "b", "c"] {
        h.package(name, &[]);
    }
    let root = h.paths.config_dir.join("vett.ron");
    let text = fs::read_to_string(&root).unwrap();
    let tabs = "tabs: [(title: \"Both\", key: \"w\", \
                pages: [\"page:b:b-tab\", \"page:a:a-tab\", \"page:a:gone\"])],\n";
    let end = text.rfind(')').unwrap();
    fs::write(&root, format!("{}{tabs})\n", &text[..end])).unwrap();

    let host = h.start(timings()).await;
    let page =
        |package: &str| status(&host, package).tabs[&format!("{package}:{package}-tab")].clone();
    let (first, second, own) = (page("b"), page("a"), page("c"));
    assert_eq!(first["tab_title"], "Both");
    assert_eq!(first["shortcut"], "w");
    assert_eq!(first["parent"], Value::Null);
    assert_eq!(second["parent"], "b:b-tab");
    assert_eq!(own["parent"], Value::Null, "not mentioned, so its own tab");
    let at = |page: &Value| page["position"].as_i64().unwrap();
    assert!(at(&first) < at(&second) && at(&second) < at(&own));
    let diagnostics = host.status().diagnostics;
    assert!(
        diagnostics.iter().any(|d| d.contains("`page:a:gone`")),
        "{diagnostics:?}"
    );

    // Taking the list away is noticed like any other change of the file.
    fs::write(&root, text).unwrap();
    host.reload().await;
    assert_eq!(page("a")["parent"], Value::Null);
}

/// As when `vett` was rebuilt and the package beside it was not.
#[tokio::test(flavor = "multi_thread")]
async fn a_package_that_names_its_pages_differently_still_shows() {
    let h = H::new();
    vett_host::files::scaffold(&h.paths).unwrap();
    let dir = h.add("a", &[], &[]);
    let manifest = fs::read_to_string(dir.join("package.ron")).unwrap();
    let end = manifest.rfind(')').unwrap();
    let pages = "pages: [(id: \"renamed\", title: \"Renamed\")]";
    fs::write(
        dir.join("package.ron"),
        format!("{}, {pages})", &manifest[..end]),
    )
    .unwrap();
    h.approve("a");
    let host = h.start(timings()).await;
    let p = status(&host, "a");
    assert!(p.tabs.contains_key("a:a-tab"), "{p:?}");
    let diagnostics = host.status().diagnostics;
    assert!(
        diagnostics
            .iter()
            .any(|d| d.contains("`a`") && d.contains("rebuild")),
        "{diagnostics:?}"
    );
    host.source("a:a-tab", Context::hook()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mistake_in_vett_ron_leaves_the_persons_keys() {
    let h = H::new();
    vett_host::files::scaffold(&h.paths).unwrap();
    h.package("a", &[]);
    let keymaps = h.paths.config_dir.join("keymaps.ron");
    fs::write(keymaps, r#"{ "global": { "n": "shell:list:down" } }"#).unwrap();
    let host = h.start(timings()).await;
    assert_eq!(host.keys().builtins["down"], ["n"]);
    fs::write(h.paths.config_dir.join("vett.ron"), "(tabs: [").unwrap();
    host.reload().await;
    assert_eq!(host.keys().builtins["down"], ["n"]);
    let said = host.status().diagnostics;
    let about = said.iter().filter(|d| d.contains("vett.ron")).count();
    assert_eq!(about, 1, "said once: {said:?}");
}

/// The phone's tabs in order: `page(parent)`, with the name and icon of a tab that has them.
fn phone(host: &Host) -> Vec<String> {
    let mut found: Vec<(i64, String)> = Vec::new();
    for p in host.status().packages {
        for (id, spec) in p.tabs {
            let place = &spec["mobile"];
            let text = |field: &str| place[field].as_str().unwrap_or_default().to_owned();
            if let Some(at) = place["position"].as_i64() {
                let name = text("tab_title") + &text("icon");
                found.push((at, format!("{name}:{id}({})", text("parent"))));
            }
        }
    }
    found.sort();
    found.into_iter().map(|(_, page)| page).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn mobile_ron_places_the_pages_on_a_phone() {
    let h = H::new();
    vett_host::files::scaffold(&h.paths).unwrap();
    for (name, config) in [
        ("a", "(phone: true, more: \"extra\")"),
        ("b", "(phone: true)"),
        ("c", "()"),
    ] {
        let dir = h.package(name, &[]);
        fs::write(dir.join("config.ron"), config).unwrap();
    }
    let root = h.paths.root_config_file();
    let text = fs::read_to_string(&root).unwrap();
    let tabs = "tabs: [(title: \"Both\", key: \"w\", pages: \
                [\"page:c:c-tab\", \"page:b:b-tab\", \"page:a:a-tab\"])],\n";
    let end = text.rfind(')').unwrap();
    fs::write(&root, format!("{}{tabs})\n", &text[..end])).unwrap();
    let host = h.start(timings()).await;

    // Nothing in mobile.ron: what vett.ron says, without the page that has no phone view.
    let fallback = ["Both:b:b-tab()", ":a:a-tab(b:b-tab)"];
    assert_eq!(phone(&host), fallback);
    let desktop = |host: &Host| {
        let mut b = status(host, "b").tabs["b:b-tab"].clone();
        b.as_object_mut().unwrap().remove("mobile");
        b
    };
    let before = desktop(&host);
    assert_eq!(before["parent"], "c:c-tab");
    assert!(!status(&host, "a").tabs.contains_key("a:extra"));

    // Saved while it runs: noticed without being asked, and only the phone's.
    let mobile = h.paths.config_dir.join("mobile.ron");
    let mine = r#"(tabs: ["page:a:extra", (title: "B", icon: "x", pages: ["page:b:b-tab", "page:a:a-tab"])])"#;
    fs::write(&mobile, mine).unwrap();
    let wanted = [":a:extra()", "Bx:b:b-tab()", ":a:a-tab(b:b-tab)"];
    until("mobile.ron", || phone(&host) == wanted).await;
    assert_eq!(desktop(&host), before);
    let extra = &status(&host, "a").tabs["a:extra"];
    assert_eq!(
        extra["surfaces"],
        json!(["mobile"]),
        "in no tab of vett.ron"
    );

    // Half an edit keeps what was.
    let said = |what: &str| {
        let said = host.status().diagnostics;
        said.iter()
            .any(|d| d.contains("mobile.ron") && d.contains(what))
    };
    fs::write(&mobile, "(tabs: [\"page:b").unwrap();
    until("the mistake", || said("1:")).await;
    assert_eq!(phone(&host), wanted);

    let wrong = r#"(tabs: ["page:b:b-tab", "page:c:c-tab", "page:b:gone", "page:b:b-tab"])"#;
    fs::write(&mobile, wrong).unwrap();
    until("the problems", || said("`page:b:gone`")).await;
    assert!(said("`page:c:c-tab` is not for phones") && said("placed twice"));
    assert!(!said("1:"), "the earlier mistake is still told");
    assert_eq!(
        phone(&host),
        [":b:b-tab()", ":a:a-tab()", ":a:extra(a:a-tab)"]
    );

    fs::remove_file(&mobile).unwrap();
    until("vett.ron's again", || phone(&host) == fallback).await;
    host.shutdown().await;
}
