use std::sync::Arc;

use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::{ItemKind, ItemState, LinkedPr};
use vett_core::ports::Store;
use vett_core::project::RepoSlug;
use vett_core::services::base::BaseService;
use vett_core::settings::AgentProfile;
use vett_testkit::builders::{forge_item, milestone, pr, project};
use vett_testkit::fakes::{FakeBaseAdvisor, FakeForge, FakeVcs, MemStore};

struct World {
    forge: Arc<FakeForge>,
    service: BaseService,
    project: vett_core::project::Project,
}

async fn world() -> World {
    let store = Arc::new(MemStore::default());
    let forge = Arc::new(FakeForge::with_user("me"));
    let vcs = Arc::new(FakeVcs::default());
    let project = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&project).await.unwrap();
    vcs.set_remote_branches("/src/widget", &["release/2.1", "main", "old"]);
    let service = BaseService::new(store, forge.clone(), vcs);
    World {
        forge,
        service,
        project,
    }
}

fn widget() -> RepoSlug {
    RepoSlug::new("acme", "widget")
}

#[tokio::test]
async fn without_an_issue_the_context_is_the_branches() {
    let w = world().await;
    let (p, ctx) = w.service.context(w.project.id, None).await.unwrap();
    assert_eq!(p.id, w.project.id);
    assert_eq!(ctx.default_branch, "main");
    assert_eq!(ctx.branches, ["release/2.1", "main", "old"]);
    assert!(ctx.issue.is_none() && ctx.linked_pr_bases.is_empty());
}

#[tokio::test]
async fn an_issue_brings_its_milestone_linked_and_milestone_pr_bases() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    let mut issue = forge_item("acme/widget", ItemKind::Issue, 40, "2026-11-01T00:00:00Z");
    issue.milestone = Some("v2.1".into());
    issue.body = "It crashes".into();
    w.forge.add_item(issue);
    w.forge.link_pr(
        "acme/widget",
        40,
        LinkedPr {
            number: 41,
            title: "Fix".into(),
            author: "a".into(),
            state: ItemState::Open,
            url: String::new(),
            base_ref: "release/2.1".into(),
            board_status: None,
        },
    );
    for (n, ms, base) in [
        (41, Some("v2.1"), "release/2.1"),
        (42, Some("v2.1"), "release/2.1"),
        (43, Some("v2.1"), "main"),
        (44, None, "main"),
    ] {
        let mut p = pr(
            "acme/widget",
            n,
            "a",
            ItemState::Open,
            "2026-11-01T00:00:00Z",
        );
        p.milestone = ms.map(str::to_string);
        p.base_ref = base.into();
        w.forge.add_pr(p);
    }
    let (_, ctx) = w
        .service
        .context(w.project.id, Some((widget(), 40)))
        .await
        .unwrap();
    let issue = ctx.issue.as_ref().unwrap();
    assert_eq!((issue.number, issue.body.as_str()), (40, "It crashes"));
    assert_eq!(ctx.milestone.as_deref(), Some("v2.1"));
    assert_eq!(ctx.linked_pr_bases, ["release/2.1"]);
    assert_eq!(
        ctx.milestone_pr_bases,
        [("main".to_string(), 1), ("release/2.1".to_string(), 1)]
    );

    // The forge failing on linked PRs leaves them out, nothing else.
    w.forge.fail_linked_prs();
    let (_, ctx) = w
        .service
        .context(w.project.id, Some((widget(), 40)))
        .await
        .unwrap();
    assert!(ctx.linked_pr_bases.is_empty(), "{:?}", ctx.linked_pr_bases);
    assert_eq!(ctx.milestone_pr_bases.len(), 2);
}

#[tokio::test]
async fn a_missing_issue_is_not_found() {
    let w = world().await;
    let e = w
        .service
        .context(w.project.id, Some((widget(), 9)))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("not found"), "{e}");
}

#[tokio::test]
async fn suggest_validates_the_answer() {
    let w = world().await;
    let (_, ctx) = w.service.context(w.project.id, None).await.unwrap();
    let advisor = FakeBaseAdvisor::default();
    advisor.answer("release/2.1", "the release line");
    let s = w
        .service
        .suggest(&advisor, &ctx, &AgentProfile::default())
        .await
        .unwrap();
    assert_eq!(s.base, "release/2.1");
    advisor.answer("nope", "x");
    let s = w
        .service
        .suggest(&advisor, &ctx, &AgentProfile::default())
        .await
        .unwrap();
    assert_eq!(s.base, "main");
    assert!(s.reason.contains("not a known branch"));
    advisor.fail(PortError::new(PortErrorKind::Missing, "no claude"));
    assert!(
        w.service
            .suggest(&advisor, &ctx, &AgentProfile::default())
            .await
            .is_err()
    );
    assert_eq!(advisor.asked().len(), 3);
}
