//! End to end: primitives defined with `#[primitive]`, registered, and called through both
//! entry points (JSON and Luau). The same gate must apply to both.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use mlua::{Lua, LuaOptions, StdLib};
use serde::{Deserialize, Serialize};
use vett_engine::lua::{CxProvider, error_info_fn, install, set_cx_provider};
use vett_engine::{
    Caller, Caps, Cx, ErrKind, Initiator, Journal, LuauType, Mode, PrimError, PrimitiveDef,
    Registry, Services, Source, primitive,
};

/// Counts how often the destructive primitive really ran.
#[derive(Default)]
struct Counter(AtomicU32);

#[derive(Debug, Deserialize, Serialize, LuauType)]
struct Greet {
    name: String,
    #[serde(default)]
    shout: bool,
}

#[derive(Debug, Deserialize, Serialize, LuauType, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mood {
    Happy,
    ChangesRequested,
}

#[derive(Debug, Serialize, Deserialize, LuauType, PartialEq)]
struct Greeting {
    text: String,
    mood: Mood,
    tag: Option<String>,
}

/// Greets someone.
/// Second doc line
#[primitive(ns = "demo", caps = none, effect = read)]
async fn demo_greet(_cx: &Cx, args: Greet) -> Result<Greeting, PrimError> {
    let text = format!("hello {}", args.name);
    Ok(Greeting {
        text: if args.shout {
            text.to_uppercase()
        } else {
            text
        },
        mood: Mood::Happy,
        tag: None,
    })
}

/// Takes no arguments.
#[primitive(ns = "demo", name = "ping", caps = none, effect = read)]
async fn ping_impl(_cx: &Cx) -> Result<u32, PrimError> {
    Ok(7)
}

/// Needs exec.
#[primitive(ns = "demo", caps = exec | ui, effect = read)]
async fn demo_locked(_cx: &Cx) -> Result<(), PrimError> {
    Ok(())
}

#[derive(Debug, Deserialize, Serialize, LuauType)]
struct Wipe {
    path: String,
}

/// Removes something for good.
#[primitive(ns = "demo", caps = fs_write, effect = destructive, preview = wipe_preview)]
async fn demo_wipe(cx: &Cx, args: Wipe) -> Result<String, PrimError> {
    cx.service::<Counter>()?.0.fetch_add(1, Ordering::SeqCst);
    Ok(format!("wiped {}", args.path))
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn wipe_preview(_cx: &Cx, args: &Wipe) -> Result<serde_json::Value, PrimError> {
    Ok(serde_json::json!({ "remove": args.path }))
}

/// Always fails.
#[primitive(ns = "demo", caps = none, effect = read, boxed)]
async fn demo_fail(_cx: &Cx) -> Result<(), PrimError> {
    Err(PrimError::not_found("nothing here"))
}

/// Holds 8 KiB across an await: too big for the stack slot, so it is boxed.
#[primitive(ns = "demo", caps = none, effect = read, boxed)]
async fn demo_big(_cx: &Cx) -> Result<u8, PrimError> {
    let buf = [7u8; 8192];
    std::future::ready(()).await;
    Ok(buf[100])
}

const PRIMS: &[PrimitiveDef] = &[
    DEMO_GREET,
    PING_IMPL,
    DEMO_LOCKED,
    DEMO_WIPE,
    DEMO_FAIL,
    DEMO_BIG,
];

#[test]
fn registry_is_sound() {
    vett_engine::testing::assert_sound(PRIMS);
}

#[tokio::test]
async fn boxed_large_futures_work() {
    let e = env();
    assert_eq!(
        registry()
            .call(e.cx(Caps::all()), "demo.big", serde_json::Value::Null)
            .await
            .unwrap(),
        7
    );
}

fn registry() -> Registry {
    Registry::builder().add_static(PRIMS).build().unwrap()
}

struct Env {
    services: Arc<Services>,
    journal: Arc<Journal>,
    counter: Arc<Counter>,
}

fn env() -> Env {
    let counter = Arc::new(Counter::default());
    Env {
        services: Arc::new(Services::new().with(counter.clone())),
        journal: Arc::new(Journal::new(64)),
        counter,
    }
}

impl Env {
    fn cx(&self, grant: Caps) -> Cx {
        Cx::new(
            self.services.clone(),
            self.journal.clone(),
            Caller::new("test", Source::UserGlobal),
            grant,
        )
    }
}

// ------------------------------------------------------------------ registry & metadata

#[test]
fn defs_carry_metadata() {
    assert_eq!(DEMO_GREET.full, "demo.greet");
    assert_eq!(PING_IMPL.full, "demo.ping");
    assert_eq!(DEMO_GREET.doc, "Greets someone.\nSecond doc line");
    assert_eq!(DEMO_LOCKED.caps, Caps::EXEC | Caps::UI);
    const { assert!(DEMO_WIPE.has_preview) };
    const { assert!(DEMO_FAIL.boxed) };
    assert_eq!(
        (DEMO_GREET.args_type)(),
        "{ name: string, shout: boolean? }"
    );
    assert_eq!(
        (DEMO_GREET.ret_type)(),
        "{ text: string, mood: \"happy\" | \"changes_requested\", tag: string? }"
    );
    assert_eq!((PING_IMPL.args_type)(), "nil");
}

#[test]
fn stubs_are_deterministic_and_complete() {
    let s = vett_engine::stubs::luau_declarations(&registry());
    assert_eq!(s, vett_engine::stubs::luau_declarations(&registry()));
    assert!(s.contains("declare vett: {"));
    assert!(s.contains("\tdemo: {"));
    assert!(s.contains("\t\tgreet: (args: { name: string, shout: boolean? }) -> "));
    assert!(s.contains("\t\tping: () -> number,"));
    assert!(s.contains("--- effect: destructive; caps: fs_write"));
    for d in PRIMS {
        assert!(
            s.contains(&format!("\t\t{}: (", d.name)),
            "{} missing",
            d.full
        );
    }
}

// ------------------------------------------------------------------ JSON entry point

#[tokio::test]
async fn json_call_round_trips() {
    let e = env();
    let out = registry()
        .call(
            e.cx(Caps::all()),
            "demo.greet",
            serde_json::json!({"name": "ada", "shout": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        out,
        serde_json::json!({"text": "HELLO ADA", "mood": "happy", "tag": null})
    );
    let out = registry()
        .call(e.cx(Caps::all()), "demo.ping", serde_json::Value::Null)
        .await
        .unwrap();
    assert_eq!(out, 7);
}

#[tokio::test]
async fn json_bad_args_are_invalid_args_naming_the_primitive() {
    let e = env();
    let err = registry()
        .call(
            e.cx(Caps::all()),
            "demo.greet",
            serde_json::json!({"nam": "x"}),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrKind::InvalidArgs);
    assert!(err.message.contains("demo.greet"), "{}", err.message);
}

#[tokio::test]
async fn unknown_primitive_suggests() {
    let e = env();
    let err = registry()
        .call(e.cx(Caps::all()), "demo.gret", serde_json::Value::Null)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrKind::NotFound);
    assert!(
        err.message.contains("did you mean `demo.greet`"),
        "{}",
        err.message
    );
}

#[tokio::test]
async fn json_denied_without_caps() {
    let e = env();
    let err = registry()
        .call(e.cx(Caps::UI), "demo.locked", serde_json::Value::Null)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrKind::Denied);
    assert_eq!(err.missing, Caps::EXEC);
}

#[tokio::test]
async fn destructive_rules_hold_on_the_json_path() {
    let e = env();
    let r = registry();
    let args = || serde_json::json!({"path": "/tmp/x"});

    // Dry-run: preview, nothing runs.
    let out = r
        .call(
            e.cx(Caps::all()).with_mode(Mode::DryRun),
            "demo.wipe",
            args(),
        )
        .await
        .unwrap();
    assert_eq!(
        out,
        serde_json::json!({"dry_run": true, "preview": {"remove": "/tmp/x"}})
    );
    assert_eq!(e.counter.0.load(Ordering::SeqCst), 0);

    // A hook may not run it without confirmation.
    let err = r
        .call(
            e.cx(Caps::all()).with_initiator(Initiator::Hook),
            "demo.wipe",
            args(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrKind::NeedsConfirmation);
    assert_eq!(
        *err.preview.unwrap(),
        serde_json::json!({"remove": "/tmp/x"})
    );
    assert_eq!(e.counter.0.load(Ordering::SeqCst), 0);

    // Unless its manifest lists it as confirm-free.
    let free: Arc<[Arc<str>]> = Arc::from([Arc::<str>::from("demo.wipe")]);
    let out = r
        .call(
            e.cx(Caps::all())
                .with_initiator(Initiator::Hook)
                .with_confirm_free(free),
            "demo.wipe",
            args(),
        )
        .await
        .unwrap();
    assert_eq!(out, "wiped /tmp/x");

    // A person runs it directly.
    r.call(e.cx(Caps::all()), "demo.wipe", args())
        .await
        .unwrap();
    assert_eq!(e.counter.0.load(Ordering::SeqCst), 2);

    // Everything above is in the journal: preview, refusal, two runs.
    let kinds: Vec<_> = e
        .journal
        .since(0)
        .iter()
        .map(|j| (j.mode, j.error))
        .collect();
    assert_eq!(
        kinds,
        [
            (Mode::DryRun, None),
            (Mode::Live, Some(ErrKind::NeedsConfirmation)),
            (Mode::Live, None),
            (Mode::Live, None),
        ]
    );
}

#[tokio::test]
async fn missing_service_is_unavailable_not_a_panic() {
    let cx = Cx::new(
        Arc::new(Services::new()),
        Arc::new(Journal::new(4)),
        Caller::new("t", Source::UserGlobal),
        Caps::all(),
    );
    let err = registry()
        .call(cx, "demo.wipe", serde_json::json!({"path": "p"}))
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrKind::Unavailable);
}

// ------------------------------------------------------------------ Luau entry point

struct Fixed(Env, Caps, Initiator, Mode);
impl CxProvider for Fixed {
    fn cx(&self, _lua: &Lua) -> Result<Cx, PrimError> {
        Ok(self.0.cx(self.1).with_initiator(self.2).with_mode(self.3))
    }
}

fn lua_with(grant: Caps, init: Initiator, mode: Mode) -> (Lua, Arc<Counter>) {
    let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::default()).unwrap();
    let e = env();
    let counter = e.counter.clone();
    set_cx_provider(&lua, Arc::new(Fixed(e, grant, init, mode)));
    let vett = lua.create_table().unwrap();
    install(&lua, &registry(), &vett).unwrap();
    vett.set("err", error_info_fn(&lua).unwrap()).unwrap();
    vett.set_readonly(true);
    lua.globals().set("vett", vett).unwrap();
    lua.sandbox(true).unwrap();
    (lua, counter)
}

async fn eval<T: mlua::FromLuaMulti>(lua: &Lua, src: &str) -> mlua::Result<T> {
    lua.load(src).eval_async::<T>().await
}

#[tokio::test]
async fn lua_calls_primitives_with_tables() {
    let (lua, _) = lua_with(Caps::all(), Initiator::Person, Mode::Live);
    let (text, mood, tag_is_nil): (String, String, bool) = eval(
        &lua,
        "local g = vett.demo.greet({ name = 'lin' }); return g.text, g.mood, g.tag == nil",
    )
    .await
    .unwrap();
    assert_eq!(
        (text.as_str(), mood.as_str(), tag_is_nil),
        ("hello lin", "happy", true)
    );
    let n: u32 = eval(&lua, "return vett.demo.ping()").await.unwrap();
    assert_eq!(n, 7);
}

#[tokio::test]
async fn lua_errors_are_inspectable_tables() {
    let (lua, _) = lua_with(Caps::UI, Initiator::Person, Mode::Live);
    let (kind, missing, msg): (String, Vec<String>, String) = eval(
        &lua,
        r"
        local ok, e = pcall(vett.demo.locked)
        assert(not ok)
        local info = vett.err(e)
        return info.kind, info.missing, info.message
        ",
    )
    .await
    .unwrap();
    assert_eq!(kind, "denied");
    assert_eq!(missing, ["exec"]);
    assert!(msg.contains("demo.locked"));

    let kind: String = eval(
        &lua,
        "local ok, e = pcall(vett.demo.fail); return vett.err(e).kind",
    )
    .await
    .unwrap();
    assert_eq!(kind, "not_found");

    let bad: String = eval(
        &lua,
        "local ok, e = pcall(vett.demo.greet, { name = 5 }); return vett.err(e).kind",
    )
    .await
    .unwrap();
    assert_eq!(bad, "invalid_args");

    let not_prim: bool = eval(
        &lua,
        "local ok, e = pcall(error, 'plain'); return vett.err(e) == nil",
    )
    .await
    .unwrap();
    assert!(not_prim);
}

#[tokio::test]
async fn lua_dry_run_previews_and_hooks_need_confirmation() {
    let (lua, counter) = lua_with(Caps::all(), Initiator::Person, Mode::DryRun);
    let (dry, path): (bool, String) = eval(
        &lua,
        "local r = vett.demo.wipe({ path = '/w' }); return r.dry_run, r.preview.remove",
    )
    .await
    .unwrap();
    assert!(dry);
    assert_eq!(path, "/w");
    assert_eq!(counter.0.load(Ordering::SeqCst), 0);

    let (lua, counter) = lua_with(Caps::all(), Initiator::Hook, Mode::Live);
    let kind: String = eval(
        &lua,
        "local ok, e = pcall(vett.demo.wipe, { path = '/w' }); return vett.err(e).kind",
    )
    .await
    .unwrap();
    assert_eq!(kind, "needs_confirmation");
    assert_eq!(counter.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn lua_sandbox_cannot_reach_the_world() {
    let (lua, _) = lua_with(Caps::all(), Initiator::Person, Mode::Live);
    let (io, exec, file_require): (bool, bool, bool) = eval(
        &lua,
        "return io == nil, (os == nil or os.execute == nil), (pcall(require, '/etc/passwd') == false)",
    )
    .await
    .unwrap();
    assert!(io && exec && file_require);
    // The vett table is read-only under the sandbox: scripts cannot swap a primitive out.
    let tampered = eval::<()>(&lua, "vett.demo.ping = function() return 0 end").await;
    assert!(tampered.is_err());
    let tampered = eval::<()>(&lua, "vett.demo = {}").await;
    assert!(tampered.is_err());
    let still: u32 = eval(&lua, "return vett.demo.ping()").await.unwrap();
    assert_eq!(still, 7);
}

#[tokio::test]
async fn lua_and_json_agree() {
    let e = env();
    let json = registry()
        .call(
            e.cx(Caps::all()),
            "demo.greet",
            serde_json::json!({"name": "q"}),
        )
        .await
        .unwrap();
    let (lua, _) = lua_with(Caps::all(), Initiator::Person, Mode::Live);
    let v: mlua::Value = eval(&lua, "return vett.demo.greet({ name = 'q' })")
        .await
        .unwrap();
    let from_lua: serde_json::Value = mlua::LuaSerdeExt::from_value(&lua, v).unwrap();
    assert_eq!(json["text"], from_lua["text"]);
    assert_eq!(json["mood"], from_lua["mood"]);
}
