//! Project packages: loaded only when trusted and unchanged.

mod common;

use common::*;
use serde_json::json;
use vett_engine::{Caps, Source};
use vett_lua::{CallOpts, DiagKind, Layer, TrustStore};

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let lua = root.path().join(".vett/lua");
    simple_pkg(
        &lua,
        "proj",
        r#"
        vett.fn.register("who", function() return vett.t.whoami() end)
        vett.fn.register("run", function() return vett.t.exec() end)
        vett.fn.register("save", function() return vett.t.write({ text = "p" }) end)
        "#,
        r#"caps = { "read", "exec", "store_write" }"#,
    );
    root
}

fn store() -> (tempfile::TempDir, TrustStore) {
    let cfg = tempfile::tempdir().unwrap();
    let s = TrustStore::load(cfg.path().join("trust.json")).unwrap();
    (cfg, s)
}

#[tokio::test]
async fn untrusted_projects_do_not_load_at_all() {
    let root = project();
    let user = tempfile::tempdir().unwrap();
    simple_pkg(user.path(), "mine", "", "");
    let (_cfg, trust) = store();
    let h = builder()
        .0
        .user_dir(&rooted(user.path()))
        .project(root.path(), &trust)
        .build()
        .await;
    assert!(h.package("proj").is_none());
    assert!(h.package("mine").is_some());
    assert_eq!(h.fn_names().len(), 0);
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].kind, DiagKind::Untrusted);
    assert_eq!(diags[0].package, "proj");
    assert!(diags[0].message.starts_with("untrusted:"), "{diags:?}");
}

#[tokio::test]
async fn trusted_projects_load_with_the_granted_caps() {
    let root = project();
    let (_cfg, mut trust) = store();
    trust
        .trust(root.path(), Caps::EXEC, vec!["make".into()])
        .unwrap();
    let h = builder().0.project(root.path(), &trust).build().await;
    assert_clean(&h);
    let info = h.package("proj").unwrap();
    assert_eq!(info.layer, Layer::Project);
    assert!(matches!(info.source, Source::Project { .. }));
    assert_eq!(info.exec_allow, ["make"]);
    // Declared read+exec+store_write; the ceiling allows reads, trust adds exec only.
    assert!(info.granted.contains(Caps::EXEC | Caps::FORGE_READ));
    assert!(!info.granted.contains(Caps::STORE_WRITE));
    assert_eq!(
        h.call_fn("proj.run", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "ran"
    );
    let e = h
        .call_fn("proj.save", json!(null), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, vett_engine::ErrKind::Denied);
    let who = h
        .call_fn("proj.who", json!(null), CallOpts::default())
        .await
        .unwrap();
    assert!(
        !who["grant"]
            .as_array()
            .unwrap()
            .contains(&json!("store_write"))
    );
}

#[tokio::test]
async fn projects_changed_since_trust_do_not_load() {
    let root = project();
    let (_cfg, mut trust) = store();
    trust.trust(root.path(), Caps::all(), vec![]).unwrap();
    // Any change, even outside lua/, invalidates trust.
    std::fs::write(root.path().join(".vett/settings.toml"), "x = 1").unwrap();
    let h = builder().0.project(root.path(), &trust).build().await;
    assert!(h.package("proj").is_none());
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].kind, DiagKind::ChangedSinceTrust);
    assert!(
        diags[0].message.starts_with("changed since trust:"),
        "{diags:?}"
    );

    // Trusting again restores it.
    trust.trust(root.path(), Caps::all(), vec![]).unwrap();
    let h = builder().0.project(root.path(), &trust).build().await;
    assert_clean(&h);
    assert!(h.package("proj").is_some());
}

#[tokio::test]
async fn a_project_without_packages_needs_no_trust() {
    let root = tempfile::tempdir().unwrap();
    let (_cfg, trust) = store();
    let h = builder().0.project(root.path(), &trust).build().await;
    assert_clean(&h);
    assert_eq!(h.packages().len(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_project_packages_are_refused() {
    let elsewhere = tempfile::tempdir().unwrap();
    simple_pkg(elsewhere.path(), "ext", "", "");
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".vett/lua")).unwrap();
    std::os::unix::fs::symlink(
        elsewhere.path().join("ext"),
        root.path().join(".vett/lua/ext"),
    )
    .unwrap();
    let (_cfg, mut trust) = store();
    trust.trust(root.path(), Caps::all(), vec![]).unwrap();
    let h = builder().0.project(root.path(), &trust).build().await;
    assert!(h.package("ext").is_none());
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert!(
        diags[0].message.contains("may not be symlinks"),
        "{diags:?}"
    );
}

#[tokio::test]
async fn project_packages_may_override_user_packages_when_declared() {
    let user = tempfile::tempdir().unwrap();
    simple_pkg(
        user.path(),
        "mine",
        "",
        "tabs = { board = { by = \"user\" } }",
    );
    let root = tempfile::tempdir().unwrap();
    simple_pkg(
        &root.path().join(".vett/lua"),
        "proj",
        "",
        r#"overrides = { "tab:board" }, tabs = { board = { by = "project" } }"#,
    );
    let (_cfg, mut trust) = store();
    trust.trust(root.path(), Caps::empty(), vec![]).unwrap();
    let h = builder()
        .0
        .user_dir(&rooted(user.path()))
        .project(root.path(), &trust)
        .build()
        .await;
    assert_clean(&h);
    assert_eq!(
        h.export_json(vett_lua::ExportKind::Tab, "board").unwrap()["by"],
        "project"
    );
}

#[tokio::test]
async fn projects_may_require_user_libraries_but_not_the_reverse() {
    let root = tempfile::tempdir().unwrap();
    let lua = root.path().join(".vett/lua");
    write_pkg(
        &lua,
        "plib",
        &[("init.luau", &man("plib", "")), ("lib.luau", "return 'p'")],
    );
    simple_pkg(
        &lua,
        "proj",
        r#"local u = require("@ulib"); vett.fn.register("u", function() return u end)"#,
        "",
    );
    let user = tempfile::tempdir().unwrap();
    write_pkg(
        user.path(),
        "ulib",
        &[("init.luau", &man("ulib", "")), ("lib.luau", "return 'u'")],
    );
    simple_pkg(user.path(), "mine", r#"require("@plib")"#, "");
    let (_cfg, mut trust) = store();
    trust.trust(root.path(), Caps::empty(), vec![]).unwrap();
    let h = builder()
        .0
        .user_dir(&rooted(user.path()))
        .project(root.path(), &trust)
        .build()
        .await;
    assert_eq!(
        h.call_fn("proj.u", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "u"
    );
    assert!(h.package("mine").is_none());
    let msgs: Vec<String> = h.diagnostics().into_iter().map(|d| d.message).collect();
    assert!(msgs.iter().any(|m| m.contains("less trusted")), "{msgs:?}");
}
