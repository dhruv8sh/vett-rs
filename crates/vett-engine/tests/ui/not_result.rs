use vett_engine::{primitive, Cx, PrimError};

/// Doc.
#[primitive(ns = "demo", caps = none, effect = read)]
async fn demo_x(_cx: &Cx) -> u32 { 1 }

fn main() {}
