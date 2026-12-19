use vett_engine::{primitive, Cx, PrimError};

/// Doc.
#[primitive(ns = "demo", effect = read)]
async fn demo_x(_cx: &Cx) -> Result<(), PrimError> { Ok(()) }

fn main() {}
