use vett_engine::{primitive, Cx, PrimError};

#[primitive(ns = "demo", caps = none, effect = read)]
async fn demo_x(_cx: &Cx) -> Result<(), PrimError> { Ok(()) }

fn main() {}
