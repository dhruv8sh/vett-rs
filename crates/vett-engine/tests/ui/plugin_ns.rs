use vett_engine::{primitive, Cx, PrimError};

/// Doc.
#[primitive(ns = "plugin", caps = none, effect = read)]
async fn plugin_x(_cx: &Cx) -> Result<(), PrimError> { Ok(()) }

fn main() {}
