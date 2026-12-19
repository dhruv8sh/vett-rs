//! The daemon's primitives: everything Luau packages and plugins can ask the daemon to do.
//!
//! Each primitive wraps the same handler the REST route uses, so both doors behave the same:
//! a primitive builds the handler's extractors from its arguments and unwraps its JSON.
//! Domain modules each export `PRIMITIVES` and `COVERAGE`; [`registry`] joins the first, and
//! [`coverage`] says for every REST handler which primitive wraps it, or why none does (a
//! test enforces it).
//!
//! Conventions (see `worktrees.rs` for a worked example):
//! - names are `<domain>.<verb>` (`worktree.list`, `pr.merge`); argument structs are the
//!   handler's request DTO, or a small struct here when the handler takes path parameters;
//! - caps are the narrowest that cover the call; effects follow `Effect`'s definitions;
//! - a mutating primitive's preview uses the handler's own `dry_run` when it has one, else
//!   [`describe`] (what would be called, with which arguments) — never a side effect.

use serde::Serialize;
use vett_api::ErrorCode;
use vett_engine::{Cx, ErrKind, PrimError, PrimitiveDef, Registry, RegistryError};

use crate::error::ApiError;
use crate::state::AppState;

pub mod authoring;
pub mod builds;
pub mod forge;
pub mod local;
pub mod milestones;
pub mod reviews;
pub mod system;
pub mod tasks;
pub mod worktrees;

/// Every domain's primitives.
pub const DOMAINS: &[&[PrimitiveDef]] = &[
    authoring::PRIMITIVES,
    builds::PRIMITIVES,
    forge::PRIMITIVES,
    local::PRIMITIVES,
    milestones::PRIMITIVES,
    reviews::PRIMITIVES,
    system::PRIMITIVES,
    tasks::PRIMITIVES,
    worktrees::PRIMITIVES,
];

/// Every domain's [`Coverage`] entries.
const DOMAIN_COVERAGE: &[&[(&str, Coverage)]] = &[
    authoring::COVERAGE,
    builds::COVERAGE,
    forge::COVERAGE,
    local::COVERAGE,
    milestones::COVERAGE,
    reviews::COVERAGE,
    system::COVERAGE,
    tasks::COVERAGE,
    worktrees::COVERAGE,
];

/// Every REST handler (`module::function`) and how scripts reach it.
pub fn coverage() -> impl Iterator<Item = &'static (&'static str, Coverage)> {
    DOMAIN_COVERAGE.iter().flat_map(|c| c.iter())
}

/// The registry of every daemon primitive.
pub fn registry() -> Result<Registry, RegistryError> {
    DOMAINS
        .iter()
        .fold(Registry::builder(), |b, d| b.add_static(d))
        .build()
}

/// The daemon's state, as installed in the engine's services.
pub(crate) fn state(cx: &Cx) -> Result<AppState, PrimError> {
    cx.service::<crate::state::WeakState>()?
        .upgrade()
        .ok_or_else(|| PrimError::new(ErrKind::Unavailable, "the daemon is stopping"))
}

/// A preview for a mutating call without its own dry-run: what would run, and with what.
pub(crate) fn describe<A: Serialize>(
    primitive: &str,
    args: &A,
) -> Result<serde_json::Value, PrimError> {
    Ok(serde_json::json!({ "would_call": primitive, "args": vett_engine::gate::to_json(args)? }))
}

pub(crate) fn kind_of(code: ErrorCode) -> ErrKind {
    match code {
        ErrorCode::Usage | ErrorCode::Invalid => ErrKind::InvalidArgs,
        ErrorCode::NotFound => ErrKind::NotFound,
        ErrorCode::Refused | ErrorCode::Auth => ErrKind::Denied,
        ErrorCode::Conflict => ErrKind::Conflict,
        ErrorCode::DependencyMissing | ErrorCode::Unavailable | ErrorCode::DaemonUnavailable => {
            ErrKind::Unavailable
        }
        ErrorCode::RateLimited | ErrorCode::BuildFailed => ErrKind::External,
        ErrorCode::Interrupted => ErrKind::Timeout,
        ErrorCode::Internal | ErrorCode::Unknown => ErrKind::Internal,
    }
}

impl From<ApiError> for PrimError {
    fn from(e: ApiError) -> Self {
        let body = e.0;
        let kind = kind_of(body.code);
        let message = match body.hint {
            Some(h) => format!("{} (hint: {h})", body.message),
            None => body.message,
        };
        let retryable = matches!(
            body.code,
            ErrorCode::RateLimited | ErrorCode::Unavailable | ErrorCode::Conflict
        );
        PrimError::new(kind, message).retryable(retryable)
    }
}

/// How a REST handler is reachable from scripts.
#[derive(Debug, Clone, Copy)]
pub enum Coverage {
    /// Wrapped by this primitive.
    Primitive(&'static str),
    /// Not a primitive, for this reason (streams travel as protocol events, ...).
    No(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_are_sound() {
        for d in DOMAINS {
            vett_engine::testing::assert_sound(d);
        }
        registry().expect("no duplicates across domains");
    }

    /// Every `pub async fn` in `routes/*.rs` taking `State<AppState>` is a REST handler; each
    /// must appear in `COVERAGE`, and every `Primitive` entry must exist.
    #[test]
    fn every_route_handler_is_covered() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/routes");
        let mut handlers = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let module = path.file_stem().unwrap().to_string_lossy().into_owned();
            if module == "mod" {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            for chunk in src.split("pub async fn ").skip(1) {
                let name: String = chunk
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let sig = &chunk[..chunk.find('{').unwrap_or(chunk.len())];
                if sig.contains("State<AppState>") {
                    handlers.push(format!("{module}::{name}"));
                }
            }
        }
        handlers.sort();
        let missing: Vec<_> = handlers
            .iter()
            .filter(|h| !coverage().any(|(n, _)| n == h))
            .cloned()
            .collect();
        assert!(
            missing.is_empty(),
            "REST handlers without a COVERAGE entry: {missing:#?}"
        );
        let stale: Vec<_> = coverage()
            .filter(|(n, _)| !handlers.iter().any(|h| h == n))
            .collect();
        assert!(
            stale.is_empty(),
            "COVERAGE entries without a handler: {stale:#?}"
        );
        let reg = registry().unwrap();
        for (h, c) in coverage() {
            if let Coverage::Primitive(p) = c {
                assert!(
                    reg.get(p).is_some(),
                    "{h} claims primitive `{p}`, which is not registered"
                );
            }
        }
    }

    /// Every primitive's argument and result types are valid Luau, so `vett api stubs`
    /// produces a declaration file editors accept.
    #[test]
    fn every_primitive_type_is_valid_luau() {
        let lua = mlua::Lua::new();
        let reg = registry().unwrap();
        let mut bad = Vec::new();
        for e in reg.iter() {
            for (what, t) in [("args", e.args_type()), ("result", e.ret_type())] {
                let src = format!("type T = {t}\nlocal x: T? = nil\nreturn x");
                if let Err(err) = lua.load(&src).into_function() {
                    bad.push(format!("{} {what}: {t}\n  {err}", e.full()));
                }
            }
        }
        assert!(bad.is_empty(), "invalid Luau types:\n{}", bad.join("\n"));
        // And the whole declaration file is generated deterministically.
        assert_eq!(
            vett_engine::stubs::luau_declarations(&reg),
            vett_engine::stubs::luau_declarations(&registry().unwrap())
        );
    }

    #[test]
    fn api_errors_map_to_kinds() {
        let e: PrimError = ApiError::not_found("no task").into();
        assert_eq!(e.kind, ErrKind::NotFound);
        let e: PrimError = ApiError(vett_api::ErrorBody::new(
            ErrorCode::RateLimited,
            "slow down",
        ))
        .into();
        assert_eq!((e.kind, e.retryable), (ErrKind::External, true));
        for code in ErrorCode::ALL {
            let _ = kind_of(code);
        }
    }
}
