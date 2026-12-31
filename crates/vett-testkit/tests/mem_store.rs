use std::sync::Arc;

use vett_testkit::contract::store_contract;
use vett_testkit::fakes::MemStore;

#[tokio::test]
async fn mem_store_satisfies_store_contract() {
    store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_task_store_contract() {
    vett_testkit::contract::task_store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_build_store_contract() {
    vett_testkit::contract::build_store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_review_store_contract() {
    vett_testkit::contract::review_store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_state_store_contract() {
    vett_testkit::contract::state_store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_cost_store_contract() {
    vett_testkit::contract::cost_store_contract(|| Arc::new(MemStore::default())).await;
}

#[tokio::test]
async fn mem_store_satisfies_workflow_store_contract() {
    vett_testkit::contract::workflow_store_contract(|| Arc::new(MemStore::default())).await;
}
