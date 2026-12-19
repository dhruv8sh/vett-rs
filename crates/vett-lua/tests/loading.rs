//! Loading packages: manifests, modules, `require`, diagnostics, exports.

mod common;

use common::*;
use serde_json::json;
use vett_engine::{Caps, ErrKind, Source};
use vett_lua::{CallOpts, DiagKind, EmbeddedFiles, ExportKind, Host, Layer, Severity};

#[tokio::test]
async fn loads_a_package_and_calls_its_function() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "greet",
        &[(
            "init.luau",
            r#"
            vett.fn.register("hello", function(args) return { msg = "hi " .. args.name } end)
            return vett.package{ name = "greet", version = "0.2.0", description = "says hi", caps = { "read" } }
            "#,
        )],
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let out = h
        .call_fn("greet.hello", json!({"name": "ada"}), CallOpts::default())
        .await
        .unwrap();
    assert_eq!(out, json!({"msg": "hi ada"}));
    let info = h.package("greet").unwrap();
    assert_eq!(info.version.to_string(), "0.2.0");
    assert_eq!(info.description.as_deref(), Some("says hi"));
    assert_eq!(info.layer, Layer::UserGlobal);
    assert_eq!(info.source, Source::UserGlobal);
    assert_eq!(info.declared, Caps::parse("read").unwrap());
    assert_eq!(info.granted, Caps::parse("read").unwrap());
    assert!(info.location.ends_with("greet"));
    assert_eq!(h.fn_names(), ["greet.hello"]);
    assert_eq!(h.packages().len(), 1);
}

#[tokio::test]
async fn broken_packages_do_not_stop_the_others() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "a_syntax",
        &[("init.luau", "local x = \n\nlocal = 3")],
    );
    write_pkg(
        d.path(),
        "b_runtime",
        &[(
            "init.luau",
            "local function f()\n  error('kaboom')\nend\nf()\nreturn 1",
        )],
    );
    write_pkg(
        d.path(),
        "c_manifest",
        &[(
            "init.luau",
            "return vett.package{ name = 'c_manifest', version = 'one' }",
        )],
    );
    write_pkg(d.path(), "d_noreturn", &[("init.luau", "local x = 1")]);
    write_pkg(
        d.path(),
        "e_other_table",
        &[(
            "init.luau",
            "local m = vett.package{ name = 'e_other_table', version = '1.0.0' }\nreturn {}",
        )],
    );
    write_pkg(d.path(), "f_noinit", &[("model.luau", "return 1")]);
    simple_pkg(
        d.path(),
        "z_good",
        "vett.fn.register('ok', function() return true end)",
        "",
    );
    let h = user_host(d.path()).await;
    assert_eq!(
        h.call_fn("z_good.ok", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!(true)
    );
    assert_eq!(h.packages().len(), 1);

    let diags = h.diagnostics();
    let by = |p: &str| {
        diags
            .iter()
            .find(|d| d.package == p)
            .unwrap_or_else(|| panic!("no diagnostic for {p}: {diags:#?}"))
    };
    let syntax = by("a_syntax");
    assert_eq!(syntax.kind, DiagKind::Syntax);
    assert_eq!(
        (syntax.file.as_deref(), syntax.line),
        (Some("init.luau"), Some(3))
    );

    let runtime = by("b_runtime");
    assert_eq!(runtime.kind, DiagKind::Runtime);
    assert_eq!(
        (runtime.file.as_deref(), runtime.line),
        (Some("init.luau"), Some(2))
    );
    assert!(runtime.message.contains("kaboom"), "{runtime:?}");
    let tb = runtime.traceback.as_deref().expect("traceback");
    assert!(tb.contains("b_runtime/init.luau"), "{tb}");

    let manifest = by("c_manifest");
    assert_eq!(manifest.kind, DiagKind::Manifest);
    assert!(
        manifest
            .message
            .contains("`version` `one` is not a semantic version"),
        "{manifest:?}"
    );
    assert_eq!(manifest.line, Some(1));

    let dd = by("d_noreturn");
    assert_eq!(dd.kind, DiagKind::Manifest);
    assert!(dd.message.contains("must return vett.package"), "{dd:?}");
    assert_eq!(by("e_other_table").kind, DiagKind::Manifest);
    let noinit = by("f_noinit");
    assert_eq!(
        (noinit.kind, noinit.severity),
        (DiagKind::Io, Severity::Warning)
    );
    assert!(diags.iter().all(|d| d.package != "z_good"));
}

#[tokio::test]
async fn manifest_name_must_match_directory() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(d.path(), "dir", &[("init.luau", &man("other", ""))]);
    let h = user_host(d.path()).await;
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1);
    assert!(
        diags[0]
            .message
            .contains("package name `other` must match its directory `dir`"),
        "{diags:?}"
    );
}

#[tokio::test]
async fn package_can_only_be_declared_once_and_only_while_loading() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "twice",
        &[(
            "init.luau",
            "vett.package{ name = 'twice', version = '1.0.0' }\nreturn vett.package{ name = 'twice', version = '1.0.0' }",
        )],
    );
    simple_pkg(
        d.path(),
        "late",
        r#"
        vett.fn.register("declare", function() return vett.package{ name = "late", version = "1.0.0" } end)
        vett.fn.register("register", function() vett.fn.register("more", function() end) end)
        vett.fn.register("hook", function() vett.hook.on("x", function() end) end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    let diags = h.diagnostics();
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert!(diags[0].message.contains("already called"), "{diags:?}");
    for f in ["late.declare", "late.register", "late.hook"] {
        let e = h
            .call_fn(f, json!(null), CallOpts::default())
            .await
            .unwrap_err();
        assert!(
            e.message.contains("only allowed while the package loads"),
            "{f}: {e}"
        );
    }
    assert_eq!(h.fn_names().len(), 3);
}

#[tokio::test]
async fn require_loads_package_modules_once() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "mods",
        &[
            (
                "model.luau",
                "loads = (loads or 0) + 1\nreturn { loads = loads }",
            ),
            ("ui/init.luau", "return { kind = 'ui index' }"),
            (
                "ui/list.luau",
                "local m = require('./model')\nreturn { kind = 'list', loads = m.loads }",
            ),
            ("side.luau", "side_effect = true"),
            (
                "init.luau",
                r#"
                local a = require("./model")
                local b = require("./model.luau")
                local ui = require("./ui")
                local list = require("./ui/list")
                local side = require("./side")
                vett.fn.register("report", function()
                    return {
                        same = rawequal(a, b), loads = loads, ui = ui.kind,
                        list = list.kind, list_loads = list.loads, side = side, side_effect = side_effect,
                    }
                end)
                return vett.package{ name = "mods", version = "1.0.0" }
                "#,
            ),
        ],
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let r = h
        .call_fn("mods.report", json!(null), CallOpts::default())
        .await
        .unwrap();
    assert_eq!(
        r,
        json!({"same": true, "loads": 1, "ui": "ui index", "list": "list", "list_loads": 1,
               "side": true, "side_effect": true})
    );
}

#[tokio::test]
async fn require_refuses_to_leave_the_package() {
    let d = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.luau"), "return 'secret'").unwrap();
    write_pkg(d.path(), "esc", &[("ok.luau", "return 'ok'")]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.path().join("secret.luau"),
        d.path().join("esc/leak.luau"),
    )
    .unwrap();
    let probe = r#"
        local function try(spec)
            local ok, e = pcall(require, spec)
            if ok then return "loaded: " .. tostring(e) end
            return tostring(e)
        end
        vett.fn.register("probe", function(spec) return try(spec) end)
    "#;
    simple_pkg(d.path(), "esc", probe, "");
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let probe = |spec: &'static str| {
        let h = h.clone();
        async move {
            h.call_fn("esc.probe", json!(spec), CallOpts::default())
                .await
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    assert_eq!(probe("./ok").await, "loaded: ok");
    assert!(probe("../x").await.contains("would leave the package"));
    assert!(
        probe("./a/../../x")
            .await
            .contains("would leave the package")
    );
    assert!(probe("/etc/passwd").await.contains("absolute paths"));
    assert!(probe("ok").await.contains("for this package's module"));
    assert!(
        probe("./missing")
            .await
            .contains("not found in the package")
    );
    let secret_path = outside.path().join("secret").display().to_string();
    assert!(probe_owned(&h, &secret_path).await.contains("absolute"));
    #[cfg(unix)]
    assert!(
        probe("./leak").await.contains("outside the package"),
        "{}",
        probe("./leak").await
    );
}

async fn probe_owned(h: &Host, spec: &str) -> String {
    h.call_fn("esc.probe", json!(spec), CallOpts::default())
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn require_cycles_and_failures_are_reported() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "cyc",
        &[
            ("a.luau", "return require('./b')"),
            ("b.luau", "return require('./a')"),
            ("init.luau", "require('./a')\nreturn 1"),
        ],
    );
    write_pkg(
        d.path(),
        "miss",
        &[("init.luau", "local x = 1\nrequire('./nope')\nreturn 1")],
    );
    write_pkg(
        d.path(),
        "retry",
        &[
            ("flaky.luau", "error('flaky module')"),
            (
                "init.luau",
                r#"
                local ok1 = pcall(require, "./flaky")
                local ok2, e2 = pcall(require, "./flaky")
                vett.fn.register("r", function() return { ok1 = ok1, ok2 = ok2, again = tostring(e2):find("flaky module") ~= nil } end)
                return vett.package{ name = "retry", version = "1.0.0" }
                "#,
            ),
        ],
    );
    let h = user_host(d.path()).await;
    let diags = h.diagnostics();
    let cyc = diags.iter().find(|d| d.package == "cyc").unwrap();
    assert_eq!(cyc.kind, DiagKind::Require);
    assert!(cyc.message.contains("require cycle"), "{cyc:?}");
    let miss = diags.iter().find(|d| d.package == "miss").unwrap();
    assert_eq!(miss.kind, DiagKind::Require);
    assert!(
        miss.message.contains("tried nope.luau, nope/init.luau"),
        "{miss:?}"
    );
    assert_eq!(miss.line, Some(2), "{miss:?}");
    // A module that failed is not cached: requiring it again runs it again.
    assert_eq!(
        h.call_fn("retry.r", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!({"ok1": false, "ok2": false, "again": true})
    );
}

#[tokio::test]
async fn embedded_first_party_packages_load() {
    let core = EmbeddedFiles::new("core")
        .with(
            "helpers.luau",
            "return { twice = function(x) return x * 2 end }",
        )
        .unwrap()
        .with(
            "init.luau",
            r#"
            local helpers = require("./helpers")
            vett.fn.register("twice", function(x) return helpers.twice(x) end)
            return vett.package{ name = "core", version = "1.0.0", caps = { "all" } }
            "#,
        )
        .unwrap();
    let h = builder().0.embedded([core]).build().await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("core.twice", json!(21), CallOpts::default())
            .await
            .unwrap(),
        json!(42)
    );
    let info = h.package("core").unwrap();
    assert_eq!(info.layer, Layer::FirstParty);
    assert_eq!(info.granted, Caps::all());
    assert_eq!(info.location, "<embedded>/core");
}

#[tokio::test]
async fn exports_are_readable_and_callable() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "ui",
        &[(
            "init.luau",
            r#"
            return vett.package{
                name = "ui", version = "1.0.0",
                tabs = {
                    prs = {
                        title = "Pull requests", columns = { "number", "title" },
                        view = function(snapshot) return { rows = #snapshot.rows, who = vett.t.whoami().initiator } end,
                        actions = { refresh = function() return "refreshed" end },
                    },
                },
                commands = { sync = function(args) return args.n + 1 end },
                views = { side = { width = 30 } },
            }
            "#,
        )],
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let tabs = h.exports(ExportKind::Tab);
    assert_eq!(tabs.len(), 1);
    assert_eq!(
        (tabs[0].name.as_str(), tabs[0].package.as_str()),
        ("prs", "ui")
    );
    let prs = h.export_json(ExportKind::Tab, "prs").unwrap();
    assert_eq!(prs["title"], "Pull requests");
    assert_eq!(prs["columns"], json!(["number", "title"]));
    assert!(
        prs.get("view").is_none_or(serde_json::Value::is_null),
        "{prs}"
    );
    assert_eq!(
        h.export_json(ExportKind::View, "side").unwrap(),
        json!({"width": 30})
    );
    assert_eq!(
        h.call_export(
            ExportKind::Tab,
            "prs",
            "view",
            json!({"rows": [1, 2, 3]}),
            CallOpts::default()
        )
        .await
        .unwrap(),
        json!({"rows": 3, "who": "person"})
    );
    assert_eq!(
        h.call_export(
            ExportKind::Tab,
            "prs",
            "actions.refresh",
            json!(null),
            CallOpts::default()
        )
        .await
        .unwrap(),
        "refreshed"
    );
    assert_eq!(
        h.call_export(
            ExportKind::Command,
            "sync",
            "",
            json!({"n": 1}),
            CallOpts::default()
        )
        .await
        .unwrap(),
        json!(2)
    );
    let e = h
        .call_export(
            ExportKind::Tab,
            "prs",
            "title",
            json!(null),
            CallOpts::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::NotFound);
    assert!(e.message.contains("is string, not a function"), "{e}");
    let e = h.export_json(ExportKind::Tab, "pr").unwrap_err();
    assert_eq!(e.kind, ErrKind::NotFound);
    assert!(e.message.contains("did you mean `prs`"), "{e}");
}

#[tokio::test]
async fn manifest_table_is_frozen_after_load() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "frozen",
        &[(
            "init.luau",
            r#"
            local m = vett.package{ name = "frozen", version = "1.0.0", tabs = { t = { n = 1 } } }
            vett.fn.register("tamper", function() return (pcall(function() m.tabs = {} end)) end)
            return m
            "#,
        )],
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("frozen.tamper", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!(false)
    );
}

#[tokio::test]
async fn logs_are_collected() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "logger",
        r#"
        vett.log("plain")
        vett.log("warn", "careful")
        local ok = pcall(vett.log, "loud", "x")
        vett.fn.register("ok", function() return ok end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let logs = h.logs();
    assert_eq!(logs.len(), 2);
    assert_eq!(
        (logs[0].level.as_str(), logs[0].message.as_str()),
        ("info", "plain")
    );
    assert_eq!(
        (logs[1].level.as_str(), logs[1].message.as_str()),
        ("warn", "careful")
    );
    assert_eq!(logs[1].package, "logger");
    assert_eq!(
        h.call_fn("logger.ok", json!(null), CallOpts::default())
            .await
            .unwrap(),
        json!(false)
    );
}

#[tokio::test]
async fn missing_directories_are_fine() {
    let h = builder()
        .0
        .user_dir(std::path::Path::new("/definitely/not/here"))
        .first_party_dir(std::path::Path::new("/nor/here"))
        .build()
        .await;
    assert_eq!(h.packages().len(), 0);
    assert!(h.no_root());
    let d = h.diagnostics();
    assert_eq!(d.len(), 1, "{d:#?}");
    assert!(d[0].message.contains("run `vett lua sync`"), "{d:#?}");
    let e = h
        .call_fn("x.y", json!(null), CallOpts::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::NotFound);
    assert_eq!(h.emit("nothing", json!(null)).await.len(), 0);
}

/// Views are named `<tab>.<surface>`; export calls take several arguments and path
/// segments that hold dots.
#[tokio::test]
async fn views_take_dotted_names_many_args_and_dotted_segments() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(
        d.path(),
        "v",
        "",
        r#"views = { ["items.tui"] = {
            render = function(model, state) return model.n + state.n end,
            keys = { ["."] = { run = function() return "dot" end } },
        } }"#,
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    let out = h
        .call_export_at(
            vett_lua::ExportKind::View,
            "items.tui",
            &["render".into()],
            vec![serde_json::json!({"n": 2}), serde_json::json!({"n": 3})],
            vett_lua::CallOpts::default(),
        )
        .await
        .unwrap();
    assert_eq!(out, serde_json::json!(5));
    let dot = h
        .call_export_at(
            vett_lua::ExportKind::View,
            "items.tui",
            &["keys".into(), ".".into(), "run".into()],
            vec![],
            vett_lua::CallOpts::default(),
        )
        .await
        .unwrap();
    assert_eq!(dot, serde_json::json!("dot"));
    // Dots stay out of other export names, and a view name has at most one.
    for bad in [
        r#"tabs = { ["a.b"] = {} }"#,
        r#"views = { ["a.b.c"] = {} }"#,
    ] {
        let d = tempfile::tempdir().unwrap();
        simple_pkg(d.path(), "w", "", bad);
        let h = user_host(d.path()).await;
        assert!(!h.diagnostics().is_empty(), "{bad} loaded");
    }
}

#[tokio::test]
async fn root_file_picks_and_orders_user_packages() {
    let d = tempfile::tempdir().unwrap();
    for n in ["a", "b", "c"] {
        simple_pkg(d.path(), n, "", "");
    }
    std::fs::write(
        d.path().join("init.luau"),
        r#"return { packages = { "c", "a", "ghost" }, exclude = { "b" }, tabs = { "x" } }"#,
    )
    .unwrap();
    let h = builder().0.user_dir(d.path()).build().await;
    let names: Vec<String> = h.packages().into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["c", "a"]);
    assert_eq!(h.root_tabs(), Some(&["x".to_owned()][..]));
    let msgs: Vec<String> = h.diagnostics().into_iter().map(|d| d.message).collect();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("`ghost`"), "{msgs:?}");
}

#[tokio::test]
async fn unlisted_user_package_warns_and_does_not_load() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(d.path(), "a", "", "");
    simple_pkg(d.path(), "b", "", "");
    std::fs::write(
        d.path().join("init.luau"),
        r#"return { packages = { "a" } }"#,
    )
    .unwrap();
    let h = builder().0.user_dir(d.path()).build().await;
    assert_eq!(h.packages().len(), 1);
    let msgs: Vec<String> = h.diagnostics().into_iter().map(|d| d.message).collect();
    assert!(msgs[0].contains("`b` is not in `packages`"), "{msgs:?}");
}

#[tokio::test]
async fn invalid_root_file_loads_nothing() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(d.path(), "a", "", "");
    std::fs::write(d.path().join("init.luau"), r"return { pkgs = {} }").unwrap();
    let h = builder().0.user_dir(d.path()).build().await;
    assert_eq!(h.packages().len(), 0);
    assert!(!h.no_root());
    assert!(h.diagnostics()[0].message.contains("unknown key `pkgs`"));
}

#[tokio::test]
async fn packages_require_other_packages_libraries() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "lib",
        &[
            ("init.luau", &man("lib", "")),
            (
                "lib.luau",
                "return { hi = function(n) return 'hi ' .. n end }",
            ),
            ("extra.luau", "return 7"),
        ],
    );
    simple_pkg(
        d.path(),
        "app",
        r#"
        local lib = require("@lib")
        local again = require("@lib")
        assert(lib == again, "cached")
        local n = require("@lib/extra")
        vett.fn.register("go", function() return lib.hi("x") .. n end)
        "#,
        "",
    );
    let h = user_host(d.path()).await;
    assert_clean(&h);
    assert_eq!(
        h.call_fn("app.go", json!(null), CallOpts::default())
            .await
            .unwrap(),
        "hi x7"
    );
}

#[tokio::test]
async fn requiring_a_missing_library_fails_the_package() {
    let d = tempfile::tempdir().unwrap();
    simple_pkg(d.path(), "app", r#"require("@nope")"#, "");
    let h = user_host(d.path()).await;
    assert!(h.package("app").is_none());
    let msgs: Vec<String> = h.diagnostics().into_iter().map(|d| d.message).collect();
    assert!(
        msgs.iter().any(|m| m.contains("no package `nope`")),
        "{msgs:?}"
    );
}

#[tokio::test]
async fn excluded_packages_cannot_be_required() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "lib",
        &[("init.luau", &man("lib", "")), ("lib.luau", "return 1")],
    );
    simple_pkg(d.path(), "app", r#"require("@lib")"#, "");
    std::fs::write(
        d.path().join("init.luau"),
        r#"return { packages = { "app" }, exclude = { "lib" } }"#,
    )
    .unwrap();
    let h = builder().0.user_dir(d.path()).build().await;
    assert!(h.package("app").is_none());
}

#[tokio::test]
async fn unlisted_libraries_can_be_required_without_loading() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "lib",
        &[("init.luau", &man("lib", "")), ("lib.luau", "return 5")],
    );
    simple_pkg(
        d.path(),
        "app",
        r#"local n = require("@lib"); vett.fn.register("n", function() return n end)"#,
        "",
    );
    std::fs::write(
        d.path().join("init.luau"),
        r#"return { packages = { "app" } }"#,
    )
    .unwrap();
    let h = builder().0.user_dir(d.path()).build().await;
    assert_clean(&h);
    assert!(h.package("lib").is_none());
    assert_eq!(
        h.call_fn("app.n", json!(null), CallOpts::default())
            .await
            .unwrap(),
        5
    );
}
