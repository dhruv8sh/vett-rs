//! The `milestones` package.

use serde_json::Value;
use vett_sdk::Package;
use vett_sdk::protocol::{Declaration, Error};

pub struct Milestones;

impl Package for Milestones {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration::default())
    }
}
