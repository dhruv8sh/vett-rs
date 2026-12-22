//! The `builds` package.

use serde_json::Value;
use vett_sdk::Package;
use vett_sdk::protocol::{Declaration, Error};

pub struct Builds;

impl Package for Builds {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration::default())
    }
}
