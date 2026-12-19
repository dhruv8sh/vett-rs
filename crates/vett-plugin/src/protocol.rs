//! The plugin protocol, version 1: the reference for plugin authors.
//!
//! # Transport
//!
//! A plugin is a program vett starts directly (no shell) with its declared `argv`, working
//! directory and an environment that is empty except for the variables the manifest lists.
//! It speaks [JSON-RPC 2.0](https://www.jsonrpc.org/specification) over its standard input
//! (messages from vett) and standard output (messages to vett). Every message, both ways,
//! is framed like the Language Server Protocol:
//!
//! ```text
//! Content-Length: 52\r\n
//! \r\n
//! {"jsonrpc":"2.0","id":1,"method":"initialize",...}
//! ```
//!
//! `Content-Length` (decimal bytes of the UTF-8 body) is required exactly once. The only
//! other header accepted is `Content-Type`. Lines end in `\r\n`. A message may not exceed
//! the host's limit (8 MiB by default). Any framing violation, a body that is not a JSON-RPC
//! 2.0 object, or an oversize message is a protocol error: vett kills the plugin and
//! restarts it. Standard error is free-form text; vett keeps its last lines for diagnostics.
//!
//! # Lifecycle
//!
//! 1. vett sends the `initialize` request. The plugin answers with its methods.
//! 2. vett sends `call` requests, possibly many at once. Answer them in any order: each
//!    response carries the request's `id`.
//! 3. To stop, vett sends the `shutdown` request (answer `null`), then the `exit`
//!    notification, then closes standard input. Exit promptly: after a deadline vett kills
//!    the process.
//!
//! A plugin that exits or closes its output unexpectedly is restarted with exponential
//! backoff; calls in flight fail with a retryable `external` error. After too many crashes
//! within a window it is marked failed until started again.
//!
//! # `initialize`
//!
//! Params: `{"protocol": 1, "vett_version": "0.4.1", "plugin": "<name>"}`, where `plugin`
//! is the name the manifest gave it (methods appear to scripts as `plugin.<name>.<method>`).
//!
//! Result:
//!
//! ```json
//! {
//!   "name": "jira",
//!   "version": "1.2.0",
//!   "protocol": 1,
//!   "methods": [{
//!     "name": "create_issue",
//!     "doc": "Creates an issue.",
//!     "effect": "external",
//!     "caps": ["forge_write"],
//!     "args_type": "{ title: string }",
//!     "ret_type": "{ key: string }",
//!     "preview": true
//!   }]
//! }
//! ```
//!
//! - `protocol` is optional; if present it must be `1`.
//! - `name`: `[a-z][a-z0-9_]*`, unique within the plugin.
//! - `doc`: non-empty; the first line is the summary scripts and stubs show.
//! - `effect`: `read`, `write`, `external` or `destructive`. Anything but `read` mutates and
//!   **must** set `preview: true`: the plugin promises to answer a call with
//!   `"preview": true` by describing what it would do, without doing it.
//! - `caps`: capability names (`forge_read`, `fs_write`, `exec`, ... or the groups `read`,
//!   `write`). They must lie within what the package that declared the plugin was granted.
//!   Every plugin method also requires the `plugin` capability from its caller.
//! - `args_type`, `ret_type`: Luau type expressions for stubs; `any` when omitted.
//!
//! A result that breaks any rule rejects the whole plugin with an error naming the rule.
//!
//! # `call`
//!
//! Params:
//!
//! ```json
//! {"method": "create_issue", "args": {"title": "x"}, "preview": false,
//!  "caller": {"package": "my-pkg"}, "dry_run": false, "trace": 42}
//! ```
//!
//! - `preview: true`: return a description of what the call would do and change nothing.
//!   vett sends it for dry runs and when a destructive call needs a person to confirm.
//! - `dry_run`: the whole run is a dry run (informational; `preview` is what to obey).
//! - `trace`: correlates log lines with vett's events.
//!
//! Result: any JSON value. Errors use a JSON-RPC error with typed `data`:
//!
//! ```json
//! {"code": -32000, "message": "issue tracker is down",
//!  "data": {"kind": "external", "retryable": true}}
//! ```
//!
//! `kind` is one of `invalid_args`, `not_found`, `denied`, `needs_confirmation`, `timeout`,
//! `budget`, `unavailable`, `conflict`, `external`, `internal`; an unknown kind is
//! `external`. `retryable` defaults by kind. Without `data`, code `-32602` maps to
//! `invalid_args`, `-32601` to `not_found`, anything else to `external`.
//!
//! # Notifications
//!
//! - From vett, `cancel` `{"id": <request id>}`: vett stopped waiting for that call
//!   (timeout or the caller went away). Optional to honour; a late response is ignored.
//! - From the plugin, `log` `{"level": "error"|"warn"|"info"|"debug"|"trace",
//!   "message": "..."}`: written to vett's log. Other notifications are ignored.
//!
//! vett does not answer requests from plugins: they get JSON-RPC error `-32601`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use vett_engine::{Caps, Effect, ErrKind, PrimError};

/// The protocol version this host speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// JSON-RPC: method not found.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC: invalid params.
pub const INVALID_PARAMS: i64 = -32602;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitializeParams {
    pub protocol: u32,
    pub vett_version: String,
    pub plugin: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitializeResult {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u32>,
    pub methods: Vec<MethodDecl>,
}

/// A method as the plugin declares it, before validation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MethodDecl {
    pub name: String,
    pub doc: String,
    pub effect: Effect,
    #[serde(default)]
    pub caps: Vec<String>,
    #[serde(default = "any_type")]
    pub args_type: String,
    #[serde(default = "any_type")]
    pub ret_type: String,
    #[serde(default)]
    pub preview: bool,
}

fn any_type() -> String {
    "any".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallParams {
    pub method: String,
    pub args: Value,
    pub preview: bool,
    pub caller: CallerInfo,
    pub dry_run: bool,
    pub trace: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerInfo {
    pub package: String,
}

/// A method that passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Method {
    pub name: String,
    pub doc: String,
    pub effect: Effect,
    /// The caps the plugin declared (`Caps::PLUGIN` is added when registering).
    pub caps: Caps,
    pub args_type: String,
    pub ret_type: String,
    pub preview: bool,
}

/// Why a plugin's `initialize` result was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandshakeError {
    #[error("the initialize result does not match the protocol: {0}")]
    Malformed(String),
    #[error("the plugin speaks protocol {got}; vett speaks {PROTOCOL_VERSION}")]
    Protocol { got: u32 },
    #[error("method name `{0}` is invalid: use `[a-z][a-z0-9_]*`")]
    BadMethodName(String),
    #[error("method `{0}` is declared twice")]
    DuplicateMethod(String),
    #[error("method `{0}` has no documentation")]
    NoDoc(String),
    #[error(
        "method `{method}` has effect `{effect}` but no preview: a mutating method must set \
         `preview: true` and describe, without acting, any call sent with `preview: true`"
    )]
    NoPreview { method: String, effect: Effect },
    #[error("method `{method}`: {error}")]
    UnknownCap { method: String, error: String },
    #[error(
        "method `{method}` declares capabilities {excess} beyond what the declaring package \
         was granted ({granted})"
    )]
    CapsExceedGrant {
        method: String,
        excess: Caps,
        granted: Caps,
    },
    #[error("method `{method}` has an empty {which} type")]
    EmptyType { method: String, which: &'static str },
}

/// `[a-z][a-z0-9_]*`: plugin and method names.
pub fn valid_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

/// Parses and checks an `initialize` result against every rule in the module docs.
/// `max_caps` is the declaring package's grant.
pub fn validate(
    result: Value,
    max_caps: Caps,
) -> Result<(InitializeResult, Vec<Method>), HandshakeError> {
    let result: InitializeResult =
        serde_json::from_value(result).map_err(|e| HandshakeError::Malformed(e.to_string()))?;
    if let Some(got) = result.protocol
        && got != PROTOCOL_VERSION
    {
        return Err(HandshakeError::Protocol { got });
    }
    let mut seen = std::collections::HashSet::new();
    let mut methods = Vec::with_capacity(result.methods.len());
    for m in &result.methods {
        if !valid_ident(&m.name) {
            return Err(HandshakeError::BadMethodName(m.name.clone()));
        }
        if !seen.insert(m.name.as_str()) {
            return Err(HandshakeError::DuplicateMethod(m.name.clone()));
        }
        if m.doc.trim().is_empty() {
            return Err(HandshakeError::NoDoc(m.name.clone()));
        }
        if m.effect.mutates() && !m.preview {
            return Err(HandshakeError::NoPreview {
                method: m.name.clone(),
                effect: m.effect,
            });
        }
        let caps = Caps::parse_all(&m.caps).map_err(|e| HandshakeError::UnknownCap {
            method: m.name.clone(),
            error: e.to_string(),
        })?;
        let excess = caps - max_caps;
        if !excess.is_empty() {
            return Err(HandshakeError::CapsExceedGrant {
                method: m.name.clone(),
                excess,
                granted: max_caps,
            });
        }
        for (which, t) in [("argument", &m.args_type), ("return", &m.ret_type)] {
            if t.trim().is_empty() {
                return Err(HandshakeError::EmptyType {
                    method: m.name.clone(),
                    which,
                });
            }
        }
        methods.push(Method {
            name: m.name.clone(),
            doc: m.doc.clone(),
            effect: m.effect,
            caps,
            args_type: m.args_type.clone(),
            ret_type: m.ret_type.clone(),
            preview: m.preview,
        });
    }
    Ok((result, methods))
}

/// Maps a JSON-RPC error from a `call` back to the engine's error type.
pub fn error_to_prim(full: &str, code: i64, message: &str, data: Option<&Value>) -> PrimError {
    let kind = match data.and_then(|d| d.get("kind")) {
        // A kind this build does not know is a plugin failure like any other.
        Some(k) => match serde_json::from_value::<ErrKind>(k.clone()) {
            Ok(ErrKind::Other) | Err(_) => ErrKind::External,
            Ok(kind) => kind,
        },
        None => match code {
            INVALID_PARAMS => ErrKind::InvalidArgs,
            METHOD_NOT_FOUND => ErrKind::NotFound,
            _ => ErrKind::External,
        },
    };
    let retryable = data
        .and_then(|d| d.get("retryable"))
        .and_then(Value::as_bool)
        .unwrap_or(kind.retryable_by_default());
    PrimError::new(kind, format!("{full}: {message}")).retryable(retryable)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn method(over: &Value) -> Value {
        let mut m = json!({"name":"go","doc":"Goes.","effect":"read"});
        for (k, v) in over.as_object().unwrap() {
            m[k] = v.clone();
        }
        m
    }

    fn check(methods: &[Value]) -> Result<Vec<Method>, HandshakeError> {
        validate(
            json!({"name":"p","version":"1","methods":methods}),
            Caps::PLUGIN | Caps::FS_READ | Caps::FS_WRITE,
        )
        .map(|(_, m)| m)
    }

    #[test]
    fn accepts_a_good_result_with_defaults() {
        let m = check(&[
            method(&json!({})),
            method(
                &json!({"name":"put","effect":"write","preview":true,"caps":["fs_write"],
                "args_type":"{ path: string }","ret_type":"boolean"}),
            ),
        ])
        .unwrap();
        assert_eq!(m[0].args_type, "any");
        assert_eq!(m[0].caps, Caps::empty());
        assert_eq!(m[1].caps, Caps::FS_WRITE);
        assert_eq!(m[1].effect, Effect::Write);
        assert_eq!(check(&[]).unwrap(), Vec::<Method>::new());
    }

    #[test]
    fn every_rule_rejects() {
        use HandshakeError as H;
        for bad in ["", "Go", "1go", "go-now", "go.now", "gö"] {
            assert_eq!(
                check(&[method(&json!({"name":bad}))]).unwrap_err(),
                H::BadMethodName(bad.into())
            );
        }
        assert_eq!(
            check(&[method(&json!({})), method(&json!({}))]).unwrap_err(),
            H::DuplicateMethod("go".into())
        );
        assert_eq!(
            check(&[method(&json!({"doc":"  "}))]).unwrap_err(),
            H::NoDoc("go".into())
        );
        for effect in ["write", "external", "destructive"] {
            assert!(matches!(
                check(&[method(&json!({"effect":effect}))]).unwrap_err(),
                H::NoPreview { .. }
            ));
        }
        let e = check(&[method(&json!({"caps":["exce"]}))]).unwrap_err();
        assert!(e.to_string().contains("did you mean `exec`"), "{e}");
        assert_eq!(
            check(&[method(&json!({"caps":["exec","fs_read"]}))]).unwrap_err(),
            H::CapsExceedGrant {
                method: "go".into(),
                excess: Caps::EXEC,
                granted: Caps::PLUGIN | Caps::FS_READ | Caps::FS_WRITE
            }
        );
        assert!(matches!(
            check(&[method(&json!({"ret_type":""}))]).unwrap_err(),
            H::EmptyType {
                which: "return",
                ..
            }
        ));
        assert!(matches!(
            check(&[method(&json!({"effect":"explode"}))]).unwrap_err(),
            H::Malformed(_)
        ));
        assert!(matches!(
            validate(json!({"name":"p","methods":[]}), Caps::all()).unwrap_err(),
            H::Malformed(_)
        ));
        assert_eq!(
            validate(
                json!({"name":"p","version":"1","protocol":2,"methods":[]}),
                Caps::all()
            )
            .unwrap_err(),
            H::Protocol { got: 2 }
        );
    }

    #[test]
    fn errors_map_back() {
        let e = error_to_prim(
            "plugin.p.go",
            -32000,
            "moved",
            Some(&json!({"kind":"conflict","retryable":false})),
        );
        assert_eq!(e.kind, ErrKind::Conflict);
        assert!(!e.retryable);
        assert_eq!(e.message, "plugin.p.go: moved");
        let e = error_to_prim("x", -32000, "m", Some(&json!({"kind":"weird"})));
        assert_eq!(e.kind, ErrKind::External);
        assert!(e.retryable);
        assert_eq!(
            error_to_prim("x", -32000, "m", None).kind,
            ErrKind::External
        );
        assert_eq!(
            error_to_prim("x", INVALID_PARAMS, "m", None).kind,
            ErrKind::InvalidArgs
        );
        assert_eq!(
            error_to_prim("x", METHOD_NOT_FOUND, "m", None).kind,
            ErrKind::NotFound
        );
        let e = error_to_prim(
            "x",
            1,
            "m",
            Some(&json!({"kind":"not_found","retryable":true})),
        );
        assert_eq!(e.kind, ErrKind::NotFound);
        assert!(e.retryable);
    }

    #[test]
    fn idents() {
        assert!(valid_ident("a") && valid_ident("a_1") && valid_ident("jira2"));
        assert!(!valid_ident("") && !valid_ident("_a") && !valid_ident("A"));
    }
}
