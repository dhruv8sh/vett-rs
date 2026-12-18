//! `vett capture list|last|open|dir` against an isolated `VETT_HOME` (no daemon involved).

use std::path::Path;

use assert_cmd::Command;
use serde_json::{Value, json};
use vett_api::trace::{CAPTURE_VERSION, CaptureBundle};
use vett_client::trace::save_bundle;

struct Env {
    home: tempfile::TempDir,
}

fn bundle(ms: u64, surface: &str, note: Option<&str>) -> CaptureBundle {
    CaptureBundle {
        version: CAPTURE_VERSION,
        created_at_ms: ms,
        surface: surface.into(),
        note: note.map(String::from),
        active_tab: Some("prs".into()),
        active_view: None,
        query: None,
        focused_projects: Vec::new(),
        events: Vec::new(),
        steps: Vec::new(),
        screen_text: None,
        screenshot_path: None,
        state_summary: json!({"rows": 3}),
    }
}

impl Env {
    fn new() -> Self {
        Self {
            home: tempfile::Builder::new()
                .prefix("vettcap")
                .tempdir_in("/tmp")
                .unwrap(),
        }
    }
    fn dir(&self) -> std::path::PathBuf {
        self.home.path().join("data").join("captures")
    }
    fn seed(&self) {
        let dir = self.dir();
        for (ms, surface, note) in [
            (1_000, "tui", Some("oldest")),
            (3_000, "gui", Some("newest")),
            (2_000, "tui", None),
        ] {
            save_bundle(&dir, None, &bundle(ms, surface, note)).unwrap();
        }
    }
    fn vett(&self, args: &[&str]) -> std::process::Output {
        Command::new(assert_cmd::cargo::cargo_bin("vett"))
            .env("VETT_HOME", self.home.path())
            .env("VETT_NO_AUTOSTART", "1")
            .env_remove("VETT_RUNTIME_DIR")
            .args(args)
            .output()
            .unwrap()
    }
    fn stdout(&self, args: &[&str]) -> String {
        let out = self.vett(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn list_is_newest_first_with_limit_and_json_paths() {
    let env = Env::new();
    env.seed();
    let v: Value = serde_json::from_str(&env.stdout(&["--json", "capture", "list"])).unwrap();
    assert_eq!(
        names(&v),
        [
            "capture-3000.json",
            "capture-2000.json",
            "capture-1000.json"
        ]
    );
    assert!(Path::new(v[0]["path"].as_str().unwrap()).is_absolute());
    assert_eq!(v[0]["surface"], "gui");
    let v: Value =
        serde_json::from_str(&env.stdout(&["--json", "capture", "list", "--limit", "2"])).unwrap();
    assert_eq!(names(&v).len(), 2);
    let text = env.stdout(&["capture", "list"]);
    assert!(text.contains("newest") && text.contains("capture-3000.json"));
}

#[test]
fn last_path_only_and_summary() {
    let env = Env::new();
    env.seed();
    let p = env.stdout(&["capture", "last", "--path-only"]);
    assert!(p.trim().ends_with("capture-3000.json"), "{p}");
    assert!(Path::new(p.trim()).is_absolute());
    let v: Value = serde_json::from_str(&env.stdout(&["--json", "capture", "last"])).unwrap();
    assert_eq!(v["note"], "newest");
    assert_eq!(v["state_summary"]["rows"], 3);
    assert!(v["path"].as_str().unwrap().ends_with("capture-3000.json"));
}

#[test]
fn open_resolves_index_name_and_rejects_traversal() {
    let env = Env::new();
    env.seed();
    let dry = |t: &[&str]| {
        let mut a = vec!["capture", "open", "--dry-run"];
        a.extend_from_slice(t);
        env.vett(&a)
    };
    let out = dry(&[]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("capture-3000.json"));
    let out = dry(&["3"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("capture-1000.json"));
    let out = dry(&["capture-2000"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("capture-2000.json"));
    assert!(!dry(&["../secret"]).status.success());
    assert!(!dry(&["a/b.json"]).status.success());
    assert!(!dry(&["9"]).status.success());
    assert!(!dry(&["capture-9999"]).status.success());
}

#[test]
fn empty_dir_message_and_not_found() {
    let env = Env::new();
    let text = env.stdout(&["capture", "list"]);
    assert!(text.contains("No captures yet in"), "{text}");
    let out = env.vett(&["capture", "last"]);
    assert!(!out.status.success());
    assert!(env.stdout(&["capture", "dir"]).trim().ends_with("captures"));
}

#[test]
fn invalid_files_are_skipped_with_warning() {
    let env = Env::new();
    env.seed();
    std::fs::write(env.dir().join("capture-5.json"), "{nope").unwrap();
    let out = env.vett(&["capture", "list"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning"));
}

fn raw_bundle(env: &Env, name: &str, json: &Value) -> std::path::PathBuf {
    let dir = env.dir();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, serde_json::to_vec_pretty(json).unwrap()).unwrap();
    path
}

#[test]
fn old_version_1_bundles_still_list_summarize_and_replay() {
    let env = Env::new();
    raw_bundle(
        &env,
        "capture-5.json",
        &json!({
            "version": 1, "created_at_ms": 5, "surface": "tui", "note": "legacy",
            "events": [
                {"seq":1,"at_ms":1,"source":"tui","kind":"input","surface":"tui","input":"2"},
                {"seq":2,"at_ms":2,"source":"tui","kind":"input","surface":"tui","input":"<text>"},
                {"seq":3,"at_ms":3,"source":"tui","kind":"http","method":"GET","path":"/x","duration_ms":1}
            ]
        }),
    );
    assert!(env.stdout(&["capture", "list"]).contains("capture-5.json"));
    assert!(env.stdout(&["capture", "last"]).contains("legacy"));
    let out = env.stdout(&["capture", "repro", "last"]);
    assert!(out.contains("replaying 1 step(s)"), "{out}");
    assert!(out.contains("skipped (cannot replay)"), "{out}");
    assert!(out.contains("no oracle fired"), "{out}");
}

#[test]
fn repro_minimizes_to_the_steps_that_trip_the_oracle() {
    let env = Env::new();
    let ev = |seq: u64, kind: Value| {
        let mut v = json!({"seq": seq, "at_ms": seq, "source": "tui"});
        v.as_object_mut()
            .unwrap()
            .extend(kind.as_object().unwrap().clone());
        v
    };
    // The unknown tab cannot be opened: the replay's script-error oracle fires on that step.
    let events = vec![
        ev(
            1,
            json!({"kind":"action","key":"j","action":"move_down","view":"dashboard"}),
        ),
        ev(
            2,
            json!({"kind":"action","key":"2","action":"switch_tab","view":"dashboard"}),
        ),
        ev(
            3,
            json!({"kind":"navigation","from":"dashboard","to":"prs","to_view":"prs"}),
        ),
        ev(
            4,
            json!({"kind":"action","key":"j","action":"move_down","view":"prs"}),
        ),
    ];
    raw_bundle(
        &env,
        "capture-9.json",
        &json!({
            "version": 2, "created_at_ms": 9, "surface": "tui", "events": events,
        }),
    );
    let out = env.stdout(&[
        "capture",
        "repro",
        "last",
        "--expect",
        "text that is never shown",
        "--minimize",
    ]);
    assert!(out.contains("oracle fired: expect-text-missing"), "{out}");
    assert!(out.contains("minimal failing steps (0 of"), "{out}");
    let v: Value = serde_json::from_str(&env.stdout(&[
        "--json",
        "capture",
        "repro",
        "last",
        "--expect",
        "zzz",
        "--minimize",
    ]))
    .unwrap();
    assert_eq!(v["oracle"]["name"], "expect-text-missing");
    assert_eq!(v["minimal_steps"].as_array().unwrap().len(), 0);
}
