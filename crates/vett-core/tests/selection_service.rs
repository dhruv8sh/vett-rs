use std::sync::Arc;

use serde_json::json;
use vett_core::error::CoreError;
use vett_core::ids::ProjectId;
use vett_core::ports::Store;
use vett_core::selection::{
    ContextItem, ContextOrigin, Origin, Profile, ProfileName, SelectionRequest, WorkKind,
};
use vett_core::services::selection::SelectionService;
use vett_core::services::settings::SettingsService;
use vett_core::settings::Scope;
use vett_testkit::builders::project;
use vett_testkit::fakes::{FakeSelectionFiles, MemStore};

const ROOT: &str = "/src/widget";

struct H {
    files: Arc<FakeSelectionFiles>,
    settings: Arc<SettingsService>,
    service: SelectionService,
    widget: ProjectId,
}

async fn harness() -> H {
    let store = Arc::new(MemStore::default());
    let widget = project(1, "widget", ROOT, "acme/widget");
    store.insert_project(&widget).await.unwrap();
    let files = Arc::new(FakeSelectionFiles::default());
    let settings = Arc::new(SettingsService::new(store.clone(), files.clone()));
    let service = SelectionService::new(files.clone(), settings.clone(), store);
    H {
        files,
        settings,
        service,
        widget: widget.id,
    }
}

fn profile(name: &str, model: &str) -> Profile {
    let mut p = Profile::parse(name.parse::<ProfileName>().unwrap(), Origin::Project, "").unwrap();
    p.model = Some(model.into());
    p
}

#[tokio::test]
async fn project_default_profile_applies_and_flag_overrides() {
    let h = harness().await;
    h.files.add_profile(profile("strict", "opus"));
    h.settings
        .set(Scope::Project(h.widget), "profile.task", json!("strict"))
        .await
        .unwrap();

    let r = h
        .service
        .resolve(h.widget, WorkKind::Task, &SelectionRequest::default())
        .await
        .unwrap();
    assert_eq!(r.model.as_deref(), Some("opus"));
    assert_eq!(r.profile.unwrap().0.as_str(), "strict");

    let req = SelectionRequest {
        model: Some("haiku".into()),
        ..Default::default()
    };
    let r = h
        .service
        .resolve(h.widget, WorkKind::Task, &req)
        .await
        .unwrap();
    assert_eq!(r.model.as_deref(), Some("haiku"));
}

#[tokio::test]
async fn review_persona_setting_is_an_implicit_default() {
    let h = harness().await;
    h.files.add(ROOT, "a.md", "Be strict.");
    h.files.add_persona("a.md", "Be strict.");
    h.settings
        .set(Scope::Project(h.widget), "persona.review", json!("a.md"))
        .await
        .unwrap();

    let r = h
        .service
        .resolve(h.widget, WorkKind::Review, &SelectionRequest::default())
        .await
        .unwrap();
    assert_eq!(r.persona.as_ref().unwrap().path, "a.md");

    let prepared = h
        .service
        .prepare(h.widget, WorkKind::Review, &SelectionRequest::default())
        .await
        .unwrap();
    assert_eq!(prepared.persona_text.as_deref(), Some("Be strict."));
}

#[tokio::test]
async fn a_missing_default_profile_is_an_error_with_a_forget_hint() {
    let h = harness().await;
    h.settings
        .set(Scope::Project(h.widget), "profile.build", json!("gone"))
        .await
        .unwrap();

    let err = h
        .service
        .resolve(h.widget, WorkKind::Build, &SelectionRequest::default())
        .await
        .unwrap_err();
    match err {
        CoreError::Invalid { message, hint } => {
            assert_eq!(message, "profile.build names `gone`, which does not exist");
            assert!(hint.unwrap().contains("--forget"));
        }
        other => panic!("expected Invalid, got {other:?}"),
    }
}

#[tokio::test]
async fn total_size_over_limit_is_refused() {
    let h = harness().await;
    let big = "x".repeat(600 * 1024);
    h.files.add(ROOT, "p.md", &big);
    h.files.add(ROOT, "docs/c.md", &big);
    h.files.add_persona("p.md", &big);
    h.settings
        .set(Scope::Project(h.widget), "persona.review", json!("p.md"))
        .await
        .unwrap();
    h.settings
        .set(
            Scope::Project(h.widget),
            "context.review",
            json!(["docs/c.md"]),
        )
        .await
        .unwrap();

    let err = h
        .service
        .prepare(h.widget, WorkKind::Review, &SelectionRequest::default())
        .await
        .unwrap_err();
    match err {
        CoreError::Invalid { message, .. } => assert_eq!(
            message,
            "the persona and context files total 1200 KiB; the limit is 1024 KiB"
        ),
        other => panic!("expected Invalid, got {other:?}"),
    }
}

#[tokio::test]
async fn an_explicit_missing_profile_is_invalid_and_context_paths_are_normalised() {
    let h = harness().await;
    let req = SelectionRequest {
        profile: Some("nope".parse().unwrap()),
        ..Default::default()
    };
    let err = h
        .service
        .resolve(h.widget, WorkKind::Task, &req)
        .await
        .unwrap_err();
    assert!(matches!(&err, CoreError::Invalid { message, .. } if message.contains("`nope`")));

    let req = SelectionRequest {
        context: vec!["./docs/a.md".into(), "docs/a.md".into()],
        ..Default::default()
    };
    let r = h
        .service
        .resolve(h.widget, WorkKind::Task, &req)
        .await
        .unwrap();
    assert_eq!(
        r.context,
        vec![ContextItem::File {
            path: "docs/a.md".into(),
            origin: ContextOrigin::Flag
        }]
    );
}
