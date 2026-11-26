use std::sync::Arc;

use trd_testkit::contract::store_contract;
use trd_testkit::fakes::MemStore;

#[tokio::test]
async fn mem_store_satisfies_store_contract() {
    store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_task_store_contract() {
    trd_testkit::contract::task_store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_build_store_contract() {
    trd_testkit::contract::build_store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_review_store_contract() {
    trd_testkit::contract::review_store_contract(|| Arc::new(MemStore::default())).await;
}
