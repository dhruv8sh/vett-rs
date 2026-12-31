use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use vett_core::error::CoreError;
use vett_core::ids::ProjectId;
use vett_core::ports::Store;
use vett_core::services::settings::SettingsService;
use vett_core::settings::{
    self, AgentClass, AgentProfile, Kind, ProfileOverride, SETTINGS, Scope, Source,
};
use vett_testkit::builders::project;
use vett_testkit::fakes::{FakeSelectionFiles, MemStore};

const ROOT: &str = "/src/widget";

struct H {
    store: Arc<MemStore>,
    guides: Arc<FakeSelectionFiles>,
    settings: SettingsService,
    widget: ProjectId,
}

async fn harness(config: &[(&str, Value)]) -> H {
    let store = Arc::new(MemStore::default());
    let widget = project(1, "widget", ROOT, "acme/widget");
    store.insert_project(&widget).await.unwrap();
    let guides = Arc::new(FakeSelectionFiles::default());
    let config: BTreeMap<String, Value> = config
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();
    let settings = SettingsService::new(store.clone(), guides.clone())
        .with_config(&config)
        .unwrap();
    H {
        store,
        guides,
        settings,
        widget: widget.id,
    }
}

impl H {
    fn project(&self) -> Scope {
        Scope::Project(self.widget)
    }
}

/// One value per kind that differs from the default, for every layer test.
fn other_value(kind: Kind, layer: u8) -> Value {
    match kind {
        Kind::Bool => json!(layer % 2 == 1),
        Kind::Int { min, .. } => json!(min + i64::from(layer)),
        Kind::Enum(choices) => json!(choices[usize::from(layer) % choices.len()]),
        Kind::Text => json!(format!("model-{layer}")),
        Kind::Command => json!(format!("prog --layer {layer}")),
        Kind::Files => json!([format!("docs/{layer}.md")]),
        Kind::Money => json!(f64::from(layer) + 1.5),
        Kind::Names => json!([format!("project-{layer}")]),
    }
}

#[tokio::test]
async fn every_setting_resolves_system_then_global_then_project_and_says_where_from() {
    let h = harness(&[]).await;
    for n in 1..=2 {
        h.guides.add(ROOT, &format!("docs/{n}.md"), "text");
    }
    for def in SETTINGS {
        if settings::global_only(def.key) {
            continue; // see explain_max_concurrent_is_global_only, default_projects_*
        }
        // System default, in both scopes.
        for scope in [Scope::Global, h.project()] {
            let r = h.settings.get(scope, def.key).await.unwrap();
            assert_eq!(r.source, Source::System, "{}", def.key);
            assert_eq!(r.value, def.default.value(), "{}", def.key);
        }
        // Enum values must differ from the default to tell the layers apart.
        let (g, p) = match def.kind {
            Kind::Enum(choices) => {
                let mut others = choices
                    .iter()
                    .filter(|c| json!(c) != def.default.value())
                    .map(|c| json!(c));
                let g = others.next().unwrap_or_else(|| def.default.value());
                (g.clone(), others.next().unwrap_or(g))
            }
            Kind::Bool => (json!(true), json!(false)),
            kind => (other_value(kind, 1), other_value(kind, 2)),
        };
        let r = h
            .settings
            .set(Scope::Global, def.key, g.clone())
            .await
            .unwrap();
        assert_eq!(
            (r.value.clone(), r.source),
            (g.clone(), Source::Global),
            "{}",
            def.key
        );
        let r = h.settings.get(h.project(), def.key).await.unwrap();
        assert_eq!(
            (r.value, r.source),
            (g.clone(), Source::Global),
            "{}",
            def.key
        );

        let r = h
            .settings
            .set(h.project(), def.key, p.clone())
            .await
            .unwrap();
        assert_eq!(
            (r.value, r.source),
            (p.clone(), Source::Project),
            "{}",
            def.key
        );
        assert_eq!(
            (r.inherited, r.inherited_source),
            (g.clone(), Source::Global)
        );
        // The global scope does not see the project's value.
        let r = h.settings.get(Scope::Global, def.key).await.unwrap();
        assert_eq!(r.source, Source::Global, "{}", def.key);

        // Unset: back one layer each time.
        let r = h.settings.unset(h.project(), def.key).await.unwrap();
        assert_eq!((r.value, r.source), (g, Source::Global), "{}", def.key);
        let r = h.settings.unset(Scope::Global, def.key).await.unwrap();
        assert_eq!((r.value, r.source), (def.default.value(), Source::System));
    }
}

#[tokio::test]
async fn config_toml_values_are_the_global_layer_below_stored_ones() {
    let h = harness(&[("apps.terminal", json!("kitty"))]).await;
    let r = h.settings.get(h.project(), "apps.terminal").await.unwrap();
    assert_eq!(
        (r.value, r.source, r.from_config),
        (json!("kitty"), Source::Global, true)
    );
    h.settings
        .set(Scope::Global, "apps.terminal", json!("foot"))
        .await
        .unwrap();
    let r = h.settings.get(h.project(), "apps.terminal").await.unwrap();
    assert_eq!((r.value, r.from_config), (json!("foot"), false));
    // Unsetting the stored value shows the config file's again.
    let r = h
        .settings
        .unset(Scope::Global, "apps.terminal")
        .await
        .unwrap();
    assert_eq!((r.value, r.from_config), (json!("kitty"), true));

    let bad = SettingsService::new(h.store.clone(), h.guides.clone())
        .with_config(&[("apps.terminal".to_string(), json!("'kitty"))].into());
    assert!(matches!(bad, Err(CoreError::Invalid { .. })));
}

#[tokio::test]
async fn project_file_is_the_project_layer_below_stored_values() {
    let h = harness(&[]).await;
    h.guides.add(
        ROOT,
        settings::PROJECT_FILE,
        "[agent.review]\nmodel = \"opus\"\n\n[context]\nreview = [\"docs/review.md\"]\n",
    );
    let r = h
        .settings
        .get(h.project(), "agent.review.model")
        .await
        .unwrap();
    assert_eq!(
        (r.value, r.source, r.from_config),
        (json!("opus"), Source::Project, true)
    );
    let (files, source) = h.settings.context_files(h.widget, "review").await.unwrap();
    assert_eq!(
        (files, source),
        (vec!["docs/review.md".to_string()], Source::Project)
    );
    // The profile follows the file: switching agent or model is a change to the file only.
    let p = h
        .settings
        .profile(Some(h.widget), AgentClass::Review)
        .await
        .unwrap();
    assert_eq!(p.model.as_deref(), Some("opus"));
    // The global scope never sees it.
    let r = h
        .settings
        .get(Scope::Global, "agent.review.model")
        .await
        .unwrap();
    assert_eq!(r.source, Source::System);

    // A stored project value wins; unsetting it shows the file's again.
    h.settings
        .set(h.project(), "agent.review.model", json!("haiku"))
        .await
        .unwrap();
    let r = h
        .settings
        .get(h.project(), "agent.review.model")
        .await
        .unwrap();
    assert_eq!((r.value, r.from_config), (json!("haiku"), false));
    let r = h
        .settings
        .unset(h.project(), "agent.review.model")
        .await
        .unwrap();
    assert_eq!((r.value, r.from_config), (json!("opus"), true));
}

#[tokio::test]
async fn project_file_names_the_default_profile() {
    let h = harness(&[]).await;
    h.guides.add(
        ROOT,
        settings::PROJECT_FILE,
        "[profile]\nreview = \"strict\"\n",
    );
    let r = h.settings.get(h.project(), "profile.review").await.unwrap();
    assert_eq!((r.value, r.from_config), (json!("strict"), true));
}

#[tokio::test]
async fn without_a_project_file_nothing_changes() {
    let h = harness(&[]).await;
    for def in SETTINGS {
        let r = h.settings.get(h.project(), def.key).await.unwrap();
        assert!(!r.from_config, "{}", def.key);
    }
}

#[tokio::test]
async fn project_file_problems_are_shown_not_fatal() {
    for (text, kept) in [
        ("[agent.launch]\npermission_mode = \"bypass\"\n", false),
        ("[ui]\ndefault_projects = [\"x\"]\n", false),
        ("[agent.review]\nmodle = \"opus\"\n", false),
        ("[agent.review]\neffort = \"enormous\"\n", false),
        ("not toml = = \n", false),
        // A profile setting names a profile; it is not a table of fields.
        ("[profile.review]\nagent = \"claude\"\n", false),
        ("[profile]\nreview = { agent = \"claude\" }\n", false),
        // A bad key leaves the good ones in the same file.
        ("[agent.review]\nmodel = \"opus\"\nmodle = \"x\"\n", true),
    ] {
        let h = harness(&[]).await;
        h.guides.add(ROOT, settings::PROJECT_FILE, text);
        // Every lookup still works, the profile and context too.
        let r = h
            .settings
            .get(h.project(), "agent.review.model")
            .await
            .unwrap();
        let want = if kept { json!("opus") } else { json!("") };
        assert_eq!(r.value, want, "{text}");
        let r = h
            .settings
            .get(h.project(), "agent.launch.permission_mode")
            .await
            .unwrap();
        assert_eq!(r.value, json!("default"), "{text}");
        h.settings
            .profile(Some(h.widget), AgentClass::Review)
            .await
            .unwrap();
        h.settings.context_files(h.widget, "review").await.unwrap();
        // The list says what was wrong, naming the file.
        let all = h.settings.list(h.project()).await.unwrap();
        assert_eq!(all.problems.len(), 1, "{text}: {:?}", all.problems);
        assert!(
            all.problems[0].contains(".vett/project.toml"),
            "{:?}",
            all.problems
        );
    }
}

#[tokio::test]
async fn an_unreadable_project_file_is_a_problem_not_an_error() {
    let h = harness(&[]).await;
    h.guides.fail_next_read(vett_core::error::PortError::new(
        vett_core::error::PortErrorKind::Invalid,
        "too large".to_string(),
    ));
    let all = h.settings.list(h.project()).await.unwrap();
    assert!(
        all.problems[0].contains("cannot be read"),
        "{:?}",
        all.problems
    );
}

#[test]
fn project_file_may_set_what_work_wants_not_permissions() {
    for key in [
        "context.review",
        "context.pr_create",
        "context.issue_create",
        "agent.review.agent",
        "agent.pr_issue.model",
        "agent.launch.effort",
        "agent.launch.launcher",
        "persona.review",
        "profile.review",
    ] {
        assert!(settings::project_file_allows(key), "{key}");
    }
    for key in [
        "agent.launch.permission_mode",
        "agent.launch.vscode_at_root",
        "ui.default_projects",
        "apps.terminal",
    ] {
        assert!(!settings::project_file_allows(key), "{key}");
    }
}

#[tokio::test]
async fn environment_defaults_are_null_with_a_hint() {
    let h = harness(&[]).await;
    for key in ["apps.editor", "apps.browser", "apps.terminal", "apps.shell"] {
        let r = h.settings.get(Scope::Global, key).await.unwrap();
        assert_eq!((r.value, r.source), (Value::Null, Source::System));
        assert!(r.def.default.env_hint().is_some());
    }
    let hint = settings::def("apps.editor").unwrap().default.env_hint();
    assert_eq!(hint, Some("$VISUAL, then $EDITOR, then vi"));
}

#[tokio::test]
async fn values_are_validated_and_strings_coerced() {
    let h = harness(&[]).await;
    let set = |key: &'static str, v: Value| {
        let s = &h.settings;
        async move { s.set(Scope::Global, key, v).await }
    };
    // Strings from the command line become the setting's type.
    assert_eq!(
        set("confirm.bulk", json!("off")).await.unwrap().value,
        json!(false)
    );
    assert_eq!(
        set("review.max_comments", json!("12")).await.unwrap().value,
        json!(12)
    );
    assert_eq!(
        set("context.launch", json!("a.md, b.md,,a.md"))
            .await
            .unwrap()
            .value,
        json!(["a.md", "b.md"])
    );
    assert_eq!(
        set("context.launch", json!("[\"c.md\"]"))
            .await
            .unwrap()
            .value,
        json!(["c.md"])
    );
    for (key, bad) in [
        ("confirm.bulk", json!("maybe")),
        ("confirm.bulk", json!(3)),
        ("review.max_comments", json!(0)),
        ("review.max_comments", json!(201)),
        ("review.max_comments", json!("lots")),
        ("refresh.forge_secs", json!(1)),
        ("agent.review.effort", json!("huge")),
        // The review and helper profiles always pass an effort.
        ("agent.review.effort", json!("")),
        ("agent.helper.agent", json!("codex")),
        ("agent.launch.permission_mode", json!("yolo")),
        ("agent.review.model", json!("two words")),
        (
            "agent.review.model",
            json!("--dangerously-skip-permissions"),
        ),
        ("apps.editor", json!("'unbalanced")),
        ("apps.editor", json!("")),
        ("apps.browser", json!(["firefox"])),
        // Globally there is no root: relative paths without `..` only.
        ("context.review", json!(["/etc/passwd"])),
        ("context.review", json!(["../outside.md"])),
        ("context.review", json!([""])),
        ("no.such.key", json!(true)),
    ] {
        let err = set(key, bad.clone()).await.unwrap_err();
        assert!(
            matches!(err, CoreError::Invalid { .. }),
            "{key} = {bad}: {err:?}"
        );
    }
    assert_eq!(
        set("agent.planning.effort", json!("")).await.unwrap().value,
        json!("")
    );
    assert_eq!(
        set("agent.launch.permission_mode", json!("acceptEdits"))
            .await
            .unwrap()
            .value,
        json!("acceptEdits")
    );
    assert_eq!(
        set("apps.editor", json!("code --wait"))
            .await
            .unwrap()
            .value,
        json!("code --wait")
    );
    assert_eq!(
        settings::split_command("emacsclient -t 'my file' \"$HOME\"").unwrap(),
        ["emacsclient", "-t", "my file", "$HOME"]
    );
}

#[tokio::test]
async fn project_files_are_checked_in_the_clone_and_stored_relative() {
    let h = harness(&[]).await;
    h.guides.add(ROOT, "docs/review.md", "rules");
    let r = h
        .settings
        .set(
            h.project(),
            "context.review",
            json!([format!("{ROOT}/docs/review.md"), "docs/review.md"]),
        )
        .await
        .unwrap();
    assert_eq!(r.value, json!(["docs/review.md"]));
    let err = h
        .settings
        .set(h.project(), "context.launch", json!(["missing.md"]))
        .await
        .unwrap_err();
    let CoreError::Port(e) = err else {
        panic!("expected a port error, got {err:?}");
    };
    assert!(e.message.contains("context.launch"), "{e}");
    // Nothing was stored.
    let r = h.settings.get(h.project(), "context.launch").await.unwrap();
    assert_eq!(r.source, Source::System);
    // An unknown project.
    let ghost = Scope::Project(ProjectId(uuid::Uuid::from_u128(99)));
    assert!(matches!(
        h.settings.set(ghost, "confirm.bulk", json!(true)).await,
        Err(CoreError::NotFound { .. })
    ));
    assert!(matches!(
        h.settings.list(ghost).await,
        Err(CoreError::NotFound { .. })
    ));
}

#[tokio::test]
async fn stored_values_that_no_longer_validate_are_ignored() {
    let h = harness(&[]).await;
    h.store
        .set_setting(Scope::Global, "review.max_comments", &json!("many"))
        .await
        .unwrap();
    h.store
        .set_setting(Scope::Global, "from.the.future", &json!(1))
        .await
        .unwrap();
    let r = h
        .settings
        .get(Scope::Global, "review.max_comments")
        .await
        .unwrap();
    assert_eq!((r.value, r.source), (json!(30), Source::System));
    assert_eq!(
        h.settings.list(Scope::Global).await.unwrap().settings.len(),
        SETTINGS.len()
    );
}

#[tokio::test]
async fn profiles_resolve_per_class_and_overrides_are_checked() {
    let h = harness(&[]).await;
    let review = h.settings.profile(None, AgentClass::Review).await.unwrap();
    assert_eq!(
        review,
        AgentProfile {
            agent: "claude".into(),
            model: None,
            effort: Some("medium".into()),
            permission_mode: None,
        }
    );
    let helper = h
        .settings
        .profile(Some(h.widget), AgentClass::Helper)
        .await
        .unwrap();
    assert_eq!(helper.effort.as_deref(), Some("low"));
    let launch = h.settings.profile(None, AgentClass::Launch).await.unwrap();
    assert_eq!(
        (launch.effort, launch.permission_mode.as_deref()),
        (None, Some("default"))
    );

    h.settings
        .set(h.project(), "agent.launch.model", json!("opus"))
        .await
        .unwrap();
    h.settings
        .set(Scope::Global, "agent.launch.permission_mode", json!("plan"))
        .await
        .unwrap();
    let launch = h
        .settings
        .profile(Some(h.widget), AgentClass::Launch)
        .await
        .unwrap();
    assert_eq!(launch.model.as_deref(), Some("opus"));
    assert_eq!(launch.permission_mode.as_deref(), Some("plan"));
    // Globally the project's model does not apply.
    let launch = h.settings.profile(None, AgentClass::Launch).await.unwrap();
    assert_eq!(launch.model, None);

    let over = ProfileOverride {
        agent: None,
        model: Some("haiku".into()),
        effort: Some("max".into()),
    };
    let p = review.clone().with(AgentClass::Review, &over).unwrap();
    assert_eq!(
        (p.model.as_deref(), p.effort.as_deref()),
        (Some("haiku"), Some("max"))
    );
    // An empty model override means the agent's default.
    let p = p
        .with(
            AgentClass::Review,
            &ProfileOverride {
                model: Some(String::new()),
                ..ProfileOverride::default()
            },
        )
        .unwrap();
    assert_eq!(p.model, None);
    assert!(
        review
            .with(
                AgentClass::Review,
                &ProfileOverride {
                    effort: Some("turbo".into()),
                    ..ProfileOverride::default()
                },
            )
            .is_err()
    );
}

#[tokio::test]
async fn deleting_a_project_deletes_its_settings() {
    let h = harness(&[]).await;
    h.settings
        .set(h.project(), "confirm.bulk", json!(false))
        .await
        .unwrap();
    assert!(h.store.delete_project(h.widget).await.unwrap());
    assert!(h.store.settings(h.project()).await.unwrap().is_empty());
}

#[tokio::test]
async fn keep_awake_is_a_toggle_that_defaults_to_while_busy() {
    let h = harness(&[]).await;
    let def = settings::find("power.keep_awake").unwrap();
    assert_eq!(def.section, settings::Section::Toggles);
    let got = h
        .settings
        .get(Scope::Global, "power.keep_awake")
        .await
        .unwrap();
    assert_eq!(
        (got.value, got.source),
        (json!("while_busy"), Source::System)
    );
    for mode in ["off", "while_busy", "always"] {
        h.settings
            .set(Scope::Global, "power.keep_awake", json!(mode))
            .await
            .unwrap();
    }
    assert!(matches!(
        h.settings
            .set(Scope::Global, "power.keep_awake", json!("sometimes"))
            .await,
        Err(CoreError::Invalid { .. })
    ));
}

#[tokio::test]
async fn setting_profile_review_clears_persona_review_at_the_same_scope() {
    let h = harness(&[]).await;
    let svc = &h.settings;
    let scope = h.project();
    svc.set(scope, "persona.review", json!(".vett/personas/strict.md"))
        .await
        .unwrap();
    let r = svc
        .set(scope, "profile.review", json!("strict"))
        .await
        .unwrap();
    assert_eq!(r.cleared, Some("persona.review"));
    assert_eq!(
        svc.get(scope, "persona.review").await.unwrap().value,
        json!("")
    );
    // Other scope untouched, and the reverse direction clears too.
    svc.set(
        Scope::Global,
        "persona.review",
        json!(".vett/prompts/review.md"),
    )
    .await
    .unwrap();
    let r = svc
        .set(scope, "persona.review", json!(".vett/personas/strict.md"))
        .await
        .unwrap();
    assert_eq!(r.cleared, Some("profile.review"));
    assert_eq!(
        svc.get(scope, "profile.review").await.unwrap().value,
        json!("")
    );
    assert_eq!(
        svc.get(Scope::Global, "persona.review")
            .await
            .unwrap()
            .value,
        json!(".vett/prompts/review.md")
    );
    // Nothing to clear: no report; an empty value clears nothing.
    let r = svc
        .set(Scope::Global, "profile.review", json!(""))
        .await
        .unwrap();
    assert_eq!(r.cleared, None);
    assert_eq!(
        svc.get(Scope::Global, "persona.review")
            .await
            .unwrap()
            .value,
        json!(".vett/prompts/review.md")
    );
}

#[test]
fn new_keys_exist_with_defaults() {
    for k in [
        "profile.task",
        "profile.review",
        "profile.build",
        "persona.review",
        "agent.build.agent",
        "agent.build.model",
        "agent.build.effort",
        "context.build",
        "explain.max_concurrent",
    ] {
        assert!(settings::def(k).is_some(), "{k}");
    }
}

#[tokio::test]
async fn profile_names_are_validated() {
    let h = harness(&[]).await;
    assert!(
        h.settings
            .set(h.project(), "profile.task", json!("a/b"))
            .await
            .is_err()
    );
    h.settings
        .set(h.project(), "profile.task", json!("fast-1"))
        .await
        .unwrap();
}

#[tokio::test]
async fn explain_max_concurrent_is_global_only() {
    let h = harness(&[]).await;
    assert!(matches!(
        h.settings
            .set(h.project(), "explain.max_concurrent", json!(2))
            .await,
        Err(CoreError::Invalid { .. })
    ));
    let r = h
        .settings
        .set(Scope::Global, "explain.max_concurrent", json!(4))
        .await
        .unwrap();
    assert_eq!(r.value, json!(4));
    assert!(
        h.settings
            .set(Scope::Global, "explain.max_concurrent", json!(17))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn default_projects_is_a_global_list_of_project_names() {
    let h = harness(&[]).await;
    let def = settings::find("ui.default_projects").unwrap();
    assert_eq!(def.section, settings::Section::Ui);
    let got = h.settings.get(Scope::Global, def.key).await.unwrap();
    assert_eq!((got.value, got.source), (json!([]), Source::System));
    // As the command line sends it: comma-separated, trimmed, each once.
    let set = h
        .settings
        .set(
            Scope::Global,
            def.key,
            json!(" widget, acme/gadget ,widget"),
        )
        .await
        .unwrap();
    assert_eq!(set.value, json!(["widget", "acme/gadget"]));
    let set = h
        .settings
        .set(Scope::Global, def.key, json!(["/src/x"]))
        .await
        .unwrap();
    assert_eq!(set.value, json!(["/src/x"]));
    for bad in [json!(3), json!([1]), json!(["a\u{202e}b"])] {
        assert!(
            matches!(
                h.settings.set(Scope::Global, def.key, bad.clone()).await,
                Err(CoreError::Invalid { .. })
            ),
            "{bad}"
        );
    }
    assert!(matches!(
        h.settings.set(h.project(), def.key, json!("widget")).await,
        Err(CoreError::Invalid { .. })
    ));
}
