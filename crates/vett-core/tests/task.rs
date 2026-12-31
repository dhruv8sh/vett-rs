use std::path::PathBuf;

use uuid::Uuid;
use vett_core::error::CoreError;
use vett_core::event::EventKind;
use vett_core::ids::{ProjectId, TaskId};
use vett_core::task::{
    Task, TaskKind, TaskOwner, TaskPriority, TaskStatus, branch_for, slugify, sort_by_priority,
};
use vett_testkit::builders::ts;

#[test]
fn slugify_keeps_ascii_letters_and_digits() {
    assert_eq!(
        slugify("Fix the Login page!").unwrap(),
        "fix-the-login-page"
    );
    assert_eq!(slugify("  --CI  flake #42-- ").unwrap(), "ci-flake-42");
    assert_eq!(slugify("café au lait").unwrap(), "caf-au-lait");
    let long = slugify(&"word ".repeat(20)).unwrap();
    assert!(long.len() <= 40 && !long.ends_with('-'), "{long}");
}

#[test]
fn slugify_truncates_long_names_at_a_word_boundary() {
    assert_eq!(
        slugify("Create labels and link sub-issues from vett").unwrap(),
        "create-labels-and-link-sub-issues-from"
    );
    // A slug of exactly 40 characters is kept whole.
    let forty = format!("{} {}", "a".repeat(19), "b".repeat(20));
    assert_eq!(
        slugify(&forty).unwrap(),
        format!("{}-{}", "a".repeat(19), "b".repeat(20))
    );
    // A word that ends exactly at the limit is kept whole.
    let at_limit = format!("{} {} more", "a".repeat(19), "b".repeat(20));
    assert_eq!(
        slugify(&at_limit).unwrap(),
        format!("{}-{}", "a".repeat(19), "b".repeat(20))
    );
}

#[test]
fn slugify_hard_cuts_a_first_word_longer_than_the_limit() {
    let word = "x".repeat(50);
    assert_eq!(slugify(&word).unwrap(), "x".repeat(40));
    assert_eq!(slugify(&format!("{word} tail")).unwrap(), "x".repeat(40));
}

#[test]
fn slugify_rejects_names_without_letters_or_digits() {
    match slugify("!!! ---").unwrap_err() {
        CoreError::Invalid { message, hint } => {
            assert!(message.contains("!!! ---"));
            assert!(hint.is_some());
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn branch_names_are_namespaced() {
    assert_eq!(branch_for("fix-login", &[]).unwrap(), "fix/login");
}

#[test]
fn status_transitions_follow_the_state_machine() {
    use TaskStatus::*;
    let allowed = [
        (Planned, Claimed),
        (Claimed, InProgress),
        (InProgress, InReview),
        (InReview, Done),
        (Planned, Blocked),
        (InProgress, Abandoned),
        (Blocked, Claimed),
        (Blocked, InProgress),
        (Blocked, InReview),
        (Blocked, Abandoned),
        // Work got ahead of the task: a pull request opened or merged.
        (Planned, InProgress),
        (Planned, InReview),
        (Claimed, Done),
        (InProgress, Done),
        (Blocked, Done),
        // Its work merged after all.
        (Abandoned, Done),
    ];
    for (from, to) in allowed {
        assert!(from.can_move_to(to), "{from} -> {to} should be allowed");
    }
    let refused = [
        (Done, Blocked),
        (Abandoned, Planned),
        (Abandoned, InReview),
        (Done, Abandoned),
        (InReview, Planned),
        (InReview, InProgress),
        (Done, InReview),
        (Blocked, Planned),
        (Claimed, Claimed),
    ];
    for (from, to) in refused {
        assert!(!from.can_move_to(to), "{from} -> {to} should be refused");
    }
    assert!(Done.is_terminal() && Abandoned.is_terminal() && !Blocked.is_terminal());
}

fn task() -> Task {
    Task {
        id: TaskId(Uuid::from_u128(1)),
        project: ProjectId(Uuid::from_u128(2)),
        name: "Fix login".into(),
        slug: "fix-login".into(),
        kind: TaskKind::Dev,
        owner: None,
        branch: "vett/fix-login".into(),
        base: "main".into(),
        worktree: PathBuf::from("/data/worktrees/widget/fix-login"),
        owned_paths: vec!["src/login/**".into()],
        status: TaskStatus::Planned,
        pr_number: None,
        issue: None,
        priority: TaskPriority::Normal,
        created_at: ts("2026-11-26T12:00:00Z"),
        updated_at: ts("2026-11-26T12:00:00Z"),
    }
}

#[test]
fn move_to_updates_status_and_time_or_explains_the_refusal() {
    let mut t = task();
    t.move_to(TaskStatus::Claimed, ts("2026-11-26T13:00:00Z"))
        .unwrap();
    assert_eq!(t.status, TaskStatus::Claimed);
    assert_eq!(t.updated_at, ts("2026-11-26T13:00:00Z"));

    let err = t
        .move_to(TaskStatus::Planned, ts("2026-11-26T14:00:00Z"))
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "cannot move task `fix-login` from claimed to planned"
    );
    assert!(matches!(err, CoreError::InvalidTransition { .. }));
    assert_eq!(
        t.status,
        TaskStatus::Claimed,
        "a refused move changes nothing"
    );
}

#[test]
fn task_serde_uses_snake_case_names() {
    let mut t = task();
    t.owner = Some(TaskOwner::Human {
        login: "octocat".into(),
    });
    t.status = TaskStatus::InReview;
    let json = serde_json::to_value(&t).unwrap();
    assert_eq!(json["status"], "in_review");
    assert_eq!(json["kind"], "dev");
    assert_eq!(
        json["owner"],
        serde_json::json!({"type": "human", "login": "octocat"})
    );
    let back: Task = serde_json::from_value(json).unwrap();
    assert_eq!(back, t);
    for status in TaskStatus::ALL {
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            format!("\"{}\"", status.as_str())
        );
        assert_eq!(TaskStatus::parse(status.as_str()), Some(status));
    }
}

#[test]
fn every_event_kind_round_trips_by_its_name() {
    let mut names: Vec<&str> = EventKind::ALL.iter().map(|k| k.as_str()).collect();
    for kind in EventKind::ALL {
        assert_eq!(
            serde_json::to_string(&kind).unwrap(),
            format!("\"{}\"", kind.as_str())
        );
        assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
    }
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), EventKind::ALL.len(), "duplicate event names");
    assert!(EventKind::parse("build.failed").is_some());
}

#[test]
fn priorities_parse_step_and_rank() {
    for p in TaskPriority::ALL {
        assert_eq!(TaskPriority::parse(p.as_str()), Some(p));
        assert_eq!(p.as_str().parse::<TaskPriority>(), Ok(p));
    }
    assert!(
        "soon"
            .parse::<TaskPriority>()
            .unwrap_err()
            .contains("urgent, high")
    );
    assert_eq!(TaskPriority::default(), TaskPriority::Normal);
    assert_eq!(TaskPriority::Normal.raised(), TaskPriority::High);
    assert_eq!(TaskPriority::Urgent.raised(), TaskPriority::Urgent);
    assert_eq!(TaskPriority::Normal.lowered(), TaskPriority::Low);
    assert_eq!(TaskPriority::Low.lowered(), TaskPriority::Low);
    assert!(TaskPriority::Urgent.rank() < TaskPriority::Low.rank());
    let old: Task = serde_json::from_value({
        let mut v = serde_json::to_value(task()).unwrap();
        v.as_object_mut().unwrap().remove("priority");
        v
    })
    .unwrap();
    assert_eq!(old.priority, TaskPriority::Normal, "older rows default");
}

#[test]
fn tasks_sort_by_priority_then_most_recent() {
    let mk = |slug: &str, p: TaskPriority, updated: &str| Task {
        slug: slug.into(),
        priority: p,
        updated_at: ts(updated),
        ..task()
    };
    let mut tasks = vec![
        mk("old-normal", TaskPriority::Normal, "2026-11-26T12:00:00Z"),
        mk("low", TaskPriority::Low, "2026-11-27T12:00:00Z"),
        mk("new-normal", TaskPriority::Normal, "2026-11-27T12:00:00Z"),
        mk("urgent", TaskPriority::Urgent, "2026-11-20T12:00:00Z"),
    ];
    sort_by_priority(&mut tasks);
    let slugs: Vec<_> = tasks.iter().map(|t| t.slug.as_str()).collect();
    assert_eq!(slugs, ["urgent", "new-normal", "old-normal", "low"]);
}

#[test]
fn the_issue_prompt_lists_the_issue_then_its_comments() {
    let mut issue = vett_testkit::builders::forge_item(
        "acme/widget",
        vett_core::forge::ItemKind::Issue,
        7,
        "2026-01-01T00:00:00Z",
    );
    issue.title = "Crash".to_string();
    issue.body = "  It crashes.\n".to_string();
    issue.labels = vec!["bug".to_string()];
    let comments = [
        vett_core::forge::IssueComment {
            author: "a".to_string(),
            body: "first".to_string(),
        },
        vett_core::forge::IssueComment {
            author: "b".to_string(),
            body: "second".to_string(),
        },
    ];
    assert_eq!(
        vett_core::task::issue_prompt(&issue, &comments),
        "This task is for issue #7 of acme/widget: Crash\n\
         https://github.com/acme/widget/issues/7\n\
         Labels: bug\n\
         \n\
         It crashes.\n\
         \n---\nComment by a:\n\nfirst\n\
         \n---\nComment by b:\n\nsecond\n"
    );
    issue.labels.clear();
    issue.body.clear();
    assert_eq!(
        vett_core::task::issue_prompt(&issue, &[]),
        "This task is for issue #7 of acme/widget: Crash\n\
         https://github.com/acme/widget/issues/7\n\
         \n(no description)\n"
    );
}

#[test]
fn a_session_is_told_its_task_and_how_its_pull_request_opens() {
    let mut t = task();
    let note = vett_core::task::task_note(&t);
    for part in [
        "the vett task `fix-login`",
        "`vett/fix-login` (from `main`)",
        "/data/worktrees/widget/fix-login",
        "`vett pr create fix-login`",
    ] {
        assert!(note.contains(part), "{part} missing from {note}");
    }
    assert!(!note.contains(&t.name), "names come from issues: {note}");
    t.pr_number = Some(7);
    let note = vett_core::task::task_note(&t);
    assert!(note.ends_with("Its pull request is #7."), "{note}");
}

#[test]
fn branches_are_named_as_conventional_commits_are() {
    let labels = |l: &[&str]| l.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
    for (name, on, wanted) in [
        ("Fix login", &[][..], "fix/login"),
        ("fix(cli)!: The login page", &[], "fix/the-login-page"),
        ("Add search", &[], "feat/add-search"),
        ("Dark mode", &[], "feat/dark-mode"),
        ("Fix", &[], "fix/fix"),
        ("Document the API", &[], "docs/document-the-api"),
        ("Review #7", &[], "chore/review-7"),
        (
            "Login fails on Safari",
            &["bug"],
            "fix/login-fails-on-safari",
        ),
        (
            "Remove the cache",
            &["P1", "kind/bug"],
            "fix/remove-the-cache",
        ),
        ("docs: the cache", &["bug"], "docs/the-cache"),
        ("vett: a new page", &[], "feat/vett-a-new-page"),
        ("vett/login", &[], "feat/vett-login"),
    ] {
        assert_eq!(branch_for(name, &labels(on)).unwrap(), wanted, "{name}");
    }
    assert!(branch_for("!!!", &[]).is_err());
}
