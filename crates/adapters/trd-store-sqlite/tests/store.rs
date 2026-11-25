use std::sync::Arc;

use trd_core::error::PortErrorKind;
use trd_core::ports::Store;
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
