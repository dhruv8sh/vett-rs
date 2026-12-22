//! End to end: primitives defined with `#[primitive]`, registered, and called through both
//! entry point.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};
use vett_engine::{
    Caller, Caps, Cx, ErrKind, Initiator, Journal, Mode, PrimError, PrimitiveDef, Registry,
    Services, Source, primitive,
};

/// Counts how often the destructive primitive really ran.
#[derive(Default)]
struct Counter(AtomicU32);

#[derive(Debug, Deserialize, Serialize)]
struct Greet {
    name: String,
    #[serde(default)]
    shout: bool,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mood {
    Happy,
    ChangesRequested,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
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

#[derive(Debug, Deserialize, Serialize)]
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
