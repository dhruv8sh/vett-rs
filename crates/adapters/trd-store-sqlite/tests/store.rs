use std::sync::Arc;

use trd_core::error::PortErrorKind;
use trd_core::ports::{Store, TaskStore};
use trd_store_sqlite::SqliteStore;
use trd_testkit::builders::project;
use trd_testkit::contract::store_contract;

#[tokio::test]
async fn sqlite_store_satisfies_store_contract() {
    store_contract(|| Arc::new(SqliteStore::open_in_memory().unwrap())).await;
}

#[tokio::test]
async fn data_survives_reopening_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested/trd.db");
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
    let path = dir.path().join("trd.db");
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

#[tokio::test]
async fn sqlite_store_satisfies_task_store_contract() {
    trd_testkit::contract::task_store_contract(|| Arc::new(SqliteStore::open_in_memory().unwrap()))
        .await;
}

#[tokio::test]
async fn version_1_databases_are_migrated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trd.db");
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
    trd_testkit::contract::build_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

#[tokio::test]
async fn sqlite_store_satisfies_review_store_contract() {
    trd_testkit::contract::review_store_contract(|| {
        Arc::new(SqliteStore::open_in_memory().unwrap())
    })
    .await;
}

#[tokio::test]
async fn version_4_reviews_migrate_without_a_guide() {
    use trd_core::ports::ReviewStore as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trd.db");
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
        .list_reviews(&[trd_core::review::ReviewState::Queued], 10)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].guide, None);
    assert_eq!(store.review_guide_choice(run.project).await.unwrap(), None);
}
