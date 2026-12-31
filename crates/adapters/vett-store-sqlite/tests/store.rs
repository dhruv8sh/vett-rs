use std::sync::Arc;

use vett_core::error::PortErrorKind;
use vett_core::ports::{Store, TaskStore};
use vett_store_sqlite::SqliteStore;
use vett_testkit::builders::project;
use vett_testkit::contract::store_contract;

#[tokio::test]
async fn sqlite_store_satisfies_store_contract() {
    store_contract(|| Arc::new(SqliteStore::open_in_memory().unwrap())).await;
}

#[tokio::test]
async fn data_survives_reopening_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/vett.db");
    let p = project(1, "widget", "/src/widget", "acme/widget");
    SqliteStore::open(&path)
        .unwrap()
        .insert_project(&p)
        .await
        .unwrap();
    let reopened = SqliteStore::open(&path).unwrap();
    assert_eq!(reopened.list_projects().await.unwrap(), vec![p]);
}

#[tokio::test]
async fn newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);

    let Err(err) = SqliteStore::open(&path) else {
        panic!("expected an error")
    };
    assert_eq!(err.kind, PortErrorKind::Invalid);
    assert!(err.message.contains("99"));
    assert!(err.hint.is_some());
}

#[test]
fn check_schema_refuses_a_newer_schema_without_changing_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    // No database yet: this build creates it.
    vett_store_sqlite::check_schema(&path).unwrap();
    assert!(!path.exists(), "checking must not create the database");

    drop(SqliteStore::open(&path).unwrap());
    vett_store_sqlite::check_schema(&path).unwrap();

    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    let err = vett_store_sqlite::check_schema(&path).unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Invalid);
    assert!(err.message.contains("99"), "{}", err.message);
    assert!(err.hint.is_some());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn sqlite_store_satisfies_task_store_contract() {
    vett_testkit::contract::task_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

#[tokio::test]
async fn sqlite_store_satisfies_workflow_store_contract() {
    vett_testkit::contract::workflow_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

#[tokio::test]
async fn version_1_databases_are_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE,
            root TEXT NOT NULL UNIQUE, owner TEXT NOT NULL, repo TEXT NOT NULL,
            default_branch TEXT NOT NULL, registered_at TEXT NOT NULL);
         CREATE TABLE events (seq INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL,
            kind TEXT NOT NULL, project_id TEXT, payload TEXT NOT NULL);
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.list_tasks(None).await.unwrap().len(), 0);
}

#[tokio::test]
async fn sqlite_store_satisfies_build_store_contract() {
    vett_testkit::contract::build_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

#[tokio::test]
async fn sqlite_store_satisfies_review_store_contract() {
    vett_testkit::contract::review_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

#[tokio::test]
async fn version_4_reviews_migrate_without_a_guide() {
    use vett_core::ports::ReviewStore as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    // The schema of version 4 (migrations 1 to 4), with a review run in it.
    conn.execute_batch(
        "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE,
            root TEXT NOT NULL UNIQUE, owner TEXT NOT NULL, repo TEXT NOT NULL,
            default_branch TEXT NOT NULL, registered_at TEXT NOT NULL);
         CREATE TABLE events (seq INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL,
            kind TEXT NOT NULL, project_id TEXT, payload TEXT NOT NULL);
         CREATE TABLE tasks (id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
            name TEXT NOT NULL, slug TEXT NOT NULL, kind TEXT NOT NULL, owner TEXT,
            branch TEXT NOT NULL, base TEXT NOT NULL, worktree TEXT NOT NULL,
            owned_paths TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL, UNIQUE (project_id, slug));
         CREATE TABLE builds (id TEXT PRIMARY KEY, project_id TEXT, task_id TEXT,
            command TEXT NOT NULL, cwd TEXT NOT NULL, priority TEXT NOT NULL,
            state TEXT NOT NULL, requested_by TEXT NOT NULL, queued_at TEXT NOT NULL,
            started_at TEXT, finished_at TEXT, exit_code INTEGER, reason TEXT,
            log TEXT NOT NULL);
         CREATE INDEX builds_by_state ON builds (state, queued_at);
         CREATE TABLE reviews (id TEXT PRIMARY KEY, project_id TEXT NOT NULL,
            repo TEXT NOT NULL, number INTEGER NOT NULL, title TEXT NOT NULL,
            author TEXT NOT NULL, url TEXT NOT NULL, base_ref TEXT NOT NULL,
            head_sha TEXT NOT NULL, effort TEXT NOT NULL, state TEXT NOT NULL, draft TEXT,
            reason TEXT, queued_at TEXT NOT NULL, started_at TEXT, finished_at TEXT,
            posted_at TEXT);
         CREATE INDEX reviews_by_state ON reviews (state, queued_at);
         INSERT INTO reviews (id, project_id, repo, number, title, author, url, base_ref,
            head_sha, effort, state, queued_at)
         VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000001', '0192aaaa-bbbb-7ccc-8ddd-000000000002',
            'acme/widget', 7, 'Fix it', 'alice', 'https://github.com/acme/widget/pull/7',
            'main', 'abc', 'high', 'queued', '2026-11-20T00:00:00Z');
         PRAGMA user_version = 4;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let id = "0192aaaa-bbbb-7ccc-8ddd-000000000001".parse().unwrap();
    let run = store
        .get_review(id)
        .await
        .unwrap()
        .expect("the run survives");
    assert_eq!(run.title, "Fix it");
    assert_eq!(run.guide, None);
    let listed = store
        .list_reviews(&[vett_core::review::ReviewState::Queued], 10)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].guide, None);
    assert_eq!(run.model, None);
    assert!(
        store
            .settings(vett_core::settings::Scope::Project(run.project))
            .await
            .unwrap()
            .is_empty()
    );
}

/// Version 5 remembered review guides in `project_settings`; they become each project's
/// `context.review` files (`never` an empty list), and the table goes.
#[tokio::test]
async fn version_5_guide_choices_migrate_to_review_context_files() {
    use vett_core::settings::Scope;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    {
        let store = SqliteStore::open(&path).unwrap();
        drop(store);
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE cost_entries;
         ALTER TABLE reviews DROP COLUMN cost_micros;
         ALTER TABLE reviews DROP COLUMN force_over_cap;
         DROP TABLE daemon_state;
         DROP TABLE settings;
         ALTER TABLE reviews DROP COLUMN model;
         ALTER TABLE tasks DROP COLUMN pr_number;
         ALTER TABLE tasks DROP COLUMN priority;
         ALTER TABLE reviews DROP COLUMN priority;
         CREATE TABLE project_settings (
            project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
            review_guide_mode TEXT NOT NULL, review_guide_path TEXT);
         INSERT INTO projects VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000001', 'widget', '/w',
            'acme', 'widget', 'main', '2026-11-20T00:00:00Z');
         INSERT INTO projects VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000002', 'gadget', '/g',
            'acme', 'gadget', 'main', '2026-11-20T00:00:00Z');
         INSERT INTO projects VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000003', 'other', '/o',
            'acme', 'other', 'main', '2026-11-20T00:00:00Z');
         INSERT INTO projects VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000004', 'deep', '/d',
            'acme', 'deep', 'main', '2026-11-20T00:00:00Z');
         INSERT INTO project_settings VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000004', 'always',
            '.claude/agents/sub/x-review.md');
         INSERT INTO project_settings VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000001', 'always',
            '.claude/agents/pr-reviewer.md');
         INSERT INTO project_settings VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000002', 'never',
            NULL);
         ALTER TABLE builds DROP COLUMN target; ALTER TABLE builds DROP COLUMN remote_source;
         ALTER TABLE builds DROP COLUMN fallback; ALTER TABLE reviews DROP COLUMN agents; ALTER TABLE reviews DROP COLUMN too_large; ALTER TABLE tasks DROP COLUMN issue_number; ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 5;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let scope = |n: u8| {
        Scope::Project(
            format!("0192aaaa-bbbb-7ccc-8ddd-00000000000{n}")
                .parse()
                .unwrap(),
        )
    };
    let widget = store.settings(scope(1)).await.unwrap();
    // The remembered guide lands in `context.review`, then the persona migration moves it.
    assert_eq!(widget["context.review"], serde_json::json!([]));
    assert_eq!(
        widget["persona.review"],
        serde_json::json!(".claude/agents/pr-reviewer.md")
    );
    let gadget = store.settings(scope(2)).await.unwrap();
    assert_eq!(gadget["context.review"], serde_json::json!([]));
    // `never` stays "no persona": an explicitly empty project `persona.review`.
    assert_eq!(gadget["persona.review"], serde_json::json!(""));
    // A moved guide is a persona, not `never`; a nested agent file is no guide at all.
    assert_ne!(widget["persona.review"], serde_json::json!(""));
    let deep = store.settings(scope(4)).await.unwrap();
    assert_eq!(
        deep["context.review"],
        serde_json::json!([".claude/agents/sub/x-review.md"])
    );
    assert!(!deep.contains_key("persona.review"));
    assert!(store.settings(scope(3)).await.unwrap().is_empty());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'project_settings'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

/// Version 6 tasks have no pull request number; they migrate without one.
#[tokio::test]
async fn version_6_tasks_migrate_without_a_pull_request() {
    use vett_core::ports::TaskStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE cost_entries;
         ALTER TABLE reviews DROP COLUMN cost_micros;
         ALTER TABLE reviews DROP COLUMN force_over_cap;
         DROP TABLE daemon_state;
         ALTER TABLE tasks DROP COLUMN pr_number;
         ALTER TABLE tasks DROP COLUMN priority;
         ALTER TABLE reviews DROP COLUMN priority;
         INSERT INTO projects VALUES ('0192aaaa-bbbb-7ccc-8ddd-000000000001', 'widget', '/w',
            'acme', 'widget', 'main', '2026-11-20T00:00:00Z');
         INSERT INTO tasks (id, project_id, name, slug, kind, owner, branch, base, worktree,
            owned_paths, status, created_at, updated_at)
         VALUES ('0192aaaa-bbbb-7ccc-8ddd-0000000000a1', '0192aaaa-bbbb-7ccc-8ddd-000000000001',
            'fix', 'fix', 'dev', NULL, 'vett/fix', 'main', '/wt/fix', '[]', 'planned',
            '2026-11-20T00:00:00Z', '2026-11-20T00:00:00Z');
         ALTER TABLE builds DROP COLUMN target; ALTER TABLE builds DROP COLUMN remote_source;
         ALTER TABLE builds DROP COLUMN fallback; ALTER TABLE reviews DROP COLUMN agents; ALTER TABLE reviews DROP COLUMN too_large; ALTER TABLE tasks DROP COLUMN issue_number; ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 6;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let tasks = store.list_tasks(None).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].pr_number, None);
    let mut t = tasks[0].clone();
    t.pr_number = Some(12);
    assert!(store.update_task(&t).await.unwrap());
    assert_eq!(
        store.get_task(t.id).await.unwrap().unwrap().pr_number,
        Some(12)
    );
}

/// Version 7 tasks and reviews have no priority; they migrate as `normal`.
#[tokio::test]
async fn version_7_tasks_and_reviews_migrate_with_normal_priority() {
    use vett_core::ports::{ReviewStore, TaskStore};
    use vett_core::task::TaskPriority;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    let store = SqliteStore::open(&path).unwrap();
    let p = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&p).await.unwrap();
    store
        .insert_task(&vett_testkit::builders::task(10, &p, "fix"))
        .await
        .unwrap();
    store
        .insert_review(&vett_testkit::builders::review_run(
            20,
            7,
            "2026-11-26T12:00:00Z",
        ))
        .await
        .unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE cost_entries;
         ALTER TABLE reviews DROP COLUMN cost_micros;
         ALTER TABLE reviews DROP COLUMN force_over_cap;
         DROP TABLE daemon_state;
         ALTER TABLE tasks DROP COLUMN priority;
         ALTER TABLE reviews DROP COLUMN priority;
         ALTER TABLE builds DROP COLUMN target; ALTER TABLE builds DROP COLUMN remote_source;
         ALTER TABLE builds DROP COLUMN fallback; ALTER TABLE reviews DROP COLUMN agents; ALTER TABLE reviews DROP COLUMN too_large; ALTER TABLE tasks DROP COLUMN issue_number; ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 7;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let mut task = store.list_tasks(None).await.unwrap().remove(0);
    assert_eq!(task.priority, TaskPriority::Normal);
    let reviews = store.list_reviews(&[], 10).await.unwrap();
    assert_eq!(reviews[0].priority, TaskPriority::Normal);
    task.priority = TaskPriority::Low;
    assert!(store.update_task(&task).await.unwrap());
    assert_eq!(
        store.get_task(task.id).await.unwrap().unwrap().priority,
        TaskPriority::Low
    );
}

#[tokio::test]
async fn sqlite_store_satisfies_state_store_contract() {
    vett_testkit::contract::state_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

/// Version 8 has no daemon state; it migrates empty.
#[tokio::test]
async fn version_8_migrates_with_an_empty_daemon_state() {
    use vett_core::ports::StateStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE cost_entries; ALTER TABLE reviews DROP COLUMN cost_micros;
         ALTER TABLE reviews DROP COLUMN force_over_cap; DROP TABLE daemon_state;
         ALTER TABLE builds DROP COLUMN target; ALTER TABLE builds DROP COLUMN remote_source;
         ALTER TABLE builds DROP COLUMN fallback; ALTER TABLE reviews DROP COLUMN agents; ALTER TABLE reviews DROP COLUMN too_large; ALTER TABLE tasks DROP COLUMN issue_number; ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 8;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(store.get_state("notify.seen_requests").await.unwrap(), None);
    store
        .put_state("notify.seen_requests", Some(&serde_json::json!(["a#1"])))
        .await
        .unwrap();
    drop(store);
    let store = SqliteStore::open(&path).unwrap();
    assert_eq!(
        store.get_state("notify.seen_requests").await.unwrap(),
        Some(serde_json::json!(["a#1"]))
    );
}

#[tokio::test]
async fn sqlite_store_satisfies_cost_store_contract() {
    vett_testkit::contract::cost_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

/// Version 9 has no costs; it migrates with none, and old reviews have no cost.
#[tokio::test]
async fn version_9_migrates_with_no_costs() {
    use vett_core::ports::CostStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE cost_entries; ALTER TABLE reviews DROP COLUMN cost_micros;
         ALTER TABLE reviews DROP COLUMN force_over_cap; ALTER TABLE builds DROP COLUMN target; ALTER TABLE builds DROP COLUMN remote_source;
         ALTER TABLE builds DROP COLUMN fallback; ALTER TABLE reviews DROP COLUMN agents; ALTER TABLE reviews DROP COLUMN too_large; ALTER TABLE tasks DROP COLUMN issue_number; ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 9;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let since = "2000-01-01T00:00:00Z".parse().unwrap();
    assert_eq!(store.list_costs(since, None).await.unwrap(), Vec::new());
}

/// Version 10 builds have no target; they migrate as local builds.
#[tokio::test]
async fn version_10_builds_migrate_as_local() {
    use vett_core::build::BuildTarget;
    use vett_core::ports::BuildStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "ALTER TABLE builds DROP COLUMN target; ALTER TABLE builds DROP COLUMN remote_source;
         ALTER TABLE builds DROP COLUMN fallback;
         INSERT INTO builds (id, command, cwd, priority, state, requested_by, queued_at, log)
         VALUES ('00000000-0000-0000-0000-000000000001', 'make', '/src', 'interactive',
                 'succeeded', 'octocat', '2026-11-26T12:00:00.000000000Z', '/logs/1.log');
         ALTER TABLE reviews DROP COLUMN agents; ALTER TABLE reviews DROP COLUMN too_large; ALTER TABLE tasks DROP COLUMN issue_number; ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 10;",
    )
    .unwrap();
    drop(conn);
    let store = SqliteStore::open(&path).unwrap();
    let jobs = store.list_builds(&[], 10).await.unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].target, BuildTarget::Local);
    assert_eq!(
        (jobs[0].remote_source.clone(), jobs[0].fallback.clone()),
        (None, None)
    );
}

/// Opens a store, rewinds it to version 11 (before the review persona), runs `seed`
/// against the raw connection, then reopens it so the persona migration runs.
fn migrate_from_version_11(seed: &str) -> rusqlite::Connection {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(&format!("{seed} ALTER TABLE reviews DROP COLUMN agents; ALTER TABLE reviews DROP COLUMN too_large; ALTER TABLE tasks DROP COLUMN issue_number; ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 11;"))
        .unwrap();
    drop(conn);
    drop(SqliteStore::open(&path).unwrap());
    // Keep the directory alive for the connection by leaking it; tests are short-lived.
    std::mem::forget(dir);
    rusqlite::Connection::open(&path).unwrap()
}

fn setting(conn: &rusqlite::Connection, scope: &str, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM settings WHERE scope = ?1 AND key = ?2",
        [scope, key],
        |r| r.get(0),
    )
    .ok()
}

#[test]
fn guide_shaped_review_context_becomes_the_review_persona() {
    let conn = migrate_from_version_11(
        r#"INSERT INTO settings VALUES
            ('p1', 'context.review',
             '[".claude/agents/code-review.md","docs/x.md",".vett/prompts/review.md"]'),
            ('p2', 'context.review', '["docs/y.md"]'),
            ('p3', 'context.review', '[]'),
            ('global', 'context.review', '[".vett/prompts/review.md"]'),
            ('p4', 'context.review', '[".claude/agents/planner.md","docs/z.md"]');"#,
    );
    // The first guide-shaped entry becomes the persona; the rest stay as context.
    assert_eq!(
        setting(&conn, "p1", "persona.review").as_deref(),
        Some(r#"".claude/agents/code-review.md""#)
    );
    assert_eq!(
        setting(&conn, "p1", "context.review").as_deref(),
        Some(r#"["docs/x.md",".vett/prompts/review.md"]"#)
    );
    // No guide-shaped entry: nothing moves.
    assert_eq!(setting(&conn, "p2", "persona.review"), None);
    assert_eq!(
        setting(&conn, "p2", "context.review").as_deref(),
        Some(r#"["docs/y.md"]"#)
    );
    // An empty project list is the old `never`: an explicitly empty persona keeps it so.
    assert_eq!(
        setting(&conn, "p3", "persona.review").as_deref(),
        Some("\"\"")
    );
    assert_eq!(
        setting(&conn, "p3", "context.review").as_deref(),
        Some("[]")
    );
    // Global scope works the same, leaving an empty list behind.
    assert_eq!(
        setting(&conn, "global", "persona.review").as_deref(),
        Some(r#"".vett/prompts/review.md""#)
    );
    assert_eq!(
        setting(&conn, "global", "context.review").as_deref(),
        Some("[]")
    );
    // An agent file that is not a review guide is ordinary context.
    assert_eq!(setting(&conn, "p4", "persona.review"), None);
    assert_eq!(
        setting(&conn, "p4", "context.review").as_deref(),
        Some(r#"[".claude/agents/planner.md","docs/z.md"]"#)
    );
}

#[test]
fn an_already_set_review_persona_is_kept_and_context_untouched() {
    let conn = migrate_from_version_11(
        r#"INSERT INTO settings VALUES
            ('p1', 'persona.review', '"mine"'),
            ('p1', 'context.review', '[".vett/prompts/review.md","docs/x.md"]');"#,
    );
    assert_eq!(
        setting(&conn, "p1", "persona.review").as_deref(),
        Some(r#""mine""#)
    );
    assert_eq!(
        setting(&conn, "p1", "context.review").as_deref(),
        Some(r#"[".vett/prompts/review.md","docs/x.md"]"#)
    );
}

#[test]
fn malformed_review_context_does_not_block_the_persona_migration() {
    let conn = migrate_from_version_11(
        r#"INSERT INTO settings VALUES
            ('p1', 'context.review', 'not json'),
            ('p2', 'context.review', '"scalar"'),
            ('p3', 'context.review', '[".vett/prompts/review.md"]');"#,
    );
    assert_eq!(
        setting(&conn, "p1", "context.review").as_deref(),
        Some("not json")
    );
    assert_eq!(
        setting(&conn, "p2", "context.review").as_deref(),
        Some(r#""scalar""#)
    );
    assert_eq!(setting(&conn, "p1", "persona.review"), None);
    assert_eq!(setting(&conn, "p2", "persona.review"), None);
    // Valid rows still migrate.
    assert_eq!(
        setting(&conn, "p3", "persona.review").as_deref(),
        Some(r#"".vett/prompts/review.md""#)
    );
}

#[test]
fn a_scope_with_a_review_profile_keeps_its_context_and_gets_no_persona() {
    let conn = migrate_from_version_11(
        r#"INSERT INTO settings VALUES
            ('p1', 'profile.review', '"strict"'),
            ('p1', 'context.review', '[".vett/prompts/review.md","docs/x.md"]');"#,
    );
    assert_eq!(setting(&conn, "p1", "persona.review"), None);
    assert_eq!(
        setting(&conn, "p1", "context.review").as_deref(),
        Some(r#"[".vett/prompts/review.md","docs/x.md"]"#)
    );
}

#[test]
fn an_empty_global_list_is_no_never_and_nested_agents_are_no_guides() {
    let conn = migrate_from_version_11(
        r#"INSERT INTO settings VALUES
            ('global', 'context.review', '[]'),
            ('p1', 'context.review', '[".claude/agents/sub/x-review.md"]'),
            ('p2', 'context.review', '[]'),
            ('p2', 'profile.review', '"strict"');"#,
    );
    assert_eq!(setting(&conn, "global", "persona.review"), None);
    assert_eq!(setting(&conn, "p1", "persona.review"), None);
    // A project that chose a profile keeps it and gets no persona.
    assert_eq!(setting(&conn, "p2", "persona.review"), None);
}

#[tokio::test]
async fn version_14_reviews_migrate_never_interrupted() {
    use vett_core::ports::ReviewStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    let store = SqliteStore::open(&path).unwrap();
    store
        .insert_project(&project(1, "widget", "/src/widget", "acme/widget"))
        .await
        .unwrap();
    let run = vett_testkit::builders::review_run(7, 3, "2026-11-26T12:00:00Z");
    store.insert_review(&run).await.unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("ALTER TABLE reviews DROP COLUMN interruptions; DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 14;")
        .unwrap();
    drop(conn);

    let reopened = SqliteStore::open(&path).unwrap();
    let got = reopened.get_review(run.id).await.unwrap().unwrap();
    assert_eq!(got.interruptions, 0);
    assert_eq!(got, run);
}

#[tokio::test]
async fn version_15_migrates_with_empty_cached_prs_and_upserts_cleanly() {
    use vett_core::forge::{CachedPr, ItemState};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    let store = SqliteStore::open(&path).unwrap();
    let p = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&p).await.unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("DROP TABLE cached_prs; DROP TABLE workflows; DROP TABLE workflow_runs; PRAGMA user_version = 15;")
        .unwrap();
    drop(conn);

    let reopened = SqliteStore::open(&path).unwrap();
    assert_eq!(reopened.list_cached_prs(None).await.unwrap(), vec![]);
    let ts: vett_core::Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
    reopened
        .upsert_cached_prs(
            p.id,
            &[CachedPr {
                project: p.id,
                number: 10,
                head_ref: "vett/fix".into(),
                state: ItemState::Open,
                updated_at: ts,
            }],
        )
        .await
        .unwrap();
    reopened
        .upsert_cached_prs(
            p.id,
            &[CachedPr {
                project: p.id,
                number: 10,
                head_ref: "vett/fix".into(),
                state: ItemState::Merged,
                updated_at: ts,
            }],
        )
        .await
        .unwrap();
    let cached = reopened.list_cached_prs(Some(p.id)).await.unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].state, ItemState::Merged);
}

/// Another version of vett wrote an event this one does not know: the others are still read.
#[tokio::test]
async fn events_of_unknown_kinds_are_passed_over() {
    use vett_core::event::{EventKind, NewEvent};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vett.db");
    let store = SqliteStore::open(&path).unwrap();
    let event = NewEvent {
        kind: EventKind::DaemonStarted,
        project: None,
        payload: serde_json::json!({}),
    };
    let at = "2026-01-01T00:00:00Z".parse().unwrap();
    for _ in 0..3 {
        store.append_event(at, &event).await.unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute("UPDATE events SET kind = 'moon.rose' WHERE seq = 2", [])
        .unwrap();
    let read = store.events_since(0, 2).await.unwrap();
    assert_eq!(read.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 3]);
}
