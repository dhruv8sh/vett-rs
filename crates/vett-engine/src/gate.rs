//! The single place every call is checked: capabilities, dry-run, confirmation, timeout and
//! journaling. Both the static (macro-generated) and the dynamic (plugin) paths go through
//! these functions, so the rules cannot drift between them.

use std::future::Future;

use serde::Serialize;

use crate::caps::Caps;
use crate::cx::{Cx, Initiator, Mode};
use crate::effect::Effect;
use crate::error::{ErrKind, PrimError};
use crate::journal::Entry;

/// What the gate needs to know about a primitive.
#[derive(Debug, Clone, Copy)]
pub struct Meta<'a> {
    pub full: &'a str,
    pub caps: Caps,
    pub effect: Effect,
}

/// How a call proceeds after the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Run the primitive.
    Live,
    /// Dry-run: run the preview and return it.
    Preview,
    /// Destructive without a person: run the preview and fail with `NeedsConfirmation`.
    Confirm,
}

/// The result of a gated call.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome<R> {
    Done(R),
    /// A dry-run preview: what the call would have done.
    Preview(serde_json::Value),
}

impl<R: Serialize> Outcome<R> {
    /// The JSON shape scripts and the wire see. A preview is `{dry_run = true, preview = ...}`.
    pub fn into_json(self) -> Result<serde_json::Value, PrimError> {
        match self {
            Outcome::Done(r) => to_json(&r),
            Outcome::Preview(p) => Ok(preview_json(p)),
        }
    }
}

pub fn preview_json(p: serde_json::Value) -> serde_json::Value {
    let mut m = serde_json::Map::with_capacity(2);
    m.insert("dry_run".into(), serde_json::Value::Bool(true));
    m.insert("preview".into(), p);
    serde_json::Value::Object(m)
}

pub fn to_json<T: Serialize + ?Sized>(v: &T) -> Result<serde_json::Value, PrimError> {
    serde_json::to_value(v)
        .map_err(|e| PrimError::internal(format!("result does not serialize: {e}")))
}

/// Decides how a call proceeds. Pure: no I/O, no allocation on success.
pub fn gate(meta: Meta<'_>, cx: &Cx) -> Result<Route, PrimError> {
    if !cx.reach().allows(meta.caps, meta.effect) {
        let why = cx.reach().refusal(meta.full);
        return Err(PrimError::new(ErrKind::Denied, why));
    }
    let missing = meta.caps - cx.grant();
    if !missing.is_empty() {
        return Err(PrimError::denied(meta.full, missing));
    }
    if !meta.effect.mutates() {
        return Ok(Route::Live);
    }
    if cx.mode() == Mode::DryRun {
        return Ok(Route::Preview);
    }
    if meta.effect == Effect::Destructive
        && cx.initiator() != Initiator::Person
        && !cx.is_confirm_free(meta.full)
    {
        return Ok(Route::Confirm);
    }
    Ok(Route::Live)
}

/// Runs the live call under the context's timeout and journals it when it mutates.
pub async fn run_live<R, F>(meta: Meta<'_>, cx: &Cx, fut: F) -> Result<Outcome<R>, PrimError>
where
    F: Future<Output = Result<R, PrimError>>,
{
    let res = match cx.timeout() {
        Some(t) => tokio::time::timeout(t, fut)
            .await
            .unwrap_or_else(|_| Err(PrimError::timeout(meta.full, t))),
        None => fut.await,
    };
    if meta.effect.mutates() {
        journal(meta, cx, serde_json::Value::Null, res.as_ref().err());
    }
    res.map(Outcome::Done)
}

/// Runs the preview. For `Route::Confirm` the preview becomes a `NeedsConfirmation` error.
pub async fn run_preview<R, F>(
    meta: Meta<'_>,
    cx: &Cx,
    route: Route,
    fut: F,
) -> Result<Outcome<R>, PrimError>
where
    F: Future<Output = Result<serde_json::Value, PrimError>>,
{
    let res = match cx.timeout() {
        Some(t) => tokio::time::timeout(t, fut)
            .await
            .unwrap_or_else(|_| Err(PrimError::timeout(meta.full, t))),
        None => fut.await,
    };
    let preview = match res {
        Ok(p) => p,
        Err(e) => {
            journal(meta, cx, serde_json::Value::Null, Some(&e));
            return Err(e);
        }
    };
    if route == Route::Confirm {
        let e = PrimError::needs_confirmation(meta.full, preview.clone());
        journal(meta, cx, preview, Some(&e));
        return Err(e);
    }
    journal(meta, cx, preview.clone(), None);
    Ok(Outcome::Preview(preview))
}

fn journal(meta: Meta<'_>, cx: &Cx, preview: serde_json::Value, err: Option<&PrimError>) {
    cx.journal().record(Entry {
        seq: 0,
        at_ms: 0,
        trace: cx.trace(),
        primitive: meta.full.to_owned(),
        package: cx.caller().package.to_string(),
        effect: meta.effect,
        mode: cx.mode(),
        initiator: cx.initiator(),
        preview,
        error: err.map(|e| e.kind),
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::cx::{Caller, Source};
    use crate::journal::Journal;
    use crate::reach::Reach;
    use crate::services::Services;

    fn cx(grant: Caps) -> Cx {
        Cx::new(
            Arc::new(Services::new()),
            Arc::new(Journal::new(16)),
            Caller::new("t", Source::UserGlobal),
            grant,
        )
    }
    const fn meta(caps: Caps, effect: Effect) -> Meta<'static> {
        Meta {
            full: "x.y",
            caps,
            effect,
        }
    }

    #[test]
    fn a_limited_reach_refuses_the_preview_and_the_confirmed_call_alike() {
        let call = meta(Caps::STORE_WRITE, Effect::Write);
        let phone = cx(Caps::all()).with_reach(Reach::Read);
        for cx in [phone.clone(), phone.clone().with_mode(Mode::DryRun)] {
            let e = gate(call, &cx).unwrap_err();
            assert_eq!(e.kind, ErrKind::Denied);
            assert!(e.message.contains("may only read"), "{e}");
        }
        assert_eq!(
            gate(meta(Caps::STORE_READ, Effect::Read), &phone).unwrap(),
            Route::Live
        );
        assert_eq!(
            gate(call, &phone.nested().unwrap()).unwrap_err().kind,
            ErrKind::Denied
        );
    }

    #[test]
    fn denies_missing_caps_before_anything_else() {
        let e = gate(meta(Caps::EXEC | Caps::UI, Effect::Read), &cx(Caps::UI)).unwrap_err();
        assert_eq!(e.kind, ErrKind::Denied);
        assert_eq!(e.missing, Caps::EXEC);
        // Even in dry-run, a denied call is denied: previews must not leak what a caller can't do.
        let e = gate(
            meta(Caps::EXEC, Effect::Write),
            &cx(Caps::UI).with_mode(Mode::DryRun),
        )
        .unwrap_err();
        assert_eq!(e.kind, ErrKind::Denied);
    }

    #[test]
    fn route_table() {
        use Effect::*;
        use Initiator::*;
        let cases = [
            // effect, mode, initiator, confirm_free, expected
            (Read, Mode::Live, Hook, false, Route::Live),
            (Read, Mode::DryRun, Person, false, Route::Live),
            (Write, Mode::Live, Hook, false, Route::Live),
            (Write, Mode::DryRun, Person, false, Route::Preview),
            (External, Mode::Live, Unattended, false, Route::Live),
            (Destructive, Mode::Live, Person, false, Route::Live),
            (Destructive, Mode::Live, Hook, false, Route::Confirm),
            (Destructive, Mode::Live, Unattended, false, Route::Confirm),
            (Destructive, Mode::Live, Hook, true, Route::Live),
            (Destructive, Mode::DryRun, Hook, false, Route::Preview),
        ];
        for (effect, mode, init, free, want) in cases {
            let mut c = cx(Caps::all()).with_mode(mode).with_initiator(init);
            if free {
                c = c.with_confirm_free(Arc::from([Arc::<str>::from("x.y")]));
            }
            assert_eq!(
                gate(meta(Caps::empty(), effect), &c).unwrap(),
                want,
                "{effect:?} {mode:?} {init:?} {free}"
            );
        }
    }

    #[tokio::test]
    async fn live_writes_are_journaled_reads_are_not() {
        let c = cx(Caps::all());
        let _ = run_live(meta(Caps::empty(), Effect::Read), &c, async { Ok(1) })
            .await
            .unwrap();
        assert!(c.journal().is_empty());
        let r = run_live(meta(Caps::empty(), Effect::Write), &c, async { Ok(2) })
            .await
            .unwrap();
        assert_eq!(r, Outcome::Done(2));
        let j = c.journal().since(0);
        assert_eq!(j.len(), 1);
        assert_eq!(j[0].primitive, "x.y");
        assert_eq!(j[0].error, None);
    }

    #[tokio::test]
    async fn failures_are_journaled_with_kind() {
        let c = cx(Caps::all());
        let r: Result<Outcome<()>, _> = run_live(meta(Caps::empty(), Effect::Write), &c, async {
            Err(PrimError::conflict("moved"))
        })
        .await;
        assert_eq!(r.unwrap_err().kind, ErrKind::Conflict);
        assert_eq!(c.journal().since(0)[0].error, Some(ErrKind::Conflict));
    }

    #[tokio::test(start_paused = true)]
    async fn timeouts_are_typed() {
        let c = cx(Caps::all()).with_timeout(Some(Duration::from_millis(50)));
        let r: Result<Outcome<()>, _> = run_live(meta(Caps::empty(), Effect::Read), &c, async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok(())
        })
        .await;
        let e = r.unwrap_err();
        assert_eq!(e.kind, ErrKind::Timeout);
        assert!(e.retryable);
    }

    #[tokio::test]
    async fn preview_returns_preview_and_journals_it() {
        let c = cx(Caps::all()).with_mode(Mode::DryRun);
        let out: Outcome<()> = run_preview(
            meta(Caps::empty(), Effect::Write),
            &c,
            Route::Preview,
            async { Ok(serde_json::json!({"would":"add label"})) },
        )
        .await
        .unwrap();
        assert_eq!(
            out,
            Outcome::Preview(serde_json::json!({"would":"add label"}))
        );
        assert_eq!(
            out.into_json().unwrap(),
            serde_json::json!({"dry_run":true,"preview":{"would":"add label"}})
        );
        assert_eq!(c.journal().since(0)[0].mode, Mode::DryRun);
    }

    #[tokio::test]
    async fn confirm_route_fails_with_the_preview() {
        let c = cx(Caps::all()).with_initiator(Initiator::Hook);
        let e = run_preview::<(), _>(
            meta(Caps::empty(), Effect::Destructive),
            &c,
            Route::Confirm,
            async { Ok(serde_json::json!({"remove":"/wt"})) },
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrKind::NeedsConfirmation);
        assert_eq!(*e.preview.unwrap(), serde_json::json!({"remove":"/wt"}));
        assert_eq!(
            c.journal().since(0)[0].error,
            Some(ErrKind::NeedsConfirmation)
        );
    }
}
