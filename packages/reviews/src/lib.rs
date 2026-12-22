//! The `reviews` package.

use serde_json::Value;
use vett_sdk::Package;
use vett_sdk::protocol::{Declaration, Error};

pub struct Reviews;

impl Package for Reviews {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration::default())
    }
}
