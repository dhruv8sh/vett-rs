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
