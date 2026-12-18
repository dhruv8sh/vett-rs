//! End-to-end integration gate for custom tabs, `vett://` deep links, headless flow
//! evaluation, `TraceTap` JSONL recording, and `vett tui --script` against a real daemon.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};

use assert_cmd::Command;
use serde_json::{Value, json};

const FAKE_GH: &str = r#"#!/bin/sh
case "$1 $2" in
  "pr list")
    cat <<'JSON'
[
  {"number": 11, "title": "Fix merge conflict", "author": {"login": "octocat"}, "state": "OPEN", "isDraft": false, "mergeable": "CONFLICTING", "reviews": [{"author": {"login": "bob"}, "state": "CHANGES_REQUESTED"}], "url": "https://github.com/acme/widget/pull/11", "headRefName": "fix-conflict", "updatedAt": "2026-12-16T10:00:00Z"},
  {"number": 12, "title": "Address review notes", "author": {"login": "octocat"}, "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE", "reviews": [{"author": {"login": "bob"}, "state": "CHANGES_REQUESTED"}], "url": "https://github.com/acme/widget/pull/12", "headRefName": "review-notes", "updatedAt": "2026-12-16T09:00:00Z"}
]
JSON
    ;;
  "api user") echo octocat ;;
  "api graphql") echo '{"data":{"repository":{"pullRequests":{"nodes":[]},"issues":{"nodes":[]}}}}' ;;
  *) echo '[]' ;;
esac
"#;

struct GateEnv {
    home: tempfile::TempDir,
    repo: PathBuf,
    bin: PathBuf,
}

fn git(dir: &Path, args: &[&str]) {
    let ok = StdCommand::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args([
            "-c",
            "user.name=gate",
            "-c",
            "user.email=gate@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?} failed");
}

impl GateEnv {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .prefix("vettgate")
            .tempdir_in("/tmp")
            .unwrap();
        let bin = home.path().join("bin");
        let user = home.path().join("user");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(&user).unwrap();

        let gh = bin.join("gh");
        std::fs::write(&gh, FAKE_GH).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let repo = std::fs::canonicalize(home.path()).unwrap().join("widget");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/widget.git",
            ],
        );

        Self { home, repo, bin }
    }

    fn vett(&self) -> Command {
        let user = self.home.path().join("user");
        let path_var = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin("vett"));
        cmd.env("VETT_HOME", self.home.path())
            .env("HOME", &user)
            .env("XDG_CONFIG_HOME", user.join(".config"))
            .env("PATH", path_var)
            .env_remove("VETT_RUNTIME_DIR")
            .env_remove("VETT_NO_AUTOSTART")
            .env_remove("VETT_TASK")
            .current_dir(&self.repo);
        cmd
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.vett().arg("--json").args(args).output().unwrap();
        let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}):\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap(), value)
    }
}

impl Drop for GateEnv {
    fn drop(&mut self) {
        let _ = StdCommand::new(assert_cmd::cargo::cargo_bin("vett"))
            .args(["daemon", "stop"])
            .env("VETT_HOME", self.home.path())
            .env("VETT_NO_AUTOSTART", "1")
            .env_remove("VETT_RUNTIME_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[test]
fn custom_tabs_headless_flow_and_tui_script_gate() {
    let env = GateEnv::new();

    // 1. Start daemon + register local project.
    let (code, _) = env.json(&["project", "add", env.repo.to_str().unwrap()]);
    assert_eq!(code, 0);

    // 2. Import a shareable worktree flow tab + verify list/export.
    let wt_flow = env.home.path().join("wt-flow.json");
    std::fs::write(
        &wt_flow,
        serde_json::to_vec_pretty(&json!({
            "id": "wt-clean",
            "title": "Clean WTs",
            "position": 1,
            "base_view": "worktrees",
            "query": "is:clean",
            "rules": [
                {
                    "name": "Main worktree",
                    "query": "kind:main",
                    "action": "inspect",
                    "prompt": "Inspect main worktree"
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let (code, added) = env.json(&["tab", "add", wt_flow.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert_eq!(added["id"], "wt-clean");

    let (code, list) = env.json(&["tab", "list"]);
    assert_eq!(code, 0);
    assert_eq!(list["tabs"].as_array().unwrap().len(), 1);

    let (code, link_out) = env.json(&[
        "flow",
        "link",
        "prs",
        "--query",
        "is:conflicting OR review:changes_requested",
        "--project",
        "widget",
    ]);
    assert_eq!(code, 0);
    assert_eq!(
        link_out["uri"],
        "vett://view/prs?query=is:conflicting%20OR%20review:changes_requested&projects=widget"
    );

    // 3. Evaluate the flow headlessly against live daemon data.
    let (code, report) = env.json(&["flow", "run", "wt-clean"]);
    assert_eq!(code, 0);
    assert_eq!(report["tab_id"], "wt-clean");
    let matches = report["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1, "expected 1 main worktree match: {report}");
    assert_eq!(matches[0]["matched"]["rule_name"], "Main worktree");

    // 4. Drive `vett tui --script` headlessly against the live daemon + capture trace bundle.
    assert_tui_script_and_trace(&env);

    // 5. Clean remove works.
    let (code, removed) = env.json(&["tab", "remove", "wt-clean"]);
    assert_eq!(code, 0);
    assert_eq!(removed["removed"], "wt-clean");
}

fn assert_tui_script_and_trace(env: &GateEnv) {
    let bundle_path = env.home.path().join("gate-capture.json");
    let trace_path = env.home.path().join("gate-trace.jsonl");
    let script_path = env.home.path().join("gate-script.json");
    std::fs::write(
        &script_path,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "name": "integration-gate",
            "steps": [
                { "op": "open_tab", "target": "wt-clean" },
                { "op": "wait_loaded", "resource": "worktree_states", "timeout_ms": 5000 },
                { "op": "assert_tab", "target": "wt-clean" },
                { "op": "assert_view", "view": "worktrees" },
                { "op": "assert_count", "exact": 1 },
                { "op": "assert_text", "contains": "*Clean WTs" },
                { "op": "assert_no_errors" },
                { "op": "capture_trace", "note": "ci gate capture", "out": bundle_path }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let (code, script_report) = env.json(&[
        "tui",
        "--script",
        script_path.to_str().unwrap(),
        "--trace-out",
        trace_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "script failed: {script_report}");
    assert_eq!(script_report["passed"], true);

    let bundle: Value = serde_json::from_slice(&std::fs::read(&bundle_path).unwrap()).unwrap();
    assert_eq!(bundle["note"], "ci gate capture");
    assert_eq!(bundle["active_tab"], "wt-clean");
    assert!(
        bundle["screen_text"]
            .as_str()
            .unwrap()
            .contains("*Clean WTs")
    );
    let events = bundle["events"].as_array().unwrap();
    assert!(
        events.iter().any(|e| e["kind"] == "http"),
        "expected HTTP events in capture: {events:?}"
    );
    assert!(
        events.iter().any(|e| e["kind"] == "script_step"),
        "expected script_step events in capture: {events:?}"
    );

    let jsonl = std::fs::read_to_string(&trace_path).unwrap();
    assert!(jsonl.lines().count() >= 3);
}

#[test]
fn rust_client_sdk_complex_flow_gate() {
    use vett_api::trace::{TraceKind, TraceSource};
    use vett_client::{Client, TraceTap};
    use vett_paths::Paths;

    let env = GateEnv::new();
    let (code, _) = env.json(&["status"]);
    assert_eq!(code, 0);

    let stale_wt = env.home.path().join("stale-wt");
    git(
        &env.repo,
        &[
            "worktree",
            "add",
            stale_wt.to_str().unwrap(),
            "-b",
            "stale-branch",
        ],
    );
    assert!(stale_wt.is_dir());
    // `execute_tab` only removes worktrees the daemon suggests as removable, so give the
    // stale branch a commit, merge it into main, and fake the remote-tracking ref.
    std::fs::write(stale_wt.join("stale.txt"), "stale\n").unwrap();
    git(&stale_wt, &["add", "."]);
    git(&stale_wt, &["commit", "-q", "-m", "stale work"]);
    git(
        &env.repo,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "merge stale",
            "stale-branch",
        ],
    );
    git(
        &env.repo,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );

    let paths = Paths::from_home(env.home.path());
    let tap = TraceTap::default();
    let client = Client::new(paths.socket()).with_trace(tap.clone());

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(assert_rust_sdk_flows(&client, &env.repo, &stale_wt));

    let events = tap.snapshot();
    assert!(events.iter().any(|e| matches!(
        &e.kind,
        TraceKind::Http { method, path, status: Some(200), .. }
            if method == "POST" && path.contains("/v1/worktrees/prune")
    )));
    assert!(
        events
            .iter()
            .any(|e| matches!(&e.source, TraceSource::Custom(s) if s == "rust-sdk"))
    );
}

async fn assert_rust_sdk_flows(client: &vett_client::Client, repo: &Path, stale_wt: &Path) {
    use vett_api::flow::{FlowAction, FlowRule, TabBaseView, TabSpec};
    use vett_api::trace::{TraceKind, TraceSource};

    let proj = client
        .register_project(repo.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(proj.name, "widget");

    // 1. Typed worktree flow: match clean non-main worktree -> prune it via execute_tab.
    let wt_tab = TabSpec {
        id: "stale-cleanup".into(),
        title: "Stale WTs".into(),
        position: None,
        base_view: TabBaseView::Worktrees,
        projects: vec!["widget".into()],
        query: "is:clean -kind:main".into(),
        rules: vec![FlowRule {
            name: "Stale non-main".into(),
            query: "is:idle".into(),
            action: Some(FlowAction::RemoveWorktree),
            prompt: None,
        }],
        shortcut: None,
        hidden: false,
    };
    let matched = client.match_worktrees(&wt_tab).await.unwrap();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].row.branch.as_deref(), Some("stale-branch"));

    let exec = client.execute_tab(&wt_tab, &[], false).await.unwrap();
    assert_eq!(exec.matched_count, 1);
    assert_eq!(exec.outcomes.len(), 1);
    assert_eq!(exec.outcomes[0].action, FlowAction::RemoveWorktree);
    assert!(!stale_wt.exists(), "stale worktree should be removed");
    assert_eq!(client.match_worktrees(&wt_tab).await.unwrap().len(), 0);

    // 2. Typed multi-rule PR flow (`OR` + status + prompt routing).
    let pr_tab = TabSpec {
        id: "pr-prep".into(),
        title: "PR Prep".into(),
        position: Some(1),
        base_view: TabBaseView::Prs,
        projects: vec!["acme/widget".into()],
        query: "is:ready".into(),
        rules: vec![
            FlowRule {
                name: "Conflicts".into(),
                query: "is:conflicting".into(),
                action: Some(FlowAction::Launch),
                prompt: Some("Resolve merge conflicts".into()),
            },
            FlowRule {
                name: "Changes Requested".into(),
                query: "review:changes_requested".into(),
                action: Some(FlowAction::Launch),
                prompt: Some("Address review notes".into()),
            },
        ],
        shortcut: None,
        hidden: false,
    };
    let prs = client.match_prs(&pr_tab).await.unwrap();
    assert_eq!(prs.len(), 2);
    assert_eq!(prs[0].row.number, 11);
    assert_eq!(prs[0].matched.rule_name.as_deref(), Some("Conflicts"));
    assert_eq!(prs[1].row.number, 12);
    assert_eq!(
        prs[1].matched.rule_name.as_deref(),
        Some("Changes Requested")
    );

    // 3. Emit a custom SDK trace event.
    client.record_trace(
        TraceSource::Custom("rust-sdk".into()),
        TraceKind::Custom {
            category: "sdk_check".into(),
            data: json!({ "pr_matches": prs.len() }),
        },
    );
}

#[test]
fn workflow_export_delete_import_and_switch_gate() {
    let env = GateEnv::new();
    let tab_file = env.home.path().join("tab-a.json");
    let export_file = env.home.path().join("exported-workflow.json");
    let second_file = env.home.path().join("second-workflow.json");

    std::fs::write(
        &tab_file,
        serde_json::to_vec_pretty(&json!({
            "id": "pr-attention",
            "title": "PR Attention",
            "position": 3,
            "base_view": "prs",
            "query": "is:conflicting OR review:changes_requested"
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. Add custom tab, save workflow `primary`, and export entire workflow JSON.
    env.vett()
        .args(["tab", "add", tab_file.to_str().unwrap()])
        .assert()
        .success();
    env.vett()
        .args(["workflow", "save", "primary"])
        .assert()
        .success();
    env.vett()
        .args(["workflow", "export", "--out", export_file.to_str().unwrap()])
        .assert()
        .success();

    // 2. Delete the custom tab and verify it is gone.
    env.vett()
        .args(["tab", "remove", "pr-attention"])
        .assert()
        .success();
    let list_after_del = env.vett().args(["--json", "tab", "list"]).output().unwrap();
    let listed: Value = serde_json::from_slice(&list_after_del.stdout).unwrap();
    assert_eq!(listed["tabs"].as_array().unwrap().len(), 0);

    // 3. Re-import exported workflow and verify `pr-attention` is restored identically.
    env.vett()
        .args(["workflow", "import", export_file.to_str().unwrap()])
        .assert()
        .success();
    let list_after_imp = env.vett().args(["--json", "tab", "list"]).output().unwrap();
    let listed: Value = serde_json::from_slice(&list_after_imp.stdout).unwrap();
    assert_eq!(listed["tabs"][0]["id"], "pr-attention");
    // Write-through emptied `primary` when the tab was removed; re-save the restored tabs.
    env.vett()
        .args(["workflow", "save", "primary"])
        .assert()
        .success();

    // 4. Import a second workflow named `triage` and switch back and forth between `primary` & `triage`.
    std::fs::write(
        &second_file,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "tabs": [{
                "id": "stale-wt",
                "title": "Stale Worktrees",
                "base_view": "worktrees",
                "query": "is:stale"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    env.vett()
        .args([
            "workflow",
            "import",
            second_file.to_str().unwrap(),
            "--name",
            "triage",
        ])
        .assert()
        .success();
    let list_triage = env.vett().args(["--json", "tab", "list"]).output().unwrap();
    let triage_v: Value = serde_json::from_slice(&list_triage.stdout).unwrap();
    assert_eq!(triage_v["tabs"][0]["id"], "stale-wt");

    env.vett()
        .args(["workflow", "switch", "primary"])
        .assert()
        .success();
    let list_primary = env.vett().args(["--json", "tab", "list"]).output().unwrap();
    let primary_v: Value = serde_json::from_slice(&list_primary.stdout).unwrap();
    assert_eq!(primary_v["tabs"][0]["id"], "pr-attention");
}

impl GateEnv {
    fn tabs_json(&self) -> PathBuf {
        self.home.path().join("config").join("tabs.json")
    }

    fn wf_dir(&self) -> PathBuf {
        self.home.path().join("config").join("workflows")
    }

    fn write_tab(&self, file: &str, id: &str) -> PathBuf {
        let path = self.home.path().join(file);
        let spec = json!({"id": id, "title": id, "base_view": "prs", "query": "is:open"});
        std::fs::write(&path, serde_json::to_vec_pretty(&spec).unwrap()).unwrap();
        path
    }

    fn add_tab(&self, id: &str) {
        let file = self.write_tab(&format!("{id}.json"), id);
        self.vett()
            .args(["tab", "add", file.to_str().unwrap()])
            .assert()
            .success();
    }

    fn tab_ids(path: &Path) -> Vec<String> {
        let v: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        v["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    }
}

#[test]
fn workflow_names_never_escape_the_workflows_dir() {
    let env = GateEnv::new();
    env.add_tab("a");

    // `../x` is normalized to a safe slug inside the workflows dir.
    env.vett()
        .args(["workflow", "save", "../x"])
        .assert()
        .success();
    assert!(env.wf_dir().join("x.json").is_file());
    assert!(!env.home.path().join("config").join("x.json").exists());

    // Names with no usable characters are rejected as usage errors.
    for bad in ["///", ""] {
        let (code, v) = env.json(&["workflow", "save", bad]);
        assert_ne!(code, 0, "name {bad:?} must be rejected");
        assert_eq!(v["error"]["code"], "usage", "name {bad:?}");
    }
    let entries: Vec<_> = std::fs::read_dir(env.wf_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(entries.iter().all(|n| n == "x.json" || n == ".active"));
}

#[test]
fn import_with_invalid_name_leaves_tabs_untouched() {
    let env = GateEnv::new();
    env.add_tab("keep");
    let before = std::fs::read(env.tabs_json()).unwrap();
    let incoming = env.write_tab("incoming.json", "other");

    let (code, v) = env.json(&[
        "workflow",
        "import",
        incoming.to_str().unwrap(),
        "--name",
        "///",
    ]);
    assert_ne!(code, 0);
    assert_eq!(v["error"]["code"], "usage");
    assert_eq!(std::fs::read(env.tabs_json()).unwrap(), before);
    assert!(!env.wf_dir().exists() || GateEnv::tab_ids(&env.tabs_json()) == ["keep"]);
}

#[test]
fn merge_import_reports_added_and_replaced() {
    let env = GateEnv::new();
    env.add_tab("dup");
    let cfg = env.home.path().join("merge.json");
    std::fs::write(
        &cfg,
        serde_json::to_vec(&json!({"version": 1, "tabs": [
            {"id": "dup", "title": "Changed", "base_view": "prs", "query": "is:draft"},
            {"id": "fresh", "title": "Fresh", "base_view": "prs", "query": "is:open"}
        ]}))
        .unwrap(),
    )
    .unwrap();

    let (code, v) = env.json(&["workflow", "import", cfg.to_str().unwrap(), "--merge"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["replaced"], 1);
    assert_eq!(v["added"], 1);
    assert_eq!(GateEnv::tab_ids(&env.tabs_json()), ["dup", "fresh"]);
}

#[test]
fn switch_refuses_unsaved_tabs_without_force() {
    let env = GateEnv::new();
    env.add_tab("saved");
    env.vett()
        .args(["workflow", "save", "base"])
        .assert()
        .success();
    // Leave the profile, then make tabs.json diverge from every saved profile.
    std::fs::remove_file(env.wf_dir().join(".active")).unwrap();
    env.add_tab("scratch");

    let (code, v) = env.json(&["workflow", "switch", "base"]);
    assert_ne!(code, 0);
    assert_eq!(v["error"]["code"], "usage");
    assert!(v["error"]["message"].as_str().unwrap().contains("--force"));
    assert_eq!(GateEnv::tab_ids(&env.tabs_json()), ["saved", "scratch"]);

    env.vett()
        .args(["workflow", "switch", "base", "--force"])
        .assert()
        .success();
    assert_eq!(GateEnv::tab_ids(&env.tabs_json()), ["saved"]);
}

#[test]
fn tab_remove_writes_through_to_active_profile() {
    let env = GateEnv::new();
    env.add_tab("one");
    env.add_tab("two");
    env.vett()
        .args(["workflow", "save", "live"])
        .assert()
        .success();

    env.vett().args(["tab", "remove", "one"]).assert().success();
    assert_eq!(GateEnv::tab_ids(&env.tabs_json()), ["two"]);
    assert_eq!(GateEnv::tab_ids(&env.wf_dir().join("live.json")), ["two"]);
}

#[test]
fn deleting_the_active_workflow_clears_the_marker() {
    let env = GateEnv::new();
    env.add_tab("one");
    env.vett()
        .args(["workflow", "save", "gone"])
        .assert()
        .success();
    assert!(env.wf_dir().join(".active").is_file());

    env.vett()
        .args(["workflow", "delete", "gone"])
        .assert()
        .success();
    assert!(!env.wf_dir().join(".active").exists());
    assert!(!env.wf_dir().join("gone.json").exists());
}

#[test]
fn workflow_list_survives_a_corrupt_tabs_file() {
    let env = GateEnv::new();
    env.add_tab("one");
    env.vett()
        .args(["workflow", "save", "ok"])
        .assert()
        .success();
    std::fs::write(env.tabs_json(), "{ not json").unwrap();

    env.vett().args(["workflow", "list"]).assert().success();
    env.vett()
        .args(["workflow", "switch", "ok"])
        .assert()
        .success();
    assert_eq!(GateEnv::tab_ids(&env.tabs_json()), ["one"]);
}
