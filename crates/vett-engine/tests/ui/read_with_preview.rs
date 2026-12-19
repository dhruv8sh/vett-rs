use vett_engine::{primitive, Cx, PrimError};

/// Doc.
#[primitive(ns = "demo", caps = none, effect = read, preview = p)]
async fn demo_x(_cx: &Cx) -> Result<(), PrimError> { Ok(()) }
async fn p(_cx: &Cx) -> Result<(), PrimError> { Ok(()) }

fn main() {}
