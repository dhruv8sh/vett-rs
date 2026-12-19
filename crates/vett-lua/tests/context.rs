//! The call context primitives see: grant, initiator, dry-run, confirmation.

mod common;

use common::*;
use serde_json::json;
use vett_engine::{ErrKind, Initiator, Mode};
use vett_lua::CallOpts;

#[tokio::test]
async fn dry_run_reaches_primitives_and_scripts() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "notes",
        r#"
        vett.fn.register("save", function(text)
            return { dry = vett.dry_run(), result = vett.t.write({ text = text }) }
        end)
        vett.fn.register("relay", function(text) return vett.fn.call("notes.save", text) end)
        "#,
        r#"caps = { "store_write" }"#,
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let live = h
        .call_fn("notes.save", json!("hi"), CallOpts::default())
        .await
        .unwrap();
    assert_eq!(live, json!({"dry": false, "result": "wrote hi"}));
    let dry = CallOpts {
        mode: Mode::DryRun,
        ..CallOpts::default()
    };
    let out = h.call_fn("notes.save", json!("hi"), dry).await.unwrap();
    assert_eq!(
        out,
        json!({"dry": true, "result": {"dry_run": true, "preview": {"would_write": "hi"}}})
    );
    // Dry-run carries through nested function calls.
    let out = h.call_fn("notes.relay", json!("x"), dry).await.unwrap();
    assert_eq!(out["dry"], true);
}

#[tokio::test]
async fn grants_follow_the_manifest() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "can",
        r#"vett.fn.register("run", function() return vett.t.exec() end)"#,
        r#"caps = { "exec" }"#,
    );
    simple_pkg(
        d.path(),
        "cannot",
        r#"vett.fn.register("run", function() return vett.t.exec() end)"#,
        "",
    );
    // Before vett.package declares caps, nothing is granted.
    write_pkg(
        d.path(),
        "early",
        &[(
            "init.luau",
            r#"
            local ok, e = pcall(vett.t.exec)
            local early = vett.err(e).kind
            local m = vett.package{ name = "early", version = "1.0.0", caps = { "exec" } }
            local later = vett.t.exec()
            vett.fn.register("seen", function() return { early = early, later = later } end)
            return m
            "#,
        )],
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("can.run", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "ran"
    );
    let e = h
        .call_fn("cannot.run", json!(null), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::Denied);
    assert_eq!(e.missing, vett_engine::Caps::EXEC);
    assert_eq!(
        h.call_fn("early.seen", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!({"early": "denied", "later": "ran"})
    );
}

#[tokio::test]
async fn confirm_free_is_respected_only_for_listed_names() {
    let d = tempfile::tempdir().unwrap();
    let body = r#"
        vett.hook.on("cleanup", function(p) return vett.t.wipe({ path = p.path }) end)
        vett.fn.register("wipe", function(p) return vett.t.wipe({ path = p.path }) end)
    "#;
    simple_pkg(
        d.path(),
        "free",
        body,
        r#"caps = { "fs_write" }, confirm_free = { "t.wipe" }"#,
    );
    simple_pkg(d.path(), "strict", body, r#"caps = { "fs_write" }"#);
    let (b, counter) = builder();
    let h = b.user_dir(&rooted(d.path())).build().await;
    assert_clean(&h);
    let out = h.emit("cleanup", json!({"path": "/wt"})).await;
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].package, "free");
    assert_eq!(out[0].result, Ok(json!("wiped /wt")));
    assert_eq!(out[1].package, "strict");
    let e = out[1].result.clone().unwrap_err();
    assert_eq!(e.kind, ErrKind::NeedsConfirmation);
    assert_eq!(*e.preview.unwrap(), json!({"remove": "/wt"}));
    assert_eq!(counter.get(), 1);

    // Unattended runs need confirm_free too; a person does not.
    let unattended = CallOpts {
        initiator: Initiator::Unattended,
        mode: Mode::Live,
        trace: None,
    };
    let e = h
        .call_fn("strict.wipe", json!({"path": "/u"}), unattended)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::NeedsConfirmation);
    h.call_fn("strict.wipe", json!({"path": "/p"}), CallOpts::default())
        .await
        .unwrap();
    assert_eq!(counter.get(), 2);
}

#[tokio::test]
async fn confirm_free_must_name_a_destructive_primitive() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(d.path(), "bad", "", r#"confirm_free = { "t.write" }"#);
    simple_pkg(d.path(), "typo", "", r#"confirm_free = { "t.wpie" }"#);
    let h = user_host(d.path()).await;
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 2, "{diags:#?}");
    assert!(
        diags[0]
            .message
            .contains("`t.write` is write, not destructive"),
        "{diags:?}"
    );
    assert!(
        diags[1].message.contains("did you mean `t.wipe`"),
        "{diags:?}"
    );
    assert_eq!(h.packages().len(), 0);
}

#[tokio::test]
async fn initiator_and_depth_follow_the_chain() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "who",
        r#"
        vett.fn.register("me", function() return vett.t.whoami() end)
        vett.fn.register("via", function() return vett.fn.call("who.me") end)
        vett.hook.on("ev", function() return vett.fn.call("who.me") end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let me = h
        .call_fn("who.me", json!(null), CallOpts::default())
        .await
        .unwrap();
    assert_eq!(me["initiator"], "person");
    assert_eq!(me["mode"], "live");
    assert_eq!(me["depth"], 0);
    assert_eq!(me["package"], "who");
    let via = h
        .call_fn("who.via", json!(null), CallOpts::default())
        .await
        .unwrap();
    assert_eq!(via["depth"], 1);
    let ev = h.emit("ev", json!(null)).await;
    let v = ev[0].result.clone().unwrap();
    assert_eq!(v["initiator"], "hook");
    assert_eq!(v["depth"], 1);
}

/// Calls made with one trace id are the journal entries for that id, and nothing else's.
#[tokio::test]
async fn trace_ids_select_a_calls_journal_entries() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "notes",
        r#"vett.fn.register("save", function(text) return vett.t.write({ text = text }) end)"#,
        r#"caps = { "store_write" }"#,
    );
    let journal = std::sync::Arc::new(vett_engine::Journal::new(100));
    let h = builder()
        .0
        .journal(journal.clone())
        .user_dir(&rooted(d.path()))
        .build()
        .await;
    assert_clean(&h);
    let trace = h.new_trace();
    let dry = CallOpts {
        mode: Mode::DryRun,
        trace: Some(trace),
        ..CallOpts::default()
    };
    h.call_fn("notes.save", json!("a"), dry).await.unwrap();
    h.call_fn("notes.save", json!("b"), CallOpts::default())
        .await
        .unwrap();
    let mine = journal.for_trace(trace);
    assert_eq!(mine.len(), 1, "{mine:#?}");
    assert_eq!(mine[0].mode, Mode::DryRun);
    assert_eq!(journal.len(), 2);
    assert_ne!(h.new_trace(), trace);
}
