use std::sync::Arc;

use trd_testkit::contract::store_contract;
use trd_testkit::fakes::MemStore;

#[tokio::test]
async fn mem_store_satisfies_store_contract() {
    store_contract(|| Arc::new(MemStore::default())).await;
}
