//! The one error type every primitive returns. Small (fits in a few words), typed, and
//! readable by scripts: Luau sees `kind`, `message`, `retryable`, and the extras below.

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::caps::Caps;

/// New kinds may be added: match with a wildcard. A kind this build does not know decodes as
/// [`ErrKind::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrKind {
    /// The arguments do not decode or fail validation.
    InvalidArgs,
    /// No primitive, object or file by that name.
    NotFound,
    /// The caller's grant does not cover the primitive's caps. See `missing`.
    Denied,
    /// A destructive call needs a person to confirm it. See `preview`.
    NeedsConfirmation,
    /// The call ran past its deadline.
    Timeout,
    /// The caller ran past an instruction, memory or recursion budget.
    Budget,
    /// A service the primitive needs is not configured (no forge, no agent).
    Unavailable,
    /// The object changed underneath the call.
    Conflict,
    /// A program, plugin or remote service failed.
    External,
    /// A bug in vett.
    Internal,
    /// A kind from a newer peer that this build does not know.
    #[serde(other)]
    Other,
}

impl ErrKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrKind::InvalidArgs => "invalid_args",
            ErrKind::NotFound => "not_found",
            ErrKind::Denied => "denied",
            ErrKind::NeedsConfirmation => "needs_confirmation",
            ErrKind::Timeout => "timeout",
            ErrKind::Budget => "budget",
            ErrKind::Unavailable => "unavailable",
            ErrKind::Conflict => "conflict",
            ErrKind::External => "external",
            ErrKind::Internal => "internal",
            ErrKind::Other => "other",
        }
    }

    /// Whether retrying the same call may succeed.
    pub const fn retryable_by_default(self) -> bool {
        matches!(
            self,
            ErrKind::Timeout | ErrKind::External | ErrKind::Conflict
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrimError {
    pub kind: ErrKind,
    pub message: Cow<'static, str>,
    pub retryable: bool,
    /// For `Denied`: the caps the caller lacks.
    #[serde(default, skip_serializing_if = "Caps::is_empty")]
    pub missing: Caps,
    /// For `NeedsConfirmation`: what the call would do. Boxed: rare and large.
    /// A `null` preview is no preview: it is never serialized, and decodes as `None`.
    #[serde(
        default,
        skip_serializing_if = "no_preview",
        deserialize_with = "de_preview"
    )]
    pub preview: Option<Box<serde_json::Value>>,
}

#[allow(
    clippy::ref_option,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn no_preview(p: &Option<Box<serde_json::Value>>) -> bool {
    p.as_deref().is_none_or(serde_json::Value::is_null)
}

fn de_preview<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Box<serde_json::Value>>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok((!v.is_null()).then(|| Box::new(v)))
}

impl PrimError {
    pub fn new(kind: ErrKind, message: impl Into<Cow<'static, str>>) -> Self {
        PrimError {
            kind,
            message: message.into(),
            retryable: kind.retryable_by_default(),
            missing: Caps::empty(),
            preview: None,
        }
    }

    pub fn invalid_args(m: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrKind::InvalidArgs, m)
    }
    pub fn not_found(m: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrKind::NotFound, m)
    }
    pub fn unavailable(m: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrKind::Unavailable, m)
    }
    pub fn external(m: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrKind::External, m)
    }
    pub fn internal(m: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrKind::Internal, m)
    }
    pub fn conflict(m: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrKind::Conflict, m)
    }

    pub fn denied(primitive: &str, missing: Caps) -> Self {
        PrimError {
            missing,
            ..Self::new(
                ErrKind::Denied,
                format!(
                    "`{primitive}` needs capability {missing}, which this caller was not granted"
                ),
            )
        }
    }

    pub fn needs_confirmation(primitive: &str, preview: serde_json::Value) -> Self {
        PrimError {
            preview: (!preview.is_null()).then(|| Box::new(preview)),
            ..Self::new(
                ErrKind::NeedsConfirmation,
                format!("`{primitive}` is destructive and needs confirmation here"),
            )
        }
    }

    pub fn timeout(primitive: &str, after: std::time::Duration) -> Self {
        Self::new(
            ErrKind::Timeout,
            format!(
                "`{primitive}` did not finish within {}ms",
                after.as_millis()
            ),
        )
    }

    #[must_use]
    pub fn retryable(mut self, yes: bool) -> Self {
        self.retryable = yes;
        self
    }
}

impl fmt::Display for PrimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message)
    }
}

impl std::error::Error for PrimError {}

impl From<serde_json::Error> for PrimError {
    fn from(e: serde_json::Error) -> Self {
        PrimError::invalid_args(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_small() {
        // kind + Cow + bool + u64 + Option<Box>: a handful of words, moved not copied.
        assert!(
            std::mem::size_of::<PrimError>() <= 56,
            "{}",
            std::mem::size_of::<PrimError>()
        );
    }

    #[test]
    fn retryable_defaults_follow_kind() {
        assert!(PrimError::external("x").retryable);
        assert!(!PrimError::not_found("x").retryable);
        assert!(!PrimError::not_found("x").retryable(false).retryable);
        assert!(PrimError::invalid_args("x").retryable(true).retryable);
    }

    #[test]
    fn denied_names_missing_caps() {
        let e = PrimError::denied("vett.exec", Caps::EXEC);
        assert_eq!(e.kind, ErrKind::Denied);
        assert_eq!(e.missing, Caps::EXEC);
        assert_eq!(
            e.to_string(),
            "denied: `vett.exec` needs capability exec, which this caller was not granted"
        );
    }

    #[test]
    fn serializes_without_empty_extras() {
        let v = serde_json::to_value(PrimError::not_found("no such pr")).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"kind":"not_found","message":"no such pr","retryable":false})
        );
        let e = PrimError::needs_confirmation("wt.remove", serde_json::json!({"path":"/x"}));
        let back: PrimError = serde_json::from_value(serde_json::to_value(&e).unwrap()).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn unknown_kinds_decode_as_other() {
        let e: PrimError = serde_json::from_value(
            serde_json::json!({"kind":"quantum","message":"m","retryable":false}),
        )
        .unwrap();
        assert_eq!(e.kind, ErrKind::Other);
    }

    #[test]
    fn null_preview_is_no_preview() {
        let e = PrimError::needs_confirmation("x.y", serde_json::Value::Null);
        assert_eq!(e.preview, None);
        let mut e = PrimError::not_found("x");
        e.preview = Some(Box::new(serde_json::Value::Null));
        let v = serde_json::to_value(&e).unwrap();
        assert!(v.get("preview").is_none(), "{v}");
        let back: PrimError = serde_json::from_value(
            serde_json::json!({"kind":"not_found","message":"x","retryable":false,"preview":null}),
        )
        .unwrap();
        assert_eq!(back.preview, None);
    }

    #[test]
    fn kind_names_match_serde() {
        for k in [
            ErrKind::InvalidArgs,
            ErrKind::NotFound,
            ErrKind::Denied,
            ErrKind::NeedsConfirmation,
            ErrKind::Timeout,
            ErrKind::Budget,
            ErrKind::Unavailable,
            ErrKind::Conflict,
            ErrKind::External,
            ErrKind::Internal,
            ErrKind::Other,
        ] {
            assert_eq!(serde_json::to_value(k).unwrap(), k.as_str());
        }
    }
}
