//! Functions across packages and event hooks.

mod common;

use std::time::Duration;

use common::*;
use serde_json::json;
use vett_engine::{ErrKind, MAX_DEPTH, Mode};
use vett_lua::{CallOpts, DiagKind, Limits};

#[tokio::test]
async fn packages_call_each_other_through_the_host() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "math",
        r#"vett.fn.register("double", function(x) return x * 2 end)"#,
        "",
    );
    simple_pkg(
        d.path(),
        "user",
        r#"vett.fn.register("quad", function(x)
            return vett.fn.call("math.double", vett.fn.call("math.double", x))
        end)"#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("user.quad", json!(5), CallOpts::default())
            .await
            .unwrap(),
        json!(20)
    );
}

#[tokio::test]
async fn only_data_crosses_package_boundaries() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "a",
        r#"
        vett.fn.register("mutate", function(t) t.x = 99; t.nested.y = 1; return t end)
        vett.fn.register("give_fn", function() return function() end end)
        vett.fn.register("give_table_with_fn", function() return { f = print } end)
        "#,
        "",
    );
    simple_pkg(
        d.path(),
        "b",
        r#"
        vett.fn.register("check", function()
            local t = { x = 1, nested = { y = 0 } }
            local r = vett.fn.call("a.mutate", t)
            local ok, e = pcall(vett.fn.call, "a.mutate", { f = function() end })
            local ok2, e2 = pcall(vett.fn.call, "a.give_fn")
            return {
                orig_x = t.x, orig_y = t.nested.y, ret_x = r.x, same = rawequal(t, r),
                fn_arg = vett.err(e).kind, fn_ret = vett.err(e2).kind,
            }
        end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("b.check", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!({"orig_x": 1, "orig_y": 0, "ret_x": 99, "same": false,
               "fn_arg": "invalid_args", "fn_ret": "invalid_args"})
    );
    for f in ["a.give_fn", "a.give_table_with_fn"] {
        let e = h
            .call_fn(f, json!(null), CallOpts::default())
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrKind::InvalidArgs, "{f}: {e}");
        assert!(e.message.contains("must be data"), "{e}");
    }
}

#[tokio::test]
async fn unknown_functions_suggest_and_errors_are_typed() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "math",
        r#"
        vett.fn.register("double", function(x) return x * 2 end)
        vett.fn.register("boom", function() error("bad input") end)
        vett.fn.register("lookup", function() return vett.fn.call("math.dbl", 1) end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    let e = h
        .call_fn("math.doubel", json!(1), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::NotFound);
    assert!(e.message.contains("did you mean `math.double`"), "{e}");
    let e = h
        .call_fn("math.boom", json!(null), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::External);
    assert!(e.message.contains("math/init.luau:3: bad input"), "{e}");
    assert!(!e.retryable);
    // The NotFound from a nested call comes back typed.
    let e = h
        .call_fn("math.lookup", json!(null), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::NotFound);
}

#[tokio::test]
async fn registration_rules() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "dup",
        r#"
        vett.fn.register("x", function() end)
        vett.fn.register("x", function() end)
        "#,
        "",
    );
    simple_pkg(
        d.path(),
        "dup_manifest",
        r#"vett.fn.register("x", function() end)"#,
        "fns = { x = function() end }",
    );
    simple_pkg(
        d.path(),
        "badname",
        r#"vett.fn.register("Bad Name", function() end)"#,
        "",
    );
    simple_pkg(
        d.path(),
        "badhook",
        r#"vett.hook.on("", function() end)"#,
        "",
    );
    simple_pkg(
        d.path(),
        "via_manifest",
        "",
        r#"fns = { hi = function() return "hi" end }, hooks = { ping = function() return "pong" end }"#,
    );
    simple_pkg(
        d.path(),
        "own_ns",
        r#"vett.fn.register("own_ns.full", function() return 1 end)"#,
        "",
    );
    let h = user_host(d.path()).await;
    let failed: Vec<_> = h.diagnostics().into_iter().map(|d| d.package).collect();
    assert_eq!(failed, ["badhook", "badname", "dup", "dup_manifest"]);
    assert_eq!(h.fn_names(), ["own_ns.full", "via_manifest.hi"]);
    assert_eq!(
        h.call_fn("via_manifest.hi", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "hi"
    );
    assert_eq!(
        h.emit("ping", json!(null)).await[0].result,
        Ok(json!("pong"))
    );
}

#[tokio::test]
async fn hooks_run_in_load_order_and_failures_stay_isolated() {
    let first = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    simple_pkg(
        first.path(),
        "zz_first",
        r#"vett.hook.on("pr.opened", function(p) return "first:" .. p.n end)"#,
        "",
    );
    simple_pkg(
        user.path(),
        "a_user",
        r#"
        vett.hook.on("pr.opened", function(p) return "a1:" .. p.n end)
        vett.hook.on("pr.opened", function(p) error("hook broke") end)
        vett.hook.on("pr.opened", function(p) p.n = 999; return "a3:" .. p.n end)
        vett.hook.on("other", function() return "nope" end)
        "#,
        "",
    );
    simple_pkg(
        user.path(),
        "b_user",
        r#"vett.hook.on("pr.opened", function(p) return "b:" .. p.n end)"#,
        "",
    );
    let h = builder()
        .0
        .first_party_dir(first.path())
        .user_dir(&rooted(user.path()))
        .build()
        .await;
    assert_clean(&h);
    let out = h.emit("pr.opened", json!({"n": 7})).await;
    let summary: Vec<String> = out
        .iter()
        .map(|o| match &o.result {
            Ok(v) => format!("{}={}", o.package, v.as_str().unwrap()),
            Err(e) => format!("{}!{}", o.package, e.kind.as_str()),
        })
        .collect();
    // Each hook gets its own copy of the payload: a3's change is not seen by b.
    assert_eq!(
        summary,
        [
            "zz_first=first:7",
            "a_user=a1:7",
            "a_user!external",
            "a_user=a3:999",
            "b_user=b:7"
        ]
    );
    assert!(out.iter().all(|o| o.kind == "pr.opened"));
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].kind, DiagKind::Hook);
    assert!(diags[0].message.contains("hook broke"), "{diags:?}");
    assert_eq!(h.hooks().len(), 6);
    assert_eq!(out[2].to_json()["ok"], false);
    assert_eq!(out[0].to_json()["value"], "first:7");
}

#[tokio::test]
async fn hooks_that_trigger_themselves_stop_at_the_depth_limit() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "echo",
        r#"
        vett.hook.on("ping", function()
            local inner = vett.hook.emit("ping", {})
            return { depth = vett.t.whoami().depth, inner = inner }
        end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let out = h.emit("ping", json!(null)).await;
    let mut v = out[0].result.clone().unwrap();
    let mut levels = 0;
    loop {
        assert_eq!(v["depth"], levels);
        let inner = &v["inner"][0];
        if inner["ok"] == false {
            assert_eq!(inner["error"]["kind"], "budget", "{inner}");
            break;
        }
        v = inner["value"].clone();
        levels += 1;
    }
    // Hooks at depths 0..MAX_DEPTH ran; the one at MAX_DEPTH could not emit further.
    assert_eq!(levels + 1, u64::from(MAX_DEPTH));
}

#[tokio::test]
async fn self_recursive_functions_stop_at_the_depth_limit() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "rec",
        r#"vett.fn.register("again", function(n) return vett.fn.call("rec.again", n + 1) end)"#,
        "",
    );
    let h = user_host(d.path()).await;
    let e = h
        .call_fn("rec.again", json!(0), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::Budget);
    assert!(e.message.contains("call depth"), "{e}");
}

#[tokio::test]
async fn reentrant_chains_do_not_deadlock() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "a",
        r#"
        vett.fn.register("f", function() return "f(" .. vett.fn.call("b.g") .. ")" end)
        vett.fn.register("h", function() return "h" end)
        "#,
        "",
    );
    simple_pkg(
        d.path(),
        "b",
        r#"vett.fn.register("g", function() return "g(" .. vett.fn.call("a.h") .. ")" end)"#,
        "",
    );
    let limits = Limits {
        timeout: Duration::from_secs(5),
        ..Limits::default()
    };
    let h = user_host_with(d.path(), limits).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("a.f", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "f(g(h))"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_calls_are_serialized_per_package() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "ctr",
        r#"
        local n = 0
        vett.fn.register("bump", function()
            local before = n
            vett.t.sleep({ ms = 5 })
            n = before + 1
            return n
        end)
        vett.fn.register("get", function() return n end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let h = h.clone();
            tokio::spawn(async move {
                h.call_fn("ctr.bump", json!(null), CallOpts::default())
                    .await
                    .unwrap()
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    // Without per-package serialization the read-sleep-write would lose updates.
    assert_eq!(
        h.call_fn("ctr.get", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!(8)
    );
}

#[tokio::test]
async fn dry_run_emits_reach_hooks() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "w",
        r#"vett.hook.on("save", function() return vett.t.write({ text = "x" }) end)"#,
        r#"caps = { "store_write" }"#,
    );
    let h = user_host(d.path()).await;
    let out = h.emit_with("save", json!(null), Mode::DryRun).await;
    assert_eq!(out[0].result.clone().unwrap()["dry_run"], true);
    let out = h.emit("save", json!(null)).await;
    assert_eq!(out[0].result, Ok(json!("wrote x")));
}
