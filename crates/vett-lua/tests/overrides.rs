//! Layers and overrides: later layers replace names only when they say so.

mod common;

use common::*;
use serde_json::json;
use vett_lua::{CallOpts, DiagKind, EmbeddedFiles, ExportKind, Host, Severity};

fn core() -> EmbeddedFiles {
    EmbeddedFiles::new("core")
        .with(
            "init.luau",
            r#"
            vett.fn.register("hello", function() return "core hello" end)
            vett.fn.register("other", function() return "core other" end)
            vett.hook.on("ev", function() return "core hook" end)
            return vett.package{
                name = "core", version = "1.0.0",
                tabs = { prs = { title = "core prs" }, builds = { title = "builds" } },
            }
            "#,
        )
        .unwrap()
}

async fn host(user: &std::path::Path) -> Host {
    builder()
        .0
        .embedded([core()])
        .user_dir(&rooted(user))
        .build()
        .await
}

#[tokio::test]
async fn silent_shadowing_is_a_load_error() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "mine",
        "",
        "tabs = { prs = { title = \"my prs\" } }",
    );
    let h = host(d.path()).await;
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].kind, DiagKind::Override);
    assert_eq!(diags[0].package, "mine");
    assert!(
        diags[0].message.contains(
            "`tab:prs` is already defined by package `core` (first-party); add \"tab:prs\" to `overrides`"
        ),
        "{diags:?}"
    );
    assert!(h.package("mine").is_none());
    assert_eq!(
        h.export_json(ExportKind::Tab, "prs").unwrap()["title"],
        "core prs"
    );
}

#[tokio::test]
async fn declared_overrides_replace_earlier_layers() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "mine",
        "",
        r#"overrides = { "tab:prs" }, tabs = { prs = { title = "my prs" } }"#,
    );
    let h = host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.export_json(ExportKind::Tab, "prs").unwrap()["title"],
        "my prs"
    );
    let tabs = h.exports(ExportKind::Tab);
    assert_eq!(
        tabs.iter()
            .map(|t| (t.name.as_str(), t.package.as_str()))
            .collect::<Vec<_>>(),
        [("builds", "core"), ("prs", "mine")]
    );
}

#[tokio::test]
async fn same_layer_packages_cannot_override_each_other() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(d.path(), "a", "", "tabs = { x = {} }");
    simple_pkg(
        d.path(),
        "b",
        "",
        r#"overrides = { "tab:x" }, tabs = { x = {} }"#,
    );
    let h = host(d.path()).await;
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].package, "b");
    assert!(
        diags[0]
            .message
            .contains("only packages from earlier layers can be overridden"),
        "{diags:?}"
    );
}

#[tokio::test]
async fn whole_packages_can_be_replaced() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "core",
        r#"vett.fn.register("hello", function() return "my hello" end)"#,
        r#"overrides = { "package:core" }"#,
    );
    let h = host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("core.hello", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "my hello"
    );
    // Everything the old package defined is gone.
    assert!(
        h.call_fn("core.other", json!(null), CallOpts::default())
            .await
            .is_err()
    );
    assert_eq!(h.exports(ExportKind::Tab).len(), 0);
    assert_eq!(h.emit("ev", json!(null)).await.len(), 0);
    assert_eq!(h.packages().len(), 1);
    assert_eq!(h.packages()[0].layer, vett_lua::Layer::UserGlobal);

    // Without the override the same name is an error.
    let d = tempfile::tempdir().unwrap();
    simple_pkg(d.path(), "core", "", "");
    let h = host(d.path()).await;
    let diags = h.diagnostics();
    assert!(
        diags[0]
            .message
            .contains("`package:core` is already defined"),
        "{diags:?}"
    );
    assert_eq!(
        h.call_fn("core.hello", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "core hello"
    );
}

#[tokio::test]
async fn functions_can_be_overridden_by_full_name() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "patch",
        r#"vett.fn.register("core.hello", function() return "patched hello" end)"#,
        r#"overrides = { "fn:core.hello" }"#,
    );
    simple_pkg(
        d.path(),
        "rogue",
        r#"vett.fn.register("core.other", function() return "hijacked" end)"#,
        "",
    );
    simple_pkg(
        d.path(),
        "phantom",
        r#"vett.fn.register("nobody.x", function() end)"#,
        r#"overrides = { "fn:nobody.x" }"#,
    );
    let h = host(d.path()).await;
    assert_eq!(
        h.call_fn("core.hello", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "patched hello"
    );
    assert_eq!(
        h.call_fn("core.other", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "core other"
    );
    let diags = h.diagnostics();
    let rogue = diags.iter().find(|d| d.package == "rogue").unwrap();
    assert!(
        rogue.message.contains("`fn:core.other` is already defined"),
        "{rogue:?}"
    );
    let phantom = diags.iter().find(|d| d.package == "phantom").unwrap();
    assert!(
        phantom
            .message
            .contains("no such function exists to override"),
        "{phantom:?}"
    );
}

#[tokio::test]
async fn unused_overrides_are_warnings() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "eager",
        "",
        r#"overrides = { "tab:nothing", "view:mine" }, views = { mine = {} }"#,
    );
    let h = host(d.path()).await;
    assert!(h.package("eager").is_some());
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 2, "{diags:#?}");
    assert!(diags.iter().all(|d| d.severity == Severity::Warning));
    assert!(
        diags[0].message.contains("this package does not define it"),
        "{diags:?}"
    );
    assert!(
        diags[1].message.contains("no earlier package defines it"),
        "{diags:?}"
    );
}
