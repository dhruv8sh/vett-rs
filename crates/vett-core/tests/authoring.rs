use std::sync::Arc;

use serde_json::json;
use vett_core::authoring::{Comparison, DraftRequest};
use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::forge::{BoardRef, ItemKind};
use vett_core::ports::{DraftWriter, Store, TaskStore};
use vett_core::project::{Project, RepoSlug};
use vett_core::services::authoring::{
    AuthoringService, CreateIssue, CreatePr, IssueOptions, LinkOutcome, PrOptions, WriterResult,
};
use vett_core::services::events::EventLog;
use vett_core::services::settings::SettingsService;
use vett_core::settings::{AgentProfile, Scope};
use vett_core::task::{Task, TaskStatus};
use vett_testkit::builders::{forge_item, label, milestone, project, task};
use vett_testkit::fakes::{
    FakeDraftWriter, FakeForge, FakeSelectionFiles, FakeVcs, FixedClock, ForgeEdit, MemStore,
    RecordingPublisher,
};

const ROOT: &str = "/src/widget";

struct World {
    store: Arc<MemStore>,
    forge: Arc<FakeForge>,
    vcs: Arc<FakeVcs>,
    guides: Arc<FakeSelectionFiles>,
    writer: Arc<FakeDraftWriter>,
    events: Arc<RecordingPublisher>,
    service: AuthoringService,
    project: Project,
    task: Task,
}

fn cmp(ahead: u32) -> Comparison {
    Comparison {
        base_rev: "base-sha".into(),
        ahead,
        stat: " src/lib.rs | 2 +-".into(),
        diff: "diff --git a/src/lib.rs b/src/lib.rs\n+fixed\n".into(),
        diff_truncated: false,
        commits: vec!["Fix the login\n\nIt crashed.".into()],
    }
}

async fn world_with(boards: &[(&str, BoardRef)]) -> World {
    let store = Arc::new(MemStore::default());
    let forge = Arc::new(FakeForge::with_user("me"));
    let vcs = Arc::new(FakeVcs::default());
    let guides = Arc::new(FakeSelectionFiles::default());
    let writer = Arc::new(FakeDraftWriter::default());
    let events = Arc::new(RecordingPublisher::default());
    let project = project(1, "widget", ROOT, "acme/widget");
    store.insert_project(&project).await.unwrap();
    let mut t = task(1, &project, "42-fix-login");
    t.name = "42-fix-login".into();
    store.insert_task(&t).await.unwrap();
    vcs.set_comparison(ROOT, &t.branch, cmp(2));
    let settings = Arc::new(SettingsService::new(store.clone(), guides.clone()));
    let log = Arc::new(EventLog::new(
        store.clone(),
        Arc::new(FixedClock::default()),
        events.clone(),
    ));
    let service = AuthoringService::new(
        store.clone(),
        store.clone(),
        forge.clone(),
        vcs.clone(),
        guides.clone(),
        settings,
        Arc::new(FixedClock::default()),
        log,
    )
    .with_board_prefs(
        boards
            .iter()
            .map(|(r, b)| (r.parse::<RepoSlug>().unwrap(), b.clone()))
            .collect(),
    );
    World {
        store,
        forge,
        vcs,
        guides,
        writer,
        events,
        service,
        project,
        task: t,
    }
}

async fn world() -> World {
    world_with(&[]).await
}

impl World {
    fn writer(&self) -> impl FnOnce() -> WriterResult + use<> {
        let w: Arc<dyn DraftWriter> = self.writer.clone();
        move || Ok(w)
    }

    fn kinds(&self) -> Vec<EventKind> {
        self.events.events().iter().map(|e| e.kind).collect()
    }
}

fn no_writer() -> WriterResult {
    Err(PortError::new(PortErrorKind::Missing, "no claude"))
}

#[tokio::test]
async fn a_branch_without_commits_ahead_is_refused() {
    let w = world().await;
    w.vcs.set_comparison(ROOT, &w.task.branch, cmp(0));
    let e = w
        .service
        .plan_pr(
            w.writer(),
            w.task.id,
            PrOptions::default(),
            &AgentProfile::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CoreError::Invalid { message, .. } if message.contains("no commits ahead")),
        "{e:?}"
    );
    let e = w
        .service
        .create_pr(
            w.task.id,
            CreatePr {
                title: "t".into(),
                ..CreatePr::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(e, CoreError::Invalid { .. }), "{e:?}");
    assert_eq!(w.vcs.pushes().len(), 0, "{:?}", w.vcs.pushes());
}

#[tokio::test]
async fn a_missing_branch_is_not_found() {
    let w = world().await;
    let mut t = task(2, &w.project, "gone");
    t.name = "gone".into();
    w.store.insert_task(&t).await.unwrap();
    let e = w
        .service
        .plan_pr(
            w.writer(),
            t.id,
            PrOptions::default(),
            &AgentProfile::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CoreError::Port(p) if p.kind == PortErrorKind::NotFound),
        "{e:?}"
    );
}

#[tokio::test]
async fn the_plan_gives_the_agent_the_diff_issue_template_and_guidance() {
    let w = world().await;
    let mut issue = forge_item("acme/widget", ItemKind::Issue, 42, "2026-11-01T00:00:00Z");
    issue.title = "Login crashes".into();
    issue.milestone = Some("v2.1".into());
    w.forge.add_item(issue);
    // The base's template wins over the task branch's (which files_at never reads).
    w.vcs.add_file(
        ROOT,
        "main",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "## What\n## Why",
    );
    w.vcs.add_file(
        ROOT,
        "vett/42-fix-login",
        ".github/pull_request_template.md",
        "evil",
    );
    w.guides.add(ROOT, "docs/pr.md", "Write short PRs.");
    w.store
        .set_setting(
            Scope::Project(w.project.id),
            "context.pr_create",
            &json!(["docs/pr.md"]),
        )
        .await
        .unwrap();
    w.writer.answer("Fix\u{202e} login", "Body");
    let profile = AgentProfile {
        agent: "claude".into(),
        model: Some("haiku".into()),
        effort: None,
        permission_mode: None,
    };
    let plan = w
        .service
        .plan_pr(w.writer(), w.task.id, PrOptions::default(), &profile)
        .await
        .unwrap();
    assert_eq!(plan.base, "main");
    assert_eq!(plan.ahead, 2);
    assert!(plan.generated);
    assert_eq!(plan.draft.title, "Fix login");
    assert_eq!(plan.draft.body, "Body\n\nCloses #42");
    assert_eq!(
        plan.issue.as_ref().unwrap().milestone.as_deref(),
        Some("v2.1")
    );
    assert_eq!(
        plan.template.as_deref(),
        Some(".github/PULL_REQUEST_TEMPLATE.md")
    );
    let asked = w.writer.asked();
    assert_eq!(asked.len(), 1);
    let (DraftRequest::PullRequest(ctx), guidance, p) = &asked[0] else {
        panic!("not a pull request: {:?}", asked[0].0);
    };
    assert_eq!(p.model.as_deref(), Some("haiku"));
    assert_eq!(guidance[0].content, "Write short PRs.");
    assert_eq!(ctx.head, "vett/42-fix-login");
    assert!(ctx.diff.contains("+fixed"));
    assert_eq!(ctx.issue.as_ref().unwrap().title, "Login crashes");
    assert_eq!(ctx.template.as_ref().unwrap().content, "## What\n## Why");
    assert_eq!(ctx.commits.len(), 1);
    // Nothing was changed.
    assert_eq!(w.vcs.pushes().len(), 0, "{:?}", w.vcs.pushes());
    assert_eq!(
        w.forge.created_prs().len(),
        0,
        "{:?}",
        w.forge.created_prs()
    );
    assert_eq!(w.events.events().len(), 0, "{:?}", w.events.events());
}

#[tokio::test]
async fn a_name_without_a_number_or_a_missing_issue_has_no_linked_issue() {
    let w = world().await;
    // Issue 42 does not exist.
    let plan = w
        .service
        .plan_pr(
            w.writer(),
            w.task.id,
            PrOptions::default(),
            &AgentProfile::default(),
        )
        .await
        .unwrap();
    assert!(plan.issue.is_none());
    assert!(!plan.draft.body.contains("Closes"), "{}", plan.draft.body);
}

#[tokio::test]
async fn a_given_body_closes_the_linked_issue() {
    let w = world().await;
    w.forge.add_item(forge_item(
        "acme/widget",
        ItemKind::Issue,
        42,
        "2026-11-01T00:00:00Z",
    ));
    let profile = AgentProfile::default();
    let plan = |body: &str| {
        w.service.plan_pr(
            no_writer,
            w.task.id,
            PrOptions {
                title: Some("My title".into()),
                body: Some(body.into()),
                ..PrOptions::default()
            },
            &profile,
        )
    };
    let p = plan("My body").await.unwrap();
    assert!(!p.generated);
    assert_eq!(p.draft.body, "My body\n\nCloses #42");
    // Already says so: left as is.
    let p = plan("Fixes it.\n\nCloses #42").await.unwrap();
    assert_eq!(p.draft.body, "Fixes it.\n\nCloses #42");
}

#[tokio::test]
async fn given_title_and_body_skip_the_agent() {
    let w = world().await;
    let plan = w
        .service
        .plan_pr(
            no_writer,
            w.task.id,
            PrOptions {
                base: Some("release/2.1".into()),
                title: Some("My title".into()),
                body: Some("My body".into()),
            },
            &AgentProfile::default(),
        )
        .await
        .unwrap();
    assert!(!plan.generated);
    assert_eq!(plan.base, "release/2.1");
    assert_eq!(
        (plan.draft.title.as_str(), plan.draft.body.as_str()),
        ("My title", "My body")
    );
    // Only the title given: the agent writes the body, without an agent it fails.
    let e = w
        .service
        .plan_pr(
            no_writer,
            w.task.id,
            PrOptions {
                title: Some("Mine".into()),
                ..PrOptions::default()
            },
            &AgentProfile::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(&e, CoreError::Port(p) if p.kind == PortErrorKind::Missing));
    let plan = w
        .service
        .plan_pr(
            w.writer(),
            w.task.id,
            PrOptions {
                title: Some("Mine".into()),
                ..PrOptions::default()
            },
            &AgentProfile::default(),
        )
        .await
        .unwrap();
    assert_eq!(plan.draft.title, "Mine");
    assert_eq!(plan.draft.body, "Generated body.");
}

#[tokio::test]
async fn an_empty_generated_title_is_invalid() {
    let w = world().await;
    w.writer.answer(" \u{200b} ", "body");
    let e = w
        .service
        .plan_pr(
            w.writer(),
            w.task.id,
            PrOptions::default(),
            &AgentProfile::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(e, CoreError::Invalid { .. }), "{e:?}");
}

#[tokio::test]
async fn create_pushes_opens_records_and_emits() {
    let w = world().await;
    let created = w
        .service
        .create_pr(
            w.task.id,
            CreatePr {
                base: None,
                title: "Fix login".into(),
                body: "Closes #42".into(),
                draft: true,
                milestone: Some("v2.1".into()),
                labels: vec!["bug".into()],
            },
        )
        .await
        .unwrap();
    assert_eq!(created.created.number, 101);
    assert_eq!(created.remote, "origin");
    assert!(created.warnings.is_empty(), "{:?}", created.warnings);
    assert_eq!(
        w.vcs.pushes(),
        [(ROOT.into(), "vett/42-fix-login".to_string())]
    );
    let (repo, pr) = &w.forge.created_prs()[0];
    assert_eq!(repo.to_string(), "acme/widget");
    assert_eq!(
        (pr.base.as_str(), pr.head.as_str()),
        ("main", "vett/42-fix-login")
    );
    assert!(pr.draft);
    let edits = w.forge.edits();
    assert!(
        matches!(&edits[0], ForgeEdit::Milestone { kind: ItemKind::Pr, number: 101, milestone: Some(m), .. } if m == "v2.1")
    );
    assert!(matches!(&edits[1], ForgeEdit::Labels { number: 101, .. }));
    let stored = w.store.get_task(w.task.id).await.unwrap().unwrap();
    assert_eq!(stored.pr_number, Some(101));
    assert_eq!(stored.status, TaskStatus::InReview);
    assert_eq!(created.task.status, TaskStatus::InReview);
    assert_eq!(w.kinds(), [EventKind::TaskUpdated, EventKind::PrCreated]);
    let moved = &w.events.events()[0].payload;
    assert_eq!(
        (moved["from"].as_str(), moved["to"].as_str()),
        (Some("planned"), Some("in_review"))
    );
    let payload = &w.events.events()[1].payload;
    assert_eq!(payload["number"], 101);
    assert_eq!(payload["head"], "vett/42-fix-login");
}

#[tokio::test]
async fn an_open_pr_for_the_head_is_a_conflict_with_its_url() {
    let w = world().await;
    w.forge.open_pr_for("acme/widget", "vett/42-fix-login", 9);
    let e = w
        .service
        .create_pr(
            w.task.id,
            CreatePr {
                title: "t".into(),
                ..CreatePr::default()
            },
        )
        .await
        .unwrap_err();
    let CoreError::Conflict { message, hint } = e else {
        panic!("{e:?}");
    };
    assert!(message.contains("already open"));
    assert_eq!(
        hint.as_deref(),
        Some("https://github.com/acme/widget/pull/9")
    );
    assert!(w.vcs.pushes().is_empty(), "nothing pushed");
}

#[tokio::test]
async fn a_rejected_push_is_a_conflict_and_nothing_is_opened() {
    let w = world().await;
    w.vcs.fail_next_push(PortError::new(
        PortErrorKind::Conflict,
        "! [rejected] (non-fast-forward)",
    ));
    let e = w
        .service
        .create_pr(
            w.task.id,
            CreatePr {
                title: "t".into(),
                ..CreatePr::default()
            },
        )
        .await
        .unwrap_err();
    let CoreError::Conflict { message, hint } = e else {
        panic!("{e:?}");
    };
    assert!(message.contains("rejected"), "{message}");
    assert!(hint.unwrap().contains("never force-pushes"));
    assert_eq!(
        w.forge.created_prs().len(),
        0,
        "{:?}",
        w.forge.created_prs()
    );
    assert_eq!(w.events.events().len(), 0, "{:?}", w.events.events());
}

#[tokio::test]
async fn a_failed_create_emits_nothing_more() {
    let w = world().await;
    let created = w
        .service
        .create_pr(
            w.task.id,
            CreatePr {
                title: "t".into(),
                labels: vec!["bug".into()],
                ..CreatePr::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(created.warnings.len(), 0, "{:?}", created.warnings);
    let mut t = task(3, &w.project, "other");
    t.name = "other".into();
    w.store.insert_task(&t).await.unwrap();
    w.vcs.set_comparison(ROOT, &t.branch, cmp(1));
    w.forge
        .fail_next_create(PortError::new(PortErrorKind::Unavailable, "down"));
    let e = w
        .service
        .create_pr(
            t.id,
            CreatePr {
                title: "t".into(),
                ..CreatePr::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(&e, CoreError::Port(p) if p.kind == PortErrorKind::Unavailable));
    // Only the first creation's: its task moved to in_review and its PR opened.
    assert_eq!(w.kinds(), [EventKind::TaskUpdated, EventKind::PrCreated]);
}

#[tokio::test]
async fn an_issue_plan_drafts_from_a_description_with_the_templates() {
    let w = world().await;
    w.vcs
        .add_file(ROOT, "main", ".github/ISSUE_TEMPLATE/bug.md", "## Steps");
    w.vcs
        .add_file(ROOT, "main", ".github/ISSUE_TEMPLATE/form.yml", "yaml");
    w.writer.answer("Crash on start", "## Steps\n1. start");
    let plan = w
        .service
        .plan_issue(
            w.writer(),
            w.project.id,
            IssueOptions {
                description: Some("it crashes when starting".into()),
                source: Some("From the review of …".into()),
                milestone: Some("v2.1".into()),
                ..IssueOptions::default()
            },
            &AgentProfile::default(),
        )
        .await
        .unwrap();
    assert!(plan.generated);
    assert_eq!(plan.draft.title, "Crash on start");
    assert_eq!(plan.templates, [".github/ISSUE_TEMPLATE/bug.md"]);
    let (DraftRequest::Issue(brief), _, _) = &w.writer.asked()[0] else {
        panic!("not an issue");
    };
    assert_eq!(brief.description, "it crashes when starting");
    assert_eq!(brief.milestone.as_deref(), Some("v2.1"));
    assert_eq!(brief.templates.len(), 1);
}

#[tokio::test]
async fn an_issue_plan_without_description_needs_a_title() {
    let w = world().await;
    let e = w
        .service
        .plan_issue(
            no_writer,
            w.project.id,
            IssueOptions::default(),
            &AgentProfile::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(e, CoreError::Invalid { .. }));
    let plan = w
        .service
        .plan_issue(
            no_writer,
            w.project.id,
            IssueOptions {
                title: Some("Plain".into()),
                ..IssueOptions::default()
            },
            &AgentProfile::default(),
        )
        .await
        .unwrap();
    assert!(!plan.generated);
    assert_eq!(plan.draft.title, "Plain");
    assert_eq!(w.writer.asked().len(), 0, "{:?}", w.writer.asked());
}

#[tokio::test]
async fn create_issue_checks_milestone_and_labels_exist() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    w.forge.add_label(label("acme/widget", "bug"));
    let issue = |milestone: Option<&str>, labels: &[&str]| CreateIssue {
        title: "Crash".into(),
        body: "b".into(),
        milestone: milestone.map(str::to_string),
        labels: labels.iter().map(|s| (*s).to_string()).collect(),
        ..CreateIssue::default()
    };
    let e = w
        .service
        .create_issue(w.project.id, issue(Some("v9"), &[]))
        .await
        .unwrap_err();
    assert!(matches!(&e, CoreError::Invalid { message, .. } if message.contains("v9")));
    let e = w
        .service
        .create_issue(w.project.id, issue(None, &["nope"]))
        .await
        .unwrap_err();
    assert!(matches!(&e, CoreError::Invalid { message, .. } if message.contains("nope")));
    assert_eq!(
        w.forge.created_issues().len(),
        0,
        "{:?}",
        w.forge.created_issues()
    );
    let created = w
        .service
        .create_issue(w.project.id, issue(Some("v2.1"), &["bug", "bug"]))
        .await
        .unwrap();
    assert_eq!(created.created.number, 101);
    assert!(created.board.is_none());
    let (_, sent) = &w.forge.created_issues()[0];
    assert_eq!(sent.labels, ["bug"]);
    assert_eq!(sent.milestone.as_deref(), Some("v2.1"));
    assert_eq!(w.kinds(), [EventKind::IssueCreated]);
}

#[tokio::test]
async fn a_new_issue_goes_on_the_configured_board_with_its_status() {
    let w = world_with(&[("acme/widget", BoardRef::Title("Roadmap".into()))]).await;
    w.forge
        .add_board("acme/widget", 3, "Roadmap", &["Todo", "In Progress"]);
    let board = w.service.board(w.project.id).await.unwrap().unwrap();
    assert_eq!(board.statuses, ["Todo", "In Progress"]);
    let e = w
        .service
        .create_issue(
            w.project.id,
            CreateIssue {
                title: "x".into(),
                status: Some("Done".into()),
                ..CreateIssue::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(&e, CoreError::Invalid { hint: Some(h), .. } if h.contains("Todo")));
    let created = w
        .service
        .create_issue(
            w.project.id,
            CreateIssue {
                title: "x".into(),
                status: Some("Todo".into()),
                ..CreateIssue::default()
            },
        )
        .await
        .unwrap();
    let b = created.board.unwrap();
    assert_eq!(
        (b.board.as_str(), b.status.as_deref(), b.error),
        ("Roadmap", Some("Todo"), None)
    );
    assert_eq!(
        w.forge.board_adds(),
        [(
            RepoSlug::new("acme", "widget"),
            created.created.url.clone(),
            Some("Todo".to_string())
        )]
    );
    // A failure to add it is reported, the issue stays created.
    w.forge
        .fail_board_add(PortError::new(PortErrorKind::Auth, "missing project scope"));
    let created = w
        .service
        .create_issue(
            w.project.id,
            CreateIssue {
                title: "y".into(),
                ..CreateIssue::default()
            },
        )
        .await
        .unwrap();
    assert!(
        created
            .board
            .unwrap()
            .error
            .unwrap()
            .contains("project scope")
    );
    assert_eq!(w.forge.created_issues().len(), 2);
}

#[tokio::test]
async fn a_status_without_a_board_is_invalid() {
    let w = world().await;
    assert!(w.service.board(w.project.id).await.unwrap().is_none());
    let e = w
        .service
        .create_issue(
            w.project.id,
            CreateIssue {
                title: "x".into(),
                status: Some("Todo".into()),
                ..CreateIssue::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(e, CoreError::Invalid { .. }));
}

#[tokio::test]
async fn a_new_issue_is_linked_to_its_parent_and_blockers_and_failures_are_reported() {
    let w = world().await;
    let created = w
        .service
        .create_issue(
            w.project.id,
            CreateIssue {
                title: "Child".into(),
                parent: Some(7),
                blocked_by: vec![9, 9, 10],
                ..CreateIssue::default()
            },
        )
        .await
        .unwrap();
    let n = created.created.number;
    let repo = RepoSlug::new("acme", "widget");
    assert_eq!(
        created.parent,
        Some(LinkOutcome {
            number: 7,
            error: None
        })
    );
    let blockers: Vec<u64> = created.blocked_by.iter().map(|l| l.number).collect();
    assert_eq!(blockers, [9, 10], "deduplicated");
    assert_eq!(
        w.forge.edits(),
        [
            ForgeEdit::Parent {
                repo: repo.clone(),
                child: n,
                parent: Some(7)
            },
            ForgeEdit::BlockedBy {
                repo: repo.clone(),
                number: n,
                by: 9,
                blocked: true
            },
            ForgeEdit::BlockedBy {
                repo: repo.clone(),
                number: n,
                by: 10,
                blocked: true
            },
        ]
    );
    // A link that fails is reported; the issue stays created.
    w.forge
        .fail_links(PortError::new(PortErrorKind::NotFound, "no issue #99"));
    let created = w
        .service
        .create_issue(
            w.project.id,
            CreateIssue {
                title: "y".into(),
                parent: Some(99),
                ..CreateIssue::default()
            },
        )
        .await
        .unwrap();
    assert!(
        created.parent.unwrap().error.unwrap().contains("#99"),
        "the error is reported"
    );
    assert_eq!(w.forge.created_issues().len(), 2);
}

#[tokio::test]
async fn context_files_must_be_readable() {
    let w = world().await;
    w.store
        .set_setting(
            Scope::Project(w.project.id),
            "context.issue_create",
            &json!(["gone.md"]),
        )
        .await
        .unwrap();
    let e = w
        .service
        .plan_issue(
            w.writer(),
            w.project.id,
            IssueOptions {
                description: Some("d".into()),
                ..IssueOptions::default()
            },
            &AgentProfile::default(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CoreError::Port(p) if p.message.contains("context.issue_create")),
        "{e:?}"
    );
}

#[tokio::test]
async fn the_issue_stored_on_the_task_is_the_one_the_pull_request_closes() {
    let w = world().await;
    w.forge.add_item(forge_item(
        "acme/widget",
        ItemKind::Issue,
        7,
        "2026-11-01T00:00:00Z",
    ));
    // Issue 42 (from the name) exists too: the stored link wins.
    w.forge.add_item(forge_item(
        "acme/widget",
        ItemKind::Issue,
        42,
        "2026-11-01T00:00:00Z",
    ));
    let mut t = task(3, &w.project, "fix-login-again");
    t.issue = Some(7);
    w.store.insert_task(&t).await.unwrap();
    w.vcs.set_comparison(ROOT, &t.branch, cmp(1));
    w.writer.answer("Fix login", "Body");
    let plan = w
        .service
        .plan_pr(
            w.writer(),
            t.id,
            PrOptions::default(),
            &AgentProfile::default(),
        )
        .await
        .unwrap();
    assert_eq!(plan.issue.as_ref().map(|i| i.number), Some(7));
    assert_eq!(plan.draft.body, "Body\n\nCloses #7");
}

#[tokio::test]
async fn a_task_created_from_a_pr_keeps_branch_base_for_plan_pr_and_create_pr() {
    let w = world().await;
    w.vcs.set_pr_head(ROOT, 7, "fork-pr-head-sha");
    let log = Arc::new(EventLog::new(
        w.store.clone(),
        Arc::new(FixedClock::default()),
        w.events.clone(),
    ));
    let ids = Arc::new(vett_testkit::fakes::SeqIds::default());
    // Skip `world()`'s task(1, ...) id so MemStore does not collide on TaskId.
    let _ = vett_core::ports::IdGen::new_uuid(ids.as_ref());
    let tasks = vett_core::services::tasks::TaskService::new(
        w.store.clone(),
        w.store.clone(),
        w.vcs.clone(),
        w.forge.clone(),
        Arc::new(FixedClock::default()),
        ids,
        log,
        std::path::PathBuf::from("/tmp/wt"),
    );
    let created_task = tasks
        .create(vett_core::services::tasks::NewTask {
            project: w.project.id,
            name: "Fix fork PR 7".into(),
            kind: vett_core::task::TaskKind::Dev,
            base: None,
            owned_paths: Vec::new(),
            priority: vett_core::task::TaskPriority::Normal,
            issue: None,
            pr: Some(7),
            adopt_pr: None,
        })
        .await
        .unwrap();
    assert_eq!(created_task.base, "main");
    assert_eq!(created_task.pr_number, None);

    w.vcs.set_comparison(ROOT, &created_task.branch, cmp(2));
    w.writer.answer("Fix PR 7", "Follow-up fix");
    let plan = w
        .service
        .plan_pr(
            w.writer(),
            created_task.id,
            PrOptions::default(),
            &AgentProfile::default(),
        )
        .await
        .unwrap();
    assert_eq!(plan.base, "main");

    let opened = w
        .service
        .create_pr(
            created_task.id,
            CreatePr {
                title: plan.draft.title,
                body: plan.draft.body,
                ..CreatePr::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(opened.base, "main");
    assert_eq!(opened.task.base, "main");
    assert_eq!(opened.task.pr_number, Some(opened.created.number));
    assert_ne!(opened.created.number, 7);
}
