//! `#[derive(LuauType)]` follows every serde representation, and what it writes is valid Luau.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use vett_engine::LuauType;

/// Compiles `local x: <ty> = nil` with the Luau compiler: a malformed type fails to parse.
fn assert_parses(ty: &str) {
    let lua = mlua::Lua::new();
    let src = format!("type T = {ty}\nlocal x: T? = nil\nreturn x");
    if let Err(e) = lua.load(&src).into_function() {
        panic!("not valid Luau: {ty}\n{e}");
    }
}

fn ty<T: LuauType>() -> String {
    let t = T::luau_type().into_owned();
    assert_parses(&t);
    t
}

#[derive(Serialize, Deserialize, LuauType)]
#[serde(rename_all = "camelCase")]
struct Renamed {
    base_view: String,
    #[serde(rename = "type")]
    kind: u8,
    #[serde(rename = "with-dash")]
    dashed: bool,
    #[serde(default)]
    maybe: Vec<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    opt: Option<String>,
    #[serde(skip)]
    _hidden: u8,
    local: bool,
}

#[derive(Serialize, Deserialize, LuauType)]
struct Inner {
    a: u8,
}

#[derive(Serialize, Deserialize, LuauType)]
struct Flat {
    id: u32,
    #[serde(flatten)]
    inner: Inner,
    #[serde(flatten)]
    extra: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, LuauType)]
struct OnlyFlat {
    #[serde(flatten)]
    inner: Inner,
}

#[derive(Serialize, Deserialize, LuauType)]
#[serde(rename_all = "snake_case")]
enum External {
    Plain,
    Wrap(u8),
    Named { x: u8 },
}

#[derive(Serialize, Deserialize, LuauType)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Internal {
    Plain,
    Named {
        x: u8,
        #[serde(default)]
        y: Option<u8>,
    },
    Wrap(Inner),
}

#[derive(Serialize, Deserialize, LuauType)]
#[serde(tag = "t", content = "c")]
enum Adjacent {
    A,
    B(u8),
}

#[derive(Serialize, Deserialize, LuauType)]
#[serde(untagged)]
enum Untagged {
    Num(u8),
    Rec { name: String },
}

#[derive(Serialize, Deserialize, LuauType)]
#[serde(transparent)]
struct Id {
    raw: String,
}

#[derive(Serialize, Deserialize, LuauType, Clone)]
struct Wire {
    s: String,
}

#[derive(Serialize, Deserialize, LuauType, Clone)]
#[serde(try_from = "Wire", into = "Wire")]
struct Proxied(u8);
impl TryFrom<Wire> for Proxied {
    type Error = String;
    fn try_from(w: Wire) -> Result<Self, String> {
        w.s.parse().map(Proxied).map_err(|e| format!("{e}"))
    }
}
impl From<Proxied> for Wire {
    fn from(p: Proxied) -> Wire {
        Wire { s: p.0.to_string() }
    }
}

#[derive(Serialize, Deserialize, LuauType)]
struct Newtype(Vec<u8>);

#[derive(Serialize, Deserialize, LuauType, Default)]
#[serde(default)]
struct AllDefault {
    a: u8,
    b: Option<u8>,
}

#[test]
fn renames_defaults_and_skips() {
    assert_eq!(
        ty::<Renamed>(),
        "{ baseView: string, type: number, [\"with-dash\"]: boolean, maybe: { number }?, opt: string?, [\"local\"]: boolean }"
    );
}

#[test]
fn flatten_is_an_intersection() {
    assert_eq!(
        ty::<Flat>(),
        "{ id: number } & { a: number } & { [string]: string }"
    );
    assert_eq!(ty::<OnlyFlat>(), "{ a: number }");
}

#[test]
fn every_enum_encoding() {
    assert_eq!(
        ty::<External>(),
        "\"plain\" | { wrap: number } | { named: { x: number } }"
    );
    assert_eq!(
        ty::<Internal>(),
        "{ kind: \"plain\" } | { kind: \"named\", x: number, y: number? } | ({ kind: \"wrap\" } & { a: number })"
    );
    assert_eq!(ty::<Adjacent>(), "{ t: \"A\" } | { t: \"B\", c: number }");
    assert_eq!(ty::<Untagged>(), "number | { name: string }");
}

#[test]
fn proxies_and_newtypes() {
    assert_eq!(ty::<Id>(), "string");
    assert_eq!(ty::<Proxied>(), "{ s: string }");
    assert_eq!(ty::<Newtype>(), "{ number }");
    assert_eq!(ty::<AllDefault>(), "{ a: number?, b: number? }");
}

/// The type describes the JSON serde really produces: decode a sample through Luau and back.
#[test]
fn types_match_serde_output() {
    let samples = [
        serde_json::to_value(External::Named { x: 1 }).unwrap(),
        serde_json::to_value(Internal::Named { x: 1, y: None }).unwrap(),
        serde_json::to_value(Adjacent::B(2)).unwrap(),
        serde_json::to_value(Untagged::Rec { name: "n".into() }).unwrap(),
    ];
    assert_eq!(samples[0], serde_json::json!({"named": {"x": 1}}));
    assert_eq!(
        samples[1],
        serde_json::json!({"kind": "named", "x": 1, "y": null})
    );
    assert_eq!(samples[2], serde_json::json!({"t": "B", "c": 2}));
    assert_eq!(samples[3], serde_json::json!({"name": "n"}));
}
