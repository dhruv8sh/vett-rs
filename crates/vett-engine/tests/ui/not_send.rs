use vett_engine::{primitive, Cx, PrimError};

/// Holds an Rc across an await.
#[primitive(ns = "demo", caps = none, effect = read)]
async fn demo_x(_cx: &Cx) -> Result<u8, PrimError> {
    let rc = std::rc::Rc::new(1u8);
    std::future::ready(()).await;
    Ok(*rc)
}

fn main() {}
