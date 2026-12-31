//! `TaskService::prune_branches`: which local branches are safe to delete, which are kept
//! and why, and what happens to their tasks.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use vett_core::agent::AgentProcess;
use vett_core::forge::{ItemState, PullRequest};
use vett_core::ports::{Store, TaskStore};
use vett_core::services::branches::{BranchPruneOpts, BranchPruneReport};
use vett_core::services::events::EventLog;
use vett_core::services::forge_query::Scope;
use vett_core::services::tasks::TaskService;
use vett_core::task::{Task, TaskStatus};
use vett_testkit::builders::{pr, project, repo_info, task, worktree};
use vett_testkit::fakes::{
    FakeForge, FakeProcesses, FakeVcs, FixedClock, MemStore, RecordingPublisher, SeqIds,
};

const ROOT: &str = "/src/widget";

struct Harness {
    store: Arc<MemStore>,
    vcs: Arc<FakeVcs>,
    forge: Arc<FakeForge>,
    processes: FakeProcesses,
    tasks: TaskService,
    widget: vett_core::project::Project,
}

async fn harness() -> Harness {
    let store = Arc::new(MemStore::default());
    let vcs = Arc::new(FakeVcs::default());
    vcs.add_repo(ROOT, repo_info(ROOT, Some("acme/widget")));
    vcs.set_worktrees(ROOT, vec![worktree(ROOT, Some("main"))]);
    let widget = project(1, "widget", ROOT, "acme/widget");
    store.insert_project(&widget).await.unwrap();
    let clock = Arc::new(FixedClock::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        Arc::new(RecordingPublisher::default()),
    ));
    let forge = Arc::new(FakeForge::default());
    let processes = FakeProcesses::default();
    processes.set_agents(Vec::new());
    let tasks = TaskService::new(
        store.clone(),
        store.clone(),
        vcs.clone(),
        forge.clone(),
        clock,
        Arc::new(SeqIds::default()),
        events,
        PathBuf::from("/data/worktrees"),
    );
    Harness {
        store,
        vcs,
        forge,
        processes,
        tasks,
        widget,
    }
}

fn branch_pr(number: u64, state: ItemState, branch: &str) -> PullRequest {
    let mut p = pr("acme/widget", number, "me", state, "2026-12-01T00:00:00Z");
    p.head_ref = branch.to_string();
    p
}

fn agent(cwd: &str) -> AgentProcess {
    AgentProcess {
        pid: 7,
        parent: None,
        started: "2026-12-04T10:00:00Z".parse().unwrap(),
        cwd: PathBuf::from(cwd),
        vett_task: None,
        launcher: "claude".to_string(),
        status: None,
    }
}

impl Harness {
    async fn task(&self, n: u128, slug: &str, status: TaskStatus) -> Task {
        let mut t = task(n, &self.widget, slug);
        t.status = status;
        self.store.insert_task(&t).await.unwrap();
        t
    }

    async fn status(&self, t: &Task) -> TaskStatus {
        self.store.get_task(t.id).await.unwrap().unwrap().status
    }

    async fn prune(&self, opts: BranchPruneOpts) -> BranchPruneReport {
        self.tasks
            .prune_branches(Scope::All, &self.processes, &opts)
            .await
            .unwrap()
    }

    fn has(&self, branch: &str) -> bool {
        self.vcs.has_branch(ROOT, branch)
    }
}

fn deleted(r: &BranchPruneReport) -> Vec<(&str, &str)> {
    r.deleted
        .iter()
        .map(|d| (d.branch.as_str(), d.reason.as_str()))
        .collect()
}

fn skipped(r: &BranchPruneReport) -> Vec<(&str, &str, bool)> {
    r.skipped
        .iter()
        .map(|s| (s.branch.as_str(), s.reason.as_str(), s.forcible))
        .collect()
}

#[tokio::test]
async fn deletes_safe_branches_with_their_reason() {
    let h = harness().await;
    h.vcs.set_branch_stats(ROOT, "vett/pushed", 0, 3);
    h.vcs.set_branch_stats(ROOT, "vett/empty", 2, 0);
    h.vcs.set_branch_stats(ROOT, "vett/merged", 4, 4);
    h.vcs.set_branch_stats(ROOT, "vett/closed", 4, 4);
    h.forge
        .add_pr(branch_pr(10, ItemState::Merged, "vett/merged"));
    h.forge
        .add_pr(branch_pr(11, ItemState::Closed, "vett/closed"));
    // Their pull requests have every commit of them, so deleting loses nothing.
    h.forge.set_pr_head("acme/widget", 10, "head");
    h.forge.set_pr_head("acme/widget", 11, "head");

    let r = h.prune(BranchPruneOpts::default()).await;
    assert!(r.skipped.is_empty() && r.failed.is_empty(), "{r:?}");
    let mut got = deleted(&r);
    got.sort_unstable();
    assert_eq!(
        got,
        vec![
            ("vett/closed", "PR #11 closed"),
            ("vett/empty", "no commits beyond main"),
            ("vett/merged", "PR #10 merged"),
            ("vett/pushed", "every commit is on a remote"),
        ]
    );
    for b in ["vett/pushed", "vett/empty", "vett/merged", "vett/closed"] {
        assert!(!h.has(b), "{b} still exists");
    }
    assert!(h.has("main"), "the default branch is never a candidate");
}

#[tokio::test]
async fn unpushed_without_pr_is_kept_unless_forced() {
    let h = harness().await;
    h.vcs.set_branch_stats(ROOT, "vett/wip", 2, 2);
    h.vcs.set_branch_stats(ROOT, "vett/open", 1, 1);
    h.forge.add_pr(branch_pr(12, ItemState::Open, "vett/open"));

    let r = h.prune(BranchPruneOpts::default()).await;
    let mut got = skipped(&r);
    got.sort_unstable();
    assert_eq!(
        got,
        vec![
            ("vett/open", "1 unpushed commit(s) (PR #12 open)", false),
            ("vett/wip", "2 unpushed commit(s), no pull request", true),
        ]
    );
    assert!(h.has("vett/wip"));

    let r = h
        .prune(BranchPruneOpts {
            force: true,
            ..Default::default()
        })
        .await;
    assert_eq!(
        deleted(&r),
        vec![("vett/wip", "forced: 2 unpushed commit(s), no pull request")]
    );
    assert!(!h.has("vett/wip"));
    assert!(
        h.has("vett/open"),
        "an open PR's unpushed work is never forced"
    );
}

#[tokio::test]
async fn branch_with_agent_is_kept_even_when_forced() {
    let h = harness().await;
    h.vcs.set_branch_stats(ROOT, "vett/busy", 0, 0);
    h.vcs.set_worktrees(
        ROOT,
        vec![
            worktree(ROOT, Some("main")),
            worktree("/data/worktrees/widget/busy", Some("vett/busy")),
        ],
    );
    h.processes
        .set_agents(vec![agent("/data/worktrees/widget/busy/src")]);

    let r = h
        .prune(BranchPruneOpts {
            force: true,
            ..Default::default()
        })
        .await;
    assert_eq!(
        skipped(&r),
        vec![(
            "vett/busy",
            "agent running in /data/worktrees/widget/busy",
            false
        )]
    );
    assert!(h.has("vett/busy"));
}

#[tokio::test]
async fn checked_out_branch_is_kept_unless_forced_then_worktree_goes_too() {
    let h = harness().await;
    h.vcs.set_branch_stats(ROOT, "vett/idle", 0, 0);
    h.vcs.set_worktrees(
        ROOT,
        vec![
            worktree(ROOT, Some("main")),
            worktree("/data/worktrees/widget/idle", Some("vett/idle")),
        ],
    );
    let r = h.prune(BranchPruneOpts::default()).await;
    assert_eq!(
        skipped(&r),
        vec![(
            "vett/idle",
            "checked out in /data/worktrees/widget/idle",
            true
        )]
    );

    let r = h
        .prune(BranchPruneOpts {
            force: true,
            ..Default::default()
        })
        .await;
    assert_eq!(r.deleted.len(), 1, "{r:?}");
    assert_eq!(
        r.deleted[0].worktree.as_deref(),
        Some(Path::new("/data/worktrees/widget/idle"))
    );
    assert!(!h.has("vett/idle"));
    assert_eq!(h.vcs.worktree_paths(ROOT), vec![PathBuf::from(ROOT)]);
}

#[tokio::test]
async fn current_branch_is_always_kept() {
    let h = harness().await;
    h.vcs.set_branch_stats(ROOT, "vett/here", 0, 0);
    h.vcs
        .set_worktrees(ROOT, vec![worktree(ROOT, Some("vett/here"))]);
    let r = h
        .prune(BranchPruneOpts {
            force: true,
            ..Default::default()
        })
        .await;
    assert_eq!(skipped(&r), vec![("vett/here", "current branch", false)]);
    assert!(h.has("vett/here"));
}

#[tokio::test]
async fn only_branches_of_tasks_unless_all() {
    let h = harness().await;
    let task = vett_core::services::tasks::NewTask {
        project: h.widget.id,
        name: "Fix login".into(),
        kind: vett_core::task::TaskKind::Dev,
        base: None,
        owned_paths: Vec::new(),
        priority: vett_core::task::TaskPriority::Normal,
        issue: None,
        pr: None,
        adopt_pr: None,
    };
    let task = h.tasks.create(task).await.unwrap();
    assert_eq!(task.branch, "fix/login");
    h.vcs
        .set_worktrees(ROOT, vec![worktree(ROOT, Some("main"))]);
    h.vcs.set_branch_stats(ROOT, "fix/login", 0, 0);
    let r = h.prune(BranchPruneOpts::default()).await;
    assert_eq!(deleted(&r), vec![("fix/login", "no commits beyond main")]);

    h.vcs.set_branch_stats(ROOT, "feature", 0, 0);
    let r = h.prune(BranchPruneOpts::default()).await;
    assert!(r.deleted.is_empty() && r.skipped.is_empty(), "{r:?}");
    assert!(h.has("feature"));

    let r = h
        .prune(BranchPruneOpts {
            all: true,
            ..Default::default()
        })
        .await;
    assert_eq!(deleted(&r), vec![("feature", "no commits beyond main")]);
}

#[tokio::test]
async fn dry_run_and_only_change_nothing_unconfirmed() {
    let h = harness().await;
    h.vcs.set_branch_stats(ROOT, "vett/a", 0, 0);
    h.vcs.set_branch_stats(ROOT, "vett/b", 0, 0);
    let t = h.task(1, "a", TaskStatus::Planned).await;

    let r = h
        .prune(BranchPruneOpts {
            dry_run: true,
            ..Default::default()
        })
        .await;
    assert_eq!(r.deleted.len(), 2);
    assert_eq!(
        r.deleted
            .iter()
            .find(|d| d.branch == "vett/a")
            .unwrap()
            .task,
        Some(("a".to_string(), TaskStatus::Abandoned))
    );
    assert!(h.has("vett/a") && h.has("vett/b"));
    assert_eq!(h.status(&t).await, TaskStatus::Planned);

    let r = h
        .prune(BranchPruneOpts {
            only: Some(vec![("widget".into(), "vett/b".into())]),
            ..Default::default()
        })
        .await;
    assert_eq!(deleted(&r), vec![("vett/b", "no commits beyond main")]);
    assert!(h.has("vett/a"));
}

#[tokio::test]
async fn linked_tasks_move_to_done_or_abandoned() {
    let h = harness().await;
    let merged = h.task(1, "merged", TaskStatus::InReview).await;
    let planned = h.task(2, "planned", TaskStatus::Planned).await;
    let finished = h.task(3, "finished", TaskStatus::Done).await;
    h.vcs.set_branch_stats(ROOT, &merged.branch, 3, 3);
    h.vcs.set_branch_stats(ROOT, &planned.branch, 0, 0);
    h.vcs.set_branch_stats(ROOT, &finished.branch, 0, 0);
    h.forge
        .add_pr(branch_pr(20, ItemState::Merged, &merged.branch));
    h.forge.set_pr_head("acme/widget", 20, "head");

    let r = h.prune(BranchPruneOpts::default()).await;
    assert_eq!(r.deleted.len(), 3, "{r:?}");
    assert_eq!(h.status(&merged).await, TaskStatus::Done);
    assert_eq!(h.status(&planned).await, TaskStatus::Abandoned);
    assert_eq!(h.status(&finished).await, TaskStatus::Done);
    let task_of = |b: &str| {
        r.deleted
            .iter()
            .find(|d| d.branch == b)
            .unwrap()
            .task
            .clone()
    };
    assert_eq!(
        task_of(&merged.branch),
        Some(("merged".into(), TaskStatus::Done))
    );
    assert_eq!(task_of(&finished.branch), None, "a finished task stays");
    assert_eq!(
        h.store
            .get_task(merged.id)
            .await
            .unwrap()
            .unwrap()
            .pr_number,
        Some(20)
    );
}

#[tokio::test]
async fn commits_the_finished_pull_request_never_got_are_kept() {
    for state in [ItemState::Merged, ItemState::Closed] {
        let h = harness().await;
        h.vcs.set_branch_stats(ROOT, "vett/more", 1, 3);
        h.vcs.set_branch_head(ROOT, "vett/more", "local-work");
        h.vcs.set_branch_stats(ROOT, "vett/same", 2, 2);
        h.vcs.set_branch_head(ROOT, "vett/same", "pr-head");
        h.forge.add_pr(branch_pr(30, state, "vett/more"));
        h.forge.set_pr_head("acme/widget", 30, "older-pr-head");
        h.forge.add_pr(branch_pr(31, state, "vett/same"));
        h.forge.set_pr_head("acme/widget", 31, "pr-head");

        let r = h.prune(BranchPruneOpts::default()).await;
        assert_eq!(deleted(&r).len(), 1, "{r:?}");
        assert_eq!(deleted(&r)[0].0, "vett/same");
        let word = if state == ItemState::Merged {
            "merged"
        } else {
            "closed"
        };
        let why = format!("1 unpushed commit(s) (PR #30 {word})");
        assert_eq!(skipped(&r), vec![("vett/more", why.as_str(), true)]);
        assert!(h.has("vett/more"));
    }
}

#[tokio::test]
async fn a_forks_pull_request_says_nothing_about_a_branch_of_the_same_name() {
    let h = harness().await;
    h.vcs.set_branch_stats(ROOT, "vett/patch", 2, 2);
    let mut fork = branch_pr(40, ItemState::Merged, "vett/patch");
    fork.cross_repository = true;
    h.forge.add_pr(fork);

    let r = h.prune(BranchPruneOpts::default()).await;
    assert_eq!(
        skipped(&r),
        vec![("vett/patch", "2 unpushed commit(s), no pull request", true)]
    );
    assert!(h.has("vett/patch"));
}

#[tokio::test]
async fn force_keeps_a_worktree_with_local_changes() {
    let h = harness().await;
    let path = "/data/worktrees/widget/idle";
    h.vcs.set_branch_stats(ROOT, "vett/idle", 0, 0);
    h.vcs.set_worktrees(
        ROOT,
        vec![
            worktree(ROOT, Some("main")),
            worktree(path, Some("vett/idle")),
        ],
    );
    h.vcs.set_dirty(path);
    for dry_run in [true, false] {
        let r = h
            .prune(BranchPruneOpts {
                force: true,
                dry_run,
                ..Default::default()
            })
            .await;
        assert!(r.deleted.is_empty(), "{r:?}");
        let why = format!("local changes in {path}");
        assert_eq!(skipped(&r), vec![("vett/idle", why.as_str(), false)]);
    }
    assert!(h.has("vett/idle"));
    assert_eq!(h.vcs.worktree_paths(ROOT).len(), 2);
}
