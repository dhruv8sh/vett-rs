use vett_engine::LuauType;

#[derive(serde::Deserialize, LuauType)]
struct S {
    #[serde(flatten)]
    inner: std::collections::HashMap<String, u32>,
}

fn main() {}
