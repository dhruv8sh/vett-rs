//! End to end: the fixture plugin started by a real `PluginHost`, its methods merged into a
//! real `Registry`, and called through `Registry::call` with a `Cx`, so the engine's gate
//! (caps, dry-run, confirmation, timeouts) runs exactly as for built-in primitives.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use vett_engine::{
    Caller, Caps, Cx, Effect, ErrKind, Initiator, Journal, Mode, PrimError, Registry, Services,
    Source,
};
use vett_plugin::{
    HandshakeError, PluginConfig, PluginError, PluginEvent, PluginEventKind, PluginHost,
    PluginSpec, PluginState, RestartPolicy,
};

const FIXTURE: &str = env!("CARGO_BIN_EXE_vett-plugin-fixture");

fn config() -> PluginConfig {
    PluginConfig {
        call_timeout: Duration::from_secs(10),
        init_timeout: Duration::from_secs(10),
        shutdown_timeout: Duration::from_secs(3),
        restart: RestartPolicy {
            base_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(200),
            max_restarts: 3,
            window: Duration::from_secs(60),
        },
        ..PluginConfig::default()
    }
}

fn spec(args: &[&str]) -> PluginSpec {
    let mut command = vec![FIXTURE.to_owned()];
    command.extend(args.iter().map(|a| (*a).to_owned()));
    let mut s = PluginSpec::new("fx", command, std::env::temp_dir());
    s.max_caps = Caps::PLUGIN | Caps::FS_WRITE;
    s.config = config();
    s
}

fn cx(grant: Caps) -> Cx {
    Cx::new(
        Arc::new(Services::new()),
        Arc::new(Journal::new(64)),
        Caller::new("pkg", Source::UserGlobal),
        grant,
    )
}

fn all() -> Cx {
    cx(Caps::PLUGIN | Caps::FS_WRITE)
}

async fn start(s: PluginSpec) -> (PluginHost, Registry) {
    let host = PluginHost::new("9.9.9");
    let prims = host.start(s).await.expect("plugin starts");
    let reg = Registry::builder()
        .build()
        .unwrap()
        .with_dynamic(prims)
        .unwrap();
    (host, reg)
}

async fn call(reg: &Registry, cx: Cx, method: &str, args: Value) -> Result<Value, PrimError> {
    reg.call(cx, &format!("plugin.fx.{method}"), args).await
}

/// Polls until the plugin reaches a state matching `want`, for at most 10s.
async fn wait_for(
    host: &PluginHost,
    want: impl Fn(&vett_plugin::PluginStatus) -> bool,
) -> vett_plugin::PluginStatus {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let s = host.status("fx").unwrap();
        if want(&s) {
            return s;
        }
        assert!(Instant::now() < until, "stuck in {s:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn start_err(s: PluginSpec) -> PluginError {
    PluginHost::new("1").start(s).await.unwrap_err()
}

#[tokio::test]
async fn handshake_registers_methods_as_primitives() {
    let (host, reg) = start(spec(&[])).await;
    let put = reg.get("plugin.fx.put").unwrap();
    assert!(put.is_dynamic());
    assert_eq!(put.caps(), Caps::PLUGIN | Caps::FS_WRITE);
    assert_eq!(put.effect(), Effect::Write);
    assert_eq!(put.doc(), "The put method.");
    assert_eq!(put.args_type(), "any");
    assert_eq!(reg.get("plugin.fx.echo").unwrap().caps(), Caps::PLUGIN);
    assert_eq!(reg.len(), 12);
    let st = host.status("fx").unwrap();
    assert_eq!(st.state, PluginState::Running);
    assert_eq!(st.version.as_deref(), Some("1.0.0"));
    assert!(st.pid.is_some());
    assert_eq!(host.statuses().len(), 1);
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn handshake_rejects_each_rule() {
    use HandshakeError as H;
    let rejected = |e: PluginError| match e {
        PluginError::Rejected { error, .. } => error,
        other => panic!("not a rejection: {other}"),
    };
    assert_eq!(
        rejected(start_err(spec(&["init=bad_name"])).await),
        H::BadMethodName("Bad-Name".into())
    );
    assert_eq!(
        rejected(start_err(spec(&["init=dup"])).await),
        H::DuplicateMethod("echo".into())
    );
    assert_eq!(
        rejected(start_err(spec(&["init=no_doc"])).await),
        H::NoDoc("put".into())
    );
    let e = start_err(spec(&["init=no_preview"])).await;
    assert!(e.to_string().contains("must set `preview: true`"), "{e}");
    assert_eq!(
        rejected(e),
        H::NoPreview {
            method: "put".into(),
            effect: Effect::Write
        }
    );
    assert!(matches!(
        rejected(start_err(spec(&["init=bad_cap"])).await),
        H::UnknownCap { .. }
    ));
    assert!(matches!(
        rejected(start_err(spec(&["init=bad_effect"])).await),
        H::Malformed(_)
    ));
    assert!(matches!(
        rejected(start_err(spec(&["init=malformed"])).await),
        H::Malformed(_)
    ));
    assert_eq!(
        rejected(start_err(spec(&["init=bad_protocol"])).await),
        H::Protocol { got: 2 }
    );
}

#[tokio::test]
async fn handshake_failures_are_reported() {
    let e = start_err(spec(&["init=error"])).await;
    assert!(
        matches!(&e, PluginError::Handshake { reason, .. } if reason.contains("not today")),
        "{e}"
    );
    let e = start_err(spec(&["init=garbage"])).await;
    assert!(
        matches!(&e, PluginError::Handshake { reason, .. } if reason.contains("protocol error")),
        "{e}"
    );
    let e = start_err(spec(&["init=exit"])).await;
    assert!(
        matches!(&e, PluginError::Handshake { reason, .. } if reason.contains("closed its output")),
        "{e}"
    );
    let mut s = spec(&["init=no_reply"]);
    s.config.init_timeout = Duration::from_millis(300);
    let e = start_err(s).await;
    assert!(
        matches!(&e, PluginError::Handshake { reason, .. } if reason.contains("within 300ms")),
        "{e}"
    );
}

#[tokio::test]
async fn failed_start_leaves_a_diagnostic_and_can_be_retried() {
    let host = PluginHost::new("1");
    let e = host.start(spec(&["init=exit"])).await.unwrap_err();
    let st = host.status("fx").unwrap();
    assert_eq!(st.state, PluginState::Failed);
    assert_eq!(st.last_error.as_deref(), Some(e.to_string().as_str()));
    // stderr is captured asynchronously; give it a moment.
    let until = Instant::now() + Duration::from_secs(5);
    while !host
        .status("fx")
        .unwrap()
        .stderr_tail
        .iter()
        .any(|l| l == "boom on init")
    {
        assert!(Instant::now() < until, "stderr not captured");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(host.start(spec(&[])).await.is_ok());
    host.stop_all().await;
}

#[tokio::test]
async fn spec_is_checked_before_spawning() {
    let mut s = spec(&[]);
    s.name = "Bad".into();
    assert_eq!(start_err(s).await, PluginError::BadName("Bad".into()));
    let mut s = spec(&[]);
    s.argv.clear();
    assert_eq!(start_err(s).await, PluginError::EmptyCommand("fx".into()));
    let mut s = spec(&[]);
    s.argv = vec!["/definitely/not/a/program".into()];
    assert!(matches!(start_err(s).await, PluginError::Spawn { .. }));
}

#[tokio::test]
async fn max_caps_bound_the_plugin() {
    // The package lacks `plugin`: it may not start plugins at all.
    let mut s = spec(&[]);
    s.max_caps = Caps::FS_WRITE;
    assert_eq!(start_err(s).await, PluginError::Denied("fx".into()));
    // The plugin declares `fs_write`, beyond what the package holds.
    let mut s = spec(&[]);
    s.max_caps = Caps::PLUGIN | Caps::FS_READ;
    match start_err(s).await {
        PluginError::Rejected {
            error: HandshakeError::CapsExceedGrant { method, excess, .. },
            ..
        } => {
            assert_eq!(method, "put");
            assert_eq!(excess, Caps::FS_WRITE);
        }
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn calls_round_trip_through_the_registry() {
    let (host, reg) = start(spec(&[])).await;
    let r = call(&reg, all().with_trace(42), "echo", json!({"x": [1, "two"]}))
        .await
        .unwrap();
    assert_eq!(
        r,
        json!({"args": {"x": [1, "two"]}, "preview": false, "dry_run": false,
               "caller": {"package": "pkg"}, "trace": 42})
    );
    assert_eq!(
        call(&reg, all(), "log", Value::Null).await.unwrap(),
        json!(true)
    );
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn every_plugin_method_requires_the_plugin_cap() {
    let (host, reg) = start(spec(&[])).await;
    let e = call(&reg, cx(Caps::FS_WRITE), "echo", Value::Null)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::Denied);
    assert_eq!(e.missing, Caps::PLUGIN);
    // `plugin` alone is not enough for a method that declares more.
    let e = call(&reg, cx(Caps::PLUGIN), "put", Value::Null)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::Denied);
    assert_eq!(e.missing, Caps::FS_WRITE);
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn dry_run_sends_preview_and_nothing_runs() {
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("rec");
    let rec_arg = format!("record={}", rec.display());
    let (host, reg) = start(spec(&[&rec_arg])).await;
    let c = all().with_mode(Mode::DryRun);
    let r = call(&reg, c.clone(), "put", json!({"path": "a"}))
        .await
        .unwrap();
    assert_eq!(
        r,
        json!({"dry_run": true, "preview": {"preview": true, "dry_run": true, "args": {"path": "a"}}})
    );
    assert_eq!(c.journal().since(0)[0].primitive, "plugin.fx.put");
    // Reads run for real in a dry run.
    let r = call(&reg, c, "echo", Value::Null).await.unwrap();
    assert_eq!(r["preview"], false);
    assert_eq!(r["dry_run"], true);
    // Live: runs.
    let r = call(&reg, all(), "put", json!({"path": "b"}))
        .await
        .unwrap();
    assert_eq!(r["preview"], false);
    host.stop("fx").await.unwrap();
    let log = std::fs::read_to_string(&rec).unwrap();
    assert_eq!(log.matches("live:put").count(), 1, "{log}");
}

#[tokio::test]
async fn destructive_calls_without_a_person_need_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("rec");
    let rec_arg = format!("record={}", rec.display());
    let (host, reg) = start(spec(&[&rec_arg])).await;
    let e = call(
        &reg,
        all().with_initiator(Initiator::Hook),
        "wipe",
        json!({"all": true}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrKind::NeedsConfirmation);
    assert_eq!(e.preview.unwrap()["preview"], true);
    // Allowed when the manifest says so.
    let ok = all()
        .with_initiator(Initiator::Hook)
        .with_confirm_free(Arc::from([Arc::<str>::from("plugin.fx.wipe")]));
    assert_eq!(
        call(&reg, ok, "wipe", Value::Null).await.unwrap()["preview"],
        false
    );
    host.stop("fx").await.unwrap();
    let log = std::fs::read_to_string(&rec).unwrap();
    assert_eq!(log.matches("live:wipe").count(), 1, "{log}");
}

#[tokio::test]
async fn errors_map_to_prim_errors() {
    let (host, reg) = start(spec(&[])).await;
    let fail = |args: Value| {
        let reg = reg.clone();
        async move { call(&reg, all(), "fail", args).await.unwrap_err() }
    };
    let e =
        fail(json!({"message": "moved", "data": {"kind": "conflict", "retryable": false}})).await;
    assert_eq!(e.kind, ErrKind::Conflict);
    assert!(!e.retryable);
    assert_eq!(e.message, "plugin.fx.fail: moved");
    let e = fail(json!({"data": {"kind": "not_found"}})).await;
    assert_eq!((e.kind, e.retryable), (ErrKind::NotFound, false));
    let e = fail(json!({"data": {"kind": "made_up"}})).await;
    assert_eq!((e.kind, e.retryable), (ErrKind::External, true));
    let e = fail(json!({})).await;
    assert_eq!(e.kind, ErrKind::External);
    let e = fail(json!({"code": -32602})).await;
    assert_eq!(e.kind, ErrKind::InvalidArgs);
    // The plugin stays healthy after errors.
    assert!(call(&reg, all(), "echo", Value::Null).await.is_ok());
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn plugin_requests_to_vett_are_refused() {
    let (host, reg) = start(spec(&[])).await;
    let r = call(&reg, all(), "ask", Value::Null).await.unwrap();
    assert_eq!(r["host_error"]["code"], -32601);
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn concurrent_calls_complete_out_of_order() {
    let (host, reg) = start(spec(&[])).await;
    let t0 = Instant::now();
    let slow = {
        let reg = reg.clone();
        tokio::spawn(async move {
            let r = call(&reg, all(), "sleep", json!({"ms": 600})).await;
            (r, Instant::now())
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let fast = call(&reg, all(), "sleep", json!({"ms": 10})).await.unwrap();
    let fast_done = Instant::now();
    let (slow, slow_done) = slow.await.unwrap();
    assert_eq!(fast, json!(10));
    assert_eq!(slow.unwrap(), json!(600));
    assert!(
        fast_done < slow_done,
        "the fast call waited for the slow one"
    );
    assert!(t0.elapsed() < Duration::from_millis(1500));

    let calls: Vec<_> = (0..64)
        .map(|i| {
            let reg = reg.clone();
            tokio::spawn(async move { (i, call(&reg, all(), "echo", json!(i)).await) })
        })
        .collect();
    for c in calls {
        let (i, r) = c.await.unwrap();
        assert_eq!(r.unwrap()["args"], json!(i));
    }
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn plugin_timeout_and_cx_timeout_both_apply() {
    let mut s = spec(&[]);
    s.config.call_timeout = Duration::from_millis(200);
    let (host, reg) = start(s).await;
    let t0 = Instant::now();
    let e = call(&reg, all(), "sleep", json!({"ms": 3000}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::Timeout);
    assert!(e.retryable);
    assert!(t0.elapsed() < Duration::from_secs(2));
    // The Cx deadline, when shorter, wins.
    let t0 = Instant::now();
    let e = call(
        &reg,
        all().with_timeout(Some(Duration::from_millis(50))),
        "sleep",
        json!({"ms": 3000}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrKind::Timeout);
    assert!(t0.elapsed() < Duration::from_millis(190));
    // The plugin is still usable.
    assert!(call(&reg, all(), "echo", Value::Null).await.is_ok());
    assert_eq!(host.status("fx").unwrap().restarts, 0);
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn crash_fails_in_flight_calls_then_restarts() {
    let (host, reg) = start(spec(&[])).await;
    let pid = host.status("fx").unwrap().pid;
    let pending = {
        let reg = reg.clone();
        tokio::spawn(async move { call(&reg, all(), "sleep", json!({"ms": 8000})).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let t0 = Instant::now();
    let e = call(&reg, all(), "die", Value::Null).await.unwrap_err();
    assert_eq!(e.kind, ErrKind::External);
    assert!(e.retryable);
    let e = pending.await.unwrap().unwrap_err();
    assert_eq!(e.kind, ErrKind::External);
    assert!(e.retryable);
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "in-flight call waited out its sleep"
    );

    let st = wait_for(&host, |s| s.state == PluginState::Running && s.restarts > 0).await;
    assert_eq!(st.restarts, 1);
    assert_ne!(st.pid, pid);
    assert!(st.last_error.unwrap().contains("exited"));
    assert!(st.stderr_tail.iter().any(|l| l == "dying on request"));
    assert_eq!(
        call(&reg, all(), "echo", json!(1)).await.unwrap()["args"],
        1
    );
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn protocol_violations_kill_and_restart() {
    for method in ["garbage", "huge"] {
        let (host, reg) = start(spec(&[])).await;
        let e = call(&reg, all(), method, Value::Null).await.unwrap_err();
        assert_eq!(e.kind, ErrKind::External, "{method}");
        assert!(e.message.contains("protocol error"), "{method}: {e}");
        let st = wait_for(&host, |s| s.state == PluginState::Running && s.restarts > 0).await;
        assert_eq!(st.restarts, 1);
        if method == "huge" {
            assert!(st.last_error.unwrap().contains("exceeds"));
        }
        assert!(call(&reg, all(), "echo", Value::Null).await.is_ok());
        host.stop("fx").await.unwrap();
    }
}

#[tokio::test]
async fn too_many_crashes_mark_the_plugin_failed() {
    let (host, reg) = start(spec(&["exit_after_init_ms=30"])).await;
    let st = wait_for(&host, |s| s.state == PluginState::Failed).await;
    assert_eq!(st.restarts, 3);
    assert!(
        st.last_error
            .as_deref()
            .unwrap()
            .contains("crashed 4 times"),
        "{st:?}"
    );
    assert!(st.pid.is_none());
    let e = call(&reg, all(), "echo", Value::Null).await.unwrap_err();
    assert_eq!(e.kind, ErrKind::Unavailable);
    assert!(!e.retryable);
    assert!(e.message.contains("has failed"), "{e}");
    // A failed plugin can be stopped and started again.
    host.stop("fx").await.unwrap();
    assert_eq!(host.status("fx").unwrap().state, PluginState::Stopped);
}

#[tokio::test]
async fn changed_methods_after_restart_fail_the_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let marker = format!("marker={}", dir.path().join("m").display());
    let (host, reg) = start(spec(&[&marker, "then=extra_method"])).await;
    let _ = call(&reg, all(), "die", Value::Null).await;
    let st = wait_for(&host, |s| s.state == PluginState::Failed).await;
    assert!(
        st.last_error.unwrap().contains("different methods"),
        "the restarted plugin must not silently change its primitives"
    );
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn environment_is_cleared_except_the_allowlist() {
    let mut s = spec(&[]);
    s.env_allow = vec!["HOME".into(), "VETT_PLUGIN_SURELY_UNSET".into()];
    s.env = vec![("FIXTURE_FLAG".into(), "on".into())];
    let (host, reg) = start(s).await;
    let env = call(&reg, all(), "env", Value::Null).await.unwrap();
    let env = env.as_object().unwrap();
    assert_eq!(env["FIXTURE_FLAG"], "on");
    assert_eq!(
        env.get("HOME").and_then(Value::as_str),
        std::env::var("HOME").ok().as_deref()
    );
    assert!(!env.contains_key("PATH"));
    assert!(!env.contains_key("VETT_PLUGIN_SURELY_UNSET"));
    for k in env.keys() {
        assert!(
            k == "HOME" || k == "FIXTURE_FLAG" || k.starts_with("__"),
            "unexpected variable {k}"
        );
    }
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn stop_is_graceful() {
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("rec");
    let rec_arg = format!("record={}", rec.display());
    let (host, reg) = start(spec(&[&rec_arg])).await;
    host.stop("fx").await.unwrap();
    let log = std::fs::read_to_string(&rec).unwrap();
    assert_eq!(log.lines().collect::<Vec<_>>(), ["shutdown", "exit"]);
    let st = host.status("fx").unwrap();
    assert_eq!(st.state, PluginState::Stopped);
    assert_eq!(st.pid, None);
    let e = call(&reg, all(), "echo", Value::Null).await.unwrap_err();
    assert_eq!(e.kind, ErrKind::Unavailable);
    assert!(e.message.contains("stopped"));
    assert!(reg.without_plugin("fx").is_empty());
    // Stopping twice is harmless; starting again works.
    host.stop("fx").await.unwrap();
    let prims = host.start(spec(&[])).await.unwrap();
    assert_eq!(prims.len(), 12);
    host.stop("fx").await.unwrap();
}

#[tokio::test]
async fn stop_kills_a_plugin_that_ignores_shutdown() {
    let mut s = spec(&["ignore_shutdown"]);
    s.config.shutdown_timeout = Duration::from_millis(300);
    let (host, _reg) = start(s).await;
    let t0 = Instant::now();
    host.stop("fx").await.unwrap();
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    assert_eq!(host.status("fx").unwrap().state, PluginState::Stopped);
}

#[tokio::test]
async fn host_bookkeeping() {
    let host = PluginHost::new("1");
    assert_eq!(
        host.stop("nope").await.unwrap_err(),
        PluginError::NotFound("nope".into())
    );
    assert!(host.status("nope").is_none());
    host.start(spec(&[])).await.unwrap();
    assert_eq!(
        host.start(spec(&[])).await.unwrap_err(),
        PluginError::AlreadyRunning("fx".into())
    );
    host.stop_all().await;
    assert_eq!(host.statuses()[0].state, PluginState::Stopped);
}

#[tokio::test]
async fn cancel_is_sent_when_a_call_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let rec = dir.path().join("rec");
    let rec_arg = format!("record={}", rec.display());
    let mut s = spec(&[&rec_arg]);
    s.config.call_timeout = Duration::from_millis(100);
    let (host, reg) = start(s).await;
    let e = call(&reg, all(), "sleep", json!({"ms": 1000}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrKind::Timeout);
    host.stop("fx").await.unwrap();
    let log = std::fs::read_to_string(&rec).unwrap();
    assert!(log.lines().next() == Some("cancel"), "{log}");
}

/// Events received so far, without waiting.
fn drain(rx: &mut tokio::sync::broadcast::Receiver<PluginEvent>) -> Vec<PluginEventKind> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        assert_eq!(e.plugin, "fx");
        v.push(e.kind);
    }
    v
}

/// Strips the variable parts (pids, messages) to compare sequences.
fn shape(k: &PluginEventKind) -> String {
    match k {
        PluginEventKind::Started { version, .. } => format!("started {version}"),
        PluginEventKind::Crashed { .. } => "crashed".into(),
        PluginEventKind::Restarting { attempt, after_ms } => {
            format!("restarting {attempt} {after_ms}")
        }
        PluginEventKind::Failed { .. } => "failed".into(),
        PluginEventKind::Stopped => "stopped".into(),
    }
}

#[tokio::test]
async fn events_follow_crash_and_restart() {
    let host = PluginHost::new("1");
    let mut rx = host.subscribe();
    let prims = host.start(spec(&[])).await.unwrap();
    let reg = Registry::builder()
        .build()
        .unwrap()
        .with_dynamic(prims)
        .unwrap();
    let _ = call(&reg, all(), "die", Value::Null).await;
    wait_for(&host, |s| s.state == PluginState::Running && s.restarts > 0).await;
    host.stop("fx").await.unwrap();
    let events = drain(&mut rx);
    assert_eq!(
        events.iter().map(shape).collect::<Vec<_>>(),
        [
            "started 1.0.0",
            "crashed",
            "restarting 1 20",
            "started 1.0.0",
            "stopped"
        ]
    );
    let PluginEventKind::Crashed { error, stderr_tail } = &events[1] else {
        unreachable!()
    };
    assert!(error.contains("exited"), "{error}");
    let _ = stderr_tail; // captured concurrently with the exit: may or may not hold the last line.
    let (PluginEventKind::Started { pid: a, .. }, PluginEventKind::Started { pid: b, .. }) =
        (&events[0], &events[3])
    else {
        unreachable!()
    };
    assert!(a.is_some() && b.is_some() && a != b);
    let json = serde_json::to_value(&events[2]).unwrap();
    assert_eq!(
        json,
        json!({"kind": "restarting", "attempt": 1, "after_ms": 20})
    );
}

#[tokio::test]
async fn events_follow_the_restart_limit_to_failed() {
    let host = PluginHost::new("1");
    let mut rx = host.subscribe();
    host.start(spec(&["exit_after_init_ms=30"])).await.unwrap();
    wait_for(&host, |s| s.state == PluginState::Failed).await;
    let got: Vec<String> = drain(&mut rx).iter().map(shape).collect();
    assert_eq!(
        got,
        [
            "started 1.0.0",
            "crashed",
            "restarting 1 20",
            "started 1.0.0",
            "crashed",
            "restarting 2 40",
            "started 1.0.0",
            "crashed",
            "restarting 3 80",
            "started 1.0.0",
            "crashed",
            "failed",
        ]
    );
    host.stop("fx").await.unwrap();
    assert_eq!(
        drain(&mut rx).iter().map(shape).collect::<Vec<_>>(),
        ["stopped"]
    );
}

#[tokio::test]
async fn failed_start_emits_failed() {
    let host = PluginHost::new("1");
    let mut rx = host.subscribe();
    let _ = host.start(spec(&["init=exit"])).await.unwrap_err();
    assert_eq!(
        drain(&mut rx).iter().map(shape).collect::<Vec<_>>(),
        ["failed"]
    );
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    rustix::process::test_kill_process(pid).is_ok()
}

#[cfg(unix)]
async fn assert_gone(pid: u32) {
    // An orphan is reaped by init shortly after it dies: poll.
    let until = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        assert!(Instant::now() < until, "process {pid} survived its plugin");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stop_takes_the_whole_process_group() {
    let (host, reg) = start(spec(&[])).await;
    let pid = call(&reg, all(), "spawn_child", Value::Null).await.unwrap();
    let pid = u32::try_from(pid.as_u64().unwrap()).unwrap();
    assert!(alive(pid));
    host.stop("fx").await.unwrap();
    assert_gone(pid).await;
}

#[cfg(unix)]
#[tokio::test]
async fn ignored_shutdown_and_crashes_take_the_group_too() {
    let mut s = spec(&["ignore_shutdown"]);
    s.config.shutdown_timeout = Duration::from_millis(200);
    let (host, reg) = start(s).await;
    let child = call(&reg, all(), "spawn_child", Value::Null).await.unwrap();
    host.stop("fx").await.unwrap();
    assert_gone(u32::try_from(child.as_u64().unwrap()).unwrap()).await;

    let (host, reg) = start(spec(&[])).await;
    let child = call(&reg, all(), "spawn_child", Value::Null).await.unwrap();
    let _ = call(&reg, all(), "die", Value::Null).await;
    assert_gone(u32::try_from(child.as_u64().unwrap()).unwrap()).await;
    host.stop("fx").await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_the_host_kills_the_group() {
    let (host, reg) = start(spec(&[])).await;
    let child = call(&reg, all(), "spawn_child", Value::Null).await.unwrap();
    let plugin = host.status("fx").unwrap().pid.unwrap();
    drop(host);
    assert_gone(u32::try_from(child.as_u64().unwrap()).unwrap()).await;
    assert_gone(plugin).await;
}
