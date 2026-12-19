use vett_engine::{primitive, Cx, PrimError};

/// Doc.
#[primitive(ns = "demo", caps = none, effect = nuke)]
async fn demo_x(_cx: &Cx) -> Result<(), PrimError> { Ok(()) }

fn main() {}
