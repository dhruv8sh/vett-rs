//! `vett trust`, `vett run`, `vett lua ...`, `vett api stubs` and `vett journal`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;

use assert_cmd::Command;
use serde_json::Value;

struct Env {
    home: tempfile::TempDir,
    bin: PathBuf,
}

impl Env {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .prefix("vett")
            .tempdir_in("/tmp")
            .unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir_all(home.path().join("user")).unwrap();
        std::fs::create_dir(&bin).unwrap();
        // Nothing here may reach the real GitHub, notifications or sleep inhibitor.
        for (name, body) in [
            ("gh", "#!/bin/sh\necho 'fake gh: offline' >&2\nexit 1\n"),
            ("notify-send", "#!/bin/sh\nexit 0\n"),
            ("systemd-inhibit", "#!/bin/sh\ncat\n"),
        ] {
            let p = bin.join(name);
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { home, bin }
    }

    fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.home.path()).unwrap()
    }

    fn vett(&self) -> Command {
        let mut cmd = Command::cargo_bin("vett").unwrap();
        let user = self.home.path().join("user");
        cmd.env("VETT_HOME", self.home.path())
            .env("HOME", &user)
            .env("XDG_CONFIG_HOME", user.join(".config"))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.bin.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env_remove("VETT_RUNTIME_DIR")
            .env_remove("VETT_NO_AUTOSTART")
            .env_remove("VETT_TASK")
            .env("NO_COLOR", "1")
            .current_dir(self.home.path());
        cmd
    }

    fn out(&self, args: &[&str]) -> Output {
        self.vett().args(args).output().unwrap()
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.vett().arg("--json").args(args).output().unwrap();
        let v = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap(), v)
    }

    fn user_pkg(&self, name: &str, src: &str) {
        let dir = vett_paths::Paths::from_home(self.home.path())
            .lua_dir()
            .join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("init.luau"), src).unwrap();
        // The root file lists every package written so far.
        let lua = dir.parent().unwrap();
        let _ = std::fs::remove_file(lua.join(vett_lua::ROOT_FILE));
        vett_lua::rooted(lua);
    }

    /// Runs `args` until the daemon's scripts have loaded.
    fn json_when_loaded(&self, args: &[&str]) -> (i32, Value) {
        for _ in 0..100 {
            let (code, v) = self.json(args);
            if !(code == 7 && v["error"]["message"].as_str() == Some("scripts are still loading")) {
                return (code, v);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("scripts never loaded");
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.vett().args(["daemon", "stop"]).output();
    }
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn write(path: &Path, src: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, src).unwrap();
}

// ---- vett lua test ----

const TOOLS: &str = r#"
vett.fn.register("count", function(args)
    local prs = vett.pr.list({ repo = args.repo })
    return #prs.items
end)
return vett.package({
    name = "tools", version = "1.0.0", caps = { "forge_read", "store_write" },
    commands = {
        open_prs = { run = function(args)
            local prs = vett.pr.list({ repo = args.repo })
            return { count = #prs.items, first = prs.items[1] and prs.items[1].title }
        end },
        wipe = { run = function(args)
            return vett.review.delete({ key = args.key })
        end },
    },
})
"#;

const TOOLS_TEST: &str = r#"
local t = vett.test
t.fake("pr.list", function(args)
    return { items = { { title = "Fix " .. args.repo } } }
end)

t.case("commands use the fake", function()
    t.eq(t.run("open_prs", { repo = "a/b" }), { count = 1, first = "Fix a/b" })
    t.eq(t.calls("pr.list"), { { repo = "a/b" } })
end)

t.case("fns too, and calls reset per case", function()
    t.eq(t.call("tools.count", { repo = "x" }), 1)
    t.eq(#t.calls("pr.list"), 1)
end)

t.case("a fake set in a case lasts for the case", function()
    t.fake("pr.list", { items = {} })
    t.eq(t.run("open_prs", { repo = "a/b" }).count, 0)
end)

t.case("destructive calls need a person or confirm_free", function()
    local ok, e = pcall(t.run, "wipe", { key = "k" }, { unattended = true })
    t.ok(not ok, "unattended wipe ran")
    t.eq(vett.err(e).kind, "needs_confirmation")
    local p = t.run("wipe", { key = "k" }, { dry_run = true })
    t.eq(p.dry_run, true)
    t.eq(#t.journal(), 2)
end)

t.case("unknown primitives are refused with a suggestion", function()
    local ok, e = pcall(t.fake, "pr.lst", {})
    t.ok(not ok)
    t.ok(string.find(tostring(e), "pr.list", 1, true), tostring(e))
end)
"#;

const FAILING_TEST: &str = r#"
vett.test.fake("pr.list", { items = { { title = "real" } } })
vett.test.case("passes", function() vett.test.ok(true) end)
vett.test.case("shows a diff", function()
    vett.test.eq(vett.test.run("open_prs", { repo = "r" }), { count = 1, first = "expected" })
end)
vett.test.case("no fake", function()
    vett.test.run("wipe", { key = "k" })
end)
"#;

#[test]
fn lua_test_passes_with_fakes() {
    let env = Env::new();
    let pkg = env.root().join("pkgs/tools");
    write(&pkg.join("init.luau"), TOOLS);
    write(&pkg.join("tests/tools_test.luau"), TOOLS_TEST);
    let out = env.out(&["lua", "test", pkg.to_str().unwrap()]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(0), "{t}");
    assert!(t.contains("tools/tests/tools_test.luau"), "{t}");
    assert!(t.contains("✔ commands use the fake"), "{t}");
    assert!(t.contains("5 passed, 0 failed"), "{t}");
    // No daemon was needed.
    assert!(!env.home.path().join("run/vett.sock").exists());
}

#[test]
fn lua_test_reports_failures_with_diffs_and_exits_1() {
    let env = Env::new();
    let pkg = env.root().join("pkgs/tools");
    write(&pkg.join("init.luau"), TOOLS);
    write(&pkg.join("bad_test.luau"), FAILING_TEST);
    let out = env.out(&["lua", "test", env.root().join("pkgs").to_str().unwrap()]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(1), "{t}");
    assert!(t.contains("✔ passes"), "{t}");
    assert!(t.contains("✘ shows a diff"), "{t}");
    assert!(
        t.contains(r#"at .first: want "expected", got "real""#),
        "{t}"
    );
    assert!(
        t.contains("bad_test.luau:5"),
        "the failing line is named: {t}"
    );
    assert!(t.contains("no fake for this primitive"), "{t}");

    let (code, v) = env.json(&["lua", "test", pkg.to_str().unwrap()]);
    assert_eq!(code, 1);
    assert_eq!(v["passed"], 1);
    assert_eq!(v["failed"], 2);
    assert_eq!(v["files"][0]["cases"][1]["ok"], false);
}

#[test]
fn lua_test_reports_a_file_that_does_not_load() {
    let env = Env::new();
    let pkg = env.root().join("tools");
    write(&pkg.join("init.luau"), TOOLS);
    write(
        &pkg.join("x_test.luau"),
        "vett.test.case('a', function() end)\nlocal = 1\n",
    );
    let (code, v) = env.json(&["lua", "test", pkg.to_str().unwrap()]);
    assert_eq!(code, 1, "{v}");
    assert!(
        v["files"][0]["error"].as_str().unwrap().contains(":2"),
        "{v}"
    );
}

// ---- vett lua check ----

#[test]
fn lua_check_local_packages() {
    let env = Env::new();
    let good = env.root().join("tools");
    write(&good.join("init.luau"), TOOLS);
    let out = env.out(&["lua", "check", good.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    assert!(text(&out).contains("No problems"));

    let bad = env.root().join("bad");
    write(&bad.join("init.luau"), "return 1");
    write(&bad.join("ui/list.luau"), "local x = 1\nlocal = 2\n");
    let out = env.out(&["lua", "check", bad.to_str().unwrap()]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(1), "{t}");
    assert!(t.contains("error: bad/ui/list.luau:2:"), "{t}");

    let (code, v) = env.json(&[
        "lua",
        "check",
        good.to_str().unwrap(),
        bad.to_str().unwrap(),
    ]);
    assert_eq!(code, 1);
    assert_eq!(v["errors"], 1);
    assert_eq!(v["diagnostics"][0]["package"], "bad");

    let (code, v) = env.json(&["lua", "check", env.root().join("nothing").to_str().unwrap()]);
    assert_eq!(code, 3, "{v}");
}

/// A package that compiles but does not load (here a name that is not lowercase) is an
/// error: check loads packages, as the daemon would.
#[test]
fn lua_check_loads_the_manifest() {
    let env = Env::new();
    let pkg = env.root().join("shout");
    write(
        &pkg.join("init.luau"),
        r#"return vett.package({ name = "Shout", version = "1.0.0" })"#,
    );
    let out = env.out(&["lua", "check", pkg.to_str().unwrap()]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(1), "{t}");
    assert!(t.contains("Shout") && t.contains("[a-z]"), "{t}");
}

// ---- vett api stubs ----

#[test]
fn api_stubs_writes_declarations_without_a_daemon() {
    let env = Env::new();
    let file = env.root().join("vett.d.luau");
    let out = env.out(&["api", "stubs", "-o", file.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let stubs = std::fs::read_to_string(&file).unwrap();
    assert!(stubs.contains("declare vett"), "{stubs}");
    assert!(stubs.contains("list"), "{stubs}");
    assert!(!env.home.path().join("run/vett.sock").exists());
    let (code, v) = env.json(&["api", "stubs"]);
    assert_eq!(code, 0);
    assert!(v["stubs"].as_str().unwrap().contains("declare vett"));
}

// ---- vett trust ----

fn project(env: &Env) -> PathBuf {
    let root = env.root().join("proj");
    write(
        &root.join(".vett/lua/helper/init.luau"),
        r#"return vett.package({ name = "helper", version = "0.1.0",
            caps = { "fs_read", "exec" }, confirm_free = { "review.delete" },
            commands = { hi = { run = function() return "hi" end } } })"#,
    );
    root
}

#[test]
fn trust_shows_grants_lists_detects_changes_and_revokes() {
    let env = Env::new();
    let root = project(&env);
    let r = root.to_str().unwrap();

    let (code, v) = env.json(&["trust", r]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["status"], "untrusted");
    assert_eq!(v["packages"][0]["name"], "helper");
    assert_eq!(v["packages"][0]["needs_exec"], true);
    assert_eq!(
        v["packages"][0]["declared"],
        serde_json::json!(["fs_read", "exec"])
    );
    let human = text(&env.out(&["trust", r]));
    assert!(human.contains("not trusted"), "{human}");
    assert!(human.contains("--allow-exec"), "{human}");

    // Typos are refused with a suggestion.
    let (code, v) = env.json(&["trust", r, "--grant", "exce"]);
    assert_eq!(code, 2);
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("did you mean `exec`"),
        "{v}"
    );
    // Off a terminal, trusting needs --yes.
    let out = env.out(&["trust", r, "--grant", "exec"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("--yes"));

    let out = env.out(&[
        "trust",
        r,
        "--grant",
        "exec",
        "--allow-exec",
        "make",
        "--yes",
    ]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(0), "{t}");
    assert!(
        t.contains("helper 0.1.0: gets fs_read, exec"),
        "summary: {t}"
    );
    assert!(t.contains("not running"), "{t}");
    let store = vett_paths::Paths::from_home(env.home.path()).trust_file();
    assert!(store.exists());

    let (_, v) = env.json(&["trust", "--list"]);
    assert_eq!(v[0]["root"], r);
    assert_eq!(v[0]["status"], "trusted");
    assert_eq!(v[0]["entry"]["exec"], serde_json::json!(["make"]));
    let (_, v) = env.json(&["trust", r]);
    assert_eq!(v["status"], "trusted");

    // Any edit withdraws trust.
    write(
        &root.join(".vett/lua/helper/init.luau"),
        r#"return vett.package({ name = "helper", version = "0.1.1" })"#,
    );
    let (_, v) = env.json(&["trust", r]);
    assert_eq!(v["status"], "changed", "{v}");
    assert!(v["trusted_hash"].is_string());
    let (_, v) = env.json(&["trust", "--list"]);
    assert_eq!(v[0]["status"], "changed");

    let (code, v) = env.json(&["trust", r, "--revoke"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["action"], "revoked");
    assert_eq!(v["daemon"], "not_running");
    let (_, v) = env.json(&["trust", "--list"]);
    assert_eq!(v, serde_json::json!([]));
    let (code, _) = env.json(&["trust", r, "--revoke"]);
    assert_eq!(code, 3);
}

#[test]
fn trust_refuses_a_tree_that_is_not_valid_packages() {
    let env = Env::new();
    let root = project(&env);
    let r = root.to_str().unwrap();
    write(&root.join(".vett/lua/helper/broken.luau"), "local = 1\n");
    let (code, v) = env.json(&["trust", r, "--grant", "none", "--yes"]);
    assert_eq!(code, 2, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("valid packages")
    );
    std::fs::remove_file(root.join(".vett/lua/helper/broken.luau")).unwrap();

    write(&root.join(".vett/lua/stray.txt"), "x");
    let out = env.out(&["trust", r, "--grant", "none", "--yes"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("not part of a package"),
        "{}",
        text(&out)
    );
    std::fs::remove_file(root.join(".vett/lua/stray.txt")).unwrap();

    // Manifest errors count too.
    write(
        &root.join(".vett/lua/helper/init.luau"),
        r#"return vett.package({ name = "helper", version = "0.1.0", caps = { "exce" } })"#,
    );
    let (code, v) = env.json(&["trust", r, "--grant", "none", "--yes"]);
    assert_eq!(code, 2, "{v}");
}

// ---- vett run, vett journal, vett lua list/check/reload (with a daemon) ----

const DEMO: &str = r#"
return vett.package({
    name = "demo", version = "1.0.0", caps = { "store_write", "ui" },
    commands = {
        greet = { run = function(args) return "hello " .. tostring(args.name) .. " x" .. tostring(args.n) end },
        drop = { run = function(args)
            local ok, e = pcall(vett.review.delete, { key = args.key })
            return { ok = ok, kind = (not ok) and vett.err(e).kind or nil }
        end },
    },
})
"#;

#[test]
fn lua_sync_writes_first_party_packages_and_keeps_edits() {
    let env = Env::new();
    let lua = vett_paths::Paths::from_home(env.home.path()).lua_dir();
    let (code, v) = env.json(&["lua", "sync", "--dry-run"]);
    assert_eq!(code, 0, "{v}");
    assert!(!lua.join("init.luau").exists(), "dry run wrote files");
    let (code, v) = env.json(&["lua", "sync"]);
    assert_eq!(code, 0, "{v}");
    assert!(lua.join("init.luau").exists());
    assert!(lua.join("dashboard/init.luau").exists());
    std::fs::write(lua.join("dashboard/init.luau"), "-- mine").unwrap();
    let out = env.out(&["lua", "sync"]);
    assert!(
        text(&out).contains("kept your edit: dashboard/init.luau"),
        "{}",
        text(&out)
    );
    let out = env.out(&["lua", "sync", "--force", "dashboard"]);
    assert!(text(&out).contains("replaced your edit"), "{}", text(&out));
    let (code, v) = env.json(&["lua", "sync", "--force", "nope"]);
    assert_ne!(code, 0, "{v}");
    // `lua check` on the directory checks its packages, not the root file as one.
    let (code, v) = env.json(&["lua", "check", lua.to_str().unwrap()]);
    assert_eq!(code, 0, "{v}");
}

#[test]
fn run_previews_confirms_and_journals() {
    let env = Env::new();
    env.user_pkg("demo", DEMO);

    let (code, v) = env.json_when_loaded(&["run", "greet", "--arg", "name=ann", "--arg", "n=3"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"], "done");
    assert_eq!(v["result"], "hello ann x3");
    let out = env.out(&["run", "greet", "--args-json", r#"{"name":"bo","n":1}"#]);
    assert!(text(&out).contains("hello bo x1"), "{}", text(&out));

    // A preview changes nothing and shows the destructive call.
    let (code, v) = env.json(&["run", "drop", "--arg", "key=r1", "--dry-run"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"], "preview");
    assert_eq!(v["effects"][0]["primitive"], "review.delete");
    assert_eq!(v["effects"][0]["effect"], "destructive");
    let out = env.out(&["run", "drop", "--arg", "key=r1", "--dry-run"]);
    assert!(
        text(&out).contains("destructive review.delete"),
        "{}",
        text(&out)
    );

    // Off a terminal, a destructive command is refused.
    let out = env.out(&["run", "drop", "--arg", "key=r1"]);
    let t = text(&out);
    assert_eq!(out.status.code(), Some(4), "{t}");
    assert!(
        t.contains("needs confirmation") && t.contains("--yes"),
        "{t}"
    );

    // --yes is unattended: without confirm_free the destructive call still needs a person.
    let (code, v) = env.json(&["run", "drop", "--arg", "key=r1", "--yes"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outcome"], "done");
    assert_eq!(v["result"]["kind"], "needs_confirmation", "{v}");

    let (code, v) = env.json(&["journal"]);
    assert_eq!(code, 0);
    let entries = v.as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["primitive"] == "review.delete" && e["initiator"] == "unattended"),
        "{v}"
    );
    let out = env.out(&["journal", "--limit", "1"]);
    let t = text(&out);
    assert!(
        t.contains("SEQ") && t.contains("review.delete") && t.contains("demo"),
        "{t}"
    );
    assert_eq!(t.lines().count(), 2, "{t}");
    let last = entries.last().unwrap()["seq"].as_u64().unwrap();
    let (_, v) = env.json(&["journal", "--after", &last.to_string()]);
    assert_eq!(v, serde_json::json!([]));

    let (code, v) = env.json(&["run", "nope"]);
    assert_eq!(code, 3, "{v}");
}

#[test]
fn lua_list_check_and_reload_against_the_daemon() {
    let env = Env::new();
    env.user_pkg("demo", DEMO);
    let (code, v) = env.json_when_loaded(&["lua", "list"]);
    assert_eq!(code, 0, "{v}");
    let demo = v["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "demo")
        .unwrap()
        .clone();
    assert_eq!(demo["layer"], "user");
    assert_eq!(demo["commands"], serde_json::json!(["drop", "greet"]));
    let out = env.out(&["lua", "list"]);
    assert!(text(&out).contains("demo"), "{}", text(&out));

    let (code, v) = env.json(&["lua", "check"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["from"], "daemon");

    env.user_pkg("broken", "return vett.package({ name = 'broken' })");
    let (code, v) = env.json(&["lua", "reload"]);
    assert_eq!(code, 0, "{v}");
    let (code, v) = env.json(&["lua", "check"]);
    assert_eq!(code, 1, "{v}");
    assert!(v["errors"].as_u64().unwrap() >= 1);
}

#[test]
fn trust_reloads_a_running_daemon() {
    let env = Env::new();
    env.json_when_loaded(&["lua", "list"]);
    let root = project(&env);
    let (code, v) = env.json(&["trust", root.to_str().unwrap(), "--grant", "none", "--yes"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["daemon"], "reloaded");
}

// ---- help ----

#[test]
fn help_explains_unattended_runs_and_the_harness() {
    let env = Env::new();
    let run = text(&env.out(&["run", "--help"]));
    assert!(run.contains("confirm_free"), "{run}");
    assert!(run.contains("--args-json"), "{run}");
    let t = text(&env.out(&["lua", "test", "--help"]));
    assert!(t.contains("vett.test.fake"), "{t}");
    let tr = text(&env.out(&["trust", "--help"]));
    assert!(
        tr.contains("--allow-exec") && tr.contains("--revoke"),
        "{tr}"
    );
}
