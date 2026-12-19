//! Isolation and budgets: what a package cannot reach, and how runaway code ends.

mod common;

use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use vett_engine::ErrKind;
use vett_lua::{CallOpts, DiagKind, Limits};

#[tokio::test]
async fn the_world_is_out_of_reach() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "box",
        r#"
        vett.fn.register("probe", function()
            return {
                io = io == nil,
                exec = os == nil or os.execute == nil,
                remove = os == nil or os.remove == nil,
                getenv = os == nil or os.getenv == nil,
                dofile = dofile == nil,
                loadfile = loadfile == nil,
            }
        end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let r = h
        .call_fn("box.probe", json!(null), CallOpts::default())
        .await
        .unwrap();
    for (k, v) in r.as_object().unwrap() {
        assert_eq!(v, &json!(true), "{k} is reachable");
    }
}

#[tokio::test]
async fn the_vett_table_and_builtins_are_frozen() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "tamper",
        r#"
        local function fails(f) return not pcall(f) end
        vett.fn.register("try", function()
            return {
                set_field = fails(function() vett.x = 1 end),
                replace_ns = fails(function() vett.t = {} end),
                replace_prim = fails(function() vett.t.whoami = function() end end),
                replace_fn = fails(function() vett.fn.call = nil end),
                replace_hook = fails(function() vett.hook.on = nil end),
                rawset_vett = fails(function() rawset(vett, "x", 1) end),
                string_lib = fails(function() string.len = nil end),
                still_works = vett.t.whoami().package == "tamper",
            }
        end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let r = h
        .call_fn("tamper.try", json!(null), CallOpts::default())
        .await
        .unwrap();
    for (k, v) in r.as_object().unwrap() {
        assert_eq!(v, &json!(true), "{k}");
    }
}

#[tokio::test]
async fn globals_of_one_package_are_invisible_to_another() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "a",
        r#"
        secret = 42
        shared_name = "a"
        vett.fn.register("get", function() return { secret = secret, name = shared_name } end)
        "#,
        "",
    );
    simple_pkg(
        d.path(),
        "b",
        r#"
        shared_name = "b"
        vett.fn.register("peek", function() return { secret = secret == nil, name = shared_name } end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("a.get", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!({"secret": 42, "name": "a"})
    );
    assert_eq!(
        h.call_fn("b.peek", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!({"secret": true, "name": "b"})
    );
}

fn tight() -> Limits {
    Limits {
        memory: 8 * 1024 * 1024,
        instructions: 200_000,
        timeout: Duration::from_secs(10),
    }
}

#[tokio::test]
async fn infinite_loops_end_with_a_budget_error() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "spin",
        r#"
        vett.fn.register("forever", function() while true do end end)
        vett.fn.register("sneaky", function()
            while true do pcall(function() while true do end end) end
        end)
        vett.fn.register("recurse", function()
            local function f() return f() + 1 end
            return f()
        end)
        vett.fn.register("ok", function() return "fine" end)
        "#,
        "",
    );
    let h = user_host_with(d.path(), tight()).await;
    assert_clean(&h);
    for f in ["spin.forever", "spin.sneaky"] {
        let start = Instant::now();
        let e = h
            .call_fn(f, json!(null), CallOpts::default())
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrKind::Budget, "{f}: {e}");
        assert!(e.message.contains("instruction budget"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    // Unbounded recursion ends too (stack overflow or budget), as a typed error.
    let e = h
        .call_fn("spin.recurse", json!(null), CallOpts::default())
        .await
        .unwrap_err();
    assert!(matches!(e.kind, ErrKind::Budget | ErrKind::External), "{e}");
    // The budget is per call: the package still works.
    assert_eq!(
        h.call_fn("spin.ok", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "fine"
    );
}

#[tokio::test]
async fn an_infinite_loop_at_load_is_a_budget_diagnostic() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(d.path(), "hang", &[("init.luau", "while true do end")]);
    simple_pkg(d.path(), "fine", "", "");
    let h = user_host_with(d.path(), tight()).await;
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].kind, DiagKind::Budget);
    assert_eq!(diags[0].package, "hang");
    assert!(h.package("fine").is_some());
}

#[tokio::test]
async fn memory_is_limited_per_package() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "neighbour",
        r#"vett.fn.register("ok", function() return 1 end)"#,
        "",
    );
    simple_pkg(
        d.path(),
        "hog",
        r#"
        vett.fn.register("grow", function()
            local keep = {}
            local i = 0
            while true do
                i += 1
                keep[i] = string.rep("x", 1024) .. i
            end
        end)
        vett.fn.register("after", function() return "ok" end)
        "#,
        "",
    );
    let limits = Limits {
        memory: 4 * 1024 * 1024,
        instructions: u64::MAX,
        timeout: Duration::from_secs(20),
    };
    let h = user_host_with(d.path(), limits).await;
    assert_clean(&h);
    let e = h
        .call_fn("hog.grow", json!(null), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::Budget, "{e}");
    assert!(e.message.contains("memory"), "{e}");
    assert_eq!(
        h.call_fn("hog.after", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "ok"
    );
    assert_eq!(
        h.call_fn("neighbour.ok", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!(1)
    );
}

#[tokio::test]
async fn sleeping_primitives_time_out() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "slow",
        r#"
        vett.fn.register("nap", function() return vett.t.sleep({ ms = 10000 }) end)
        vett.fn.register("spin", function() local x = 0 while true do x += 1 end end)
        vett.fn.register("budget", function() return vett.t.whoami().timeout_ms end)
        "#,
        "",
    );
    let limits = Limits {
        timeout: Duration::from_millis(300),
        instructions: u64::MAX,
        ..Limits::default()
    };
    let h = user_host_with(d.path(), limits).await;
    assert_clean(&h);
    for f in ["slow.nap", "slow.spin"] {
        let start = Instant::now();
        let e = h
            .call_fn(f, json!(null), CallOpts::default())
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrKind::Timeout, "{f}: {e}");
        assert!(e.retryable);
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{f} took {:?}",
            start.elapsed()
        );
    }
    // Primitives see the time left, not the full budget.
    let left = h
        .call_fn("slow.budget", json!(null), CallOpts::default())
        .await
        .unwrap();
    assert!(left.as_u64().unwrap() <= 300, "{left}");
}
