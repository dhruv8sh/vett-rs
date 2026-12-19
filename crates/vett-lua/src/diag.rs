//! Diagnostics: structured load and runtime problems (package, file, line, message,
//! traceback). They never stop other packages from loading.

use std::fmt;

use serde::Serialize;
use vett_engine::{ErrKind, PrimError};

use crate::files::RequireError;
use crate::manifest::ManifestErrors;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// The package did not load (or the call failed).
    Error,
    /// The package loaded, but something is likely a mistake.
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagKind {
    /// A file does not compile.
    Syntax,
    /// Code raised an error while running.
    Runtime,
    /// The manifest (`vett.package{...}`) is invalid.
    Manifest,
    /// A `require` was refused or failed.
    Require,
    /// A name clashes with another package's, or an override is not allowed.
    Override,
    /// A project package is not trusted (`vett trust`).
    Untrusted,
    /// A project's `.vett/` changed since it was trusted.
    ChangedSinceTrust,
    /// The package directory could not be read.
    Io,
    /// A memory, instruction, time or depth budget ran out.
    Budget,
    /// A hook failed.
    Hook,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub kind: DiagKind,
    /// The package (its directory name).
    pub package: String,
    /// Package-relative file, when known.
    pub file: Option<String>,
    pub line: Option<u32>,
    pub message: String,
    /// The Luau traceback, when the error came from running code.
    pub traceback: Option<String>,
}

impl Diagnostic {
    pub fn error(kind: DiagKind, package: impl Into<String>, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Error,
            kind,
            package: package.into(),
            file: None,
            line: None,
            message: message.into(),
            traceback: None,
        }
    }

    pub fn warning(kind: DiagKind, package: impl Into<String>, message: impl Into<String>) -> Self {
        Diagnostic {
            severity: Severity::Warning,
            ..Self::error(kind, package, message)
        }
    }

    #[must_use]
    pub fn in_file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }

    /// Builds a diagnostic from a Luau error raised while running `package`'s code. The
    /// kind follows the error's cause; `file:line` is taken from the message or traceback.
    pub fn from_lua(package: &str, e: &mlua::Error, fallback: DiagKind) -> Self {
        let (message, traceback) = split_error(e);
        let kind = classify(e).unwrap_or(fallback);
        let loc = locate(package, &message)
            .or_else(|| traceback.as_deref().and_then(|t| locate(package, t)));
        Diagnostic {
            severity: Severity::Error,
            kind,
            package: package.to_owned(),
            file: loc.as_ref().map(|l| l.0.clone()),
            line: loc.map(|l| l.1),
            message,
            traceback,
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{sev}: {}", self.package)?;
        if let Some(file) = &self.file {
            write!(f, "/{file}")?;
            if let Some(line) = self.line {
                write!(f, ":{line}")?;
            }
        }
        write!(f, ": {}", self.message)
    }
}

/// The deepest cause of a Luau error, walking callback and context wrappers.
pub(crate) fn root_cause(e: &mlua::Error) -> &mlua::Error {
    match e {
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => {
            root_cause(cause)
        }
        other => other,
    }
}

fn classify(e: &mlua::Error) -> Option<DiagKind> {
    match root_cause(e) {
        mlua::Error::SyntaxError { .. } => Some(DiagKind::Syntax),
        mlua::Error::MemoryError(_) => Some(DiagKind::Budget),
        mlua::Error::ExternalError(x) => {
            if x.downcast_ref::<ManifestErrors>().is_some() {
                Some(DiagKind::Manifest)
            } else if x.downcast_ref::<RequireError>().is_some() {
                Some(DiagKind::Require)
            } else if let Some(p) = x.downcast_ref::<PrimError>() {
                matches!(p.kind, ErrKind::Budget | ErrKind::Timeout).then_some(DiagKind::Budget)
            } else {
                None
            }
        }
        _ => None,
    }
}

const TB: &str = "stack traceback:";

/// Splits an error into its message and Luau traceback.
pub(crate) fn split_error(e: &mlua::Error) -> (String, Option<String>) {
    let (text, tb) = match e {
        mlua::Error::CallbackError { traceback, cause } => {
            let (inner, inner_tb) = split_error(cause);
            return (inner, inner_tb.or_else(|| Some(clean_tb(traceback))));
        }
        mlua::Error::WithContext { context, cause } => {
            let (inner, tb) = split_error(cause);
            return (format!("{context}: {inner}"), tb);
        }
        mlua::Error::SyntaxError { message, .. } => (message.clone(), None),
        mlua::Error::RuntimeError(m) => (m.clone(), None),
        mlua::Error::MemoryError(m) => (format!("memory limit exceeded: {m}"), None),
        other => (other.to_string(), None),
    };
    match text.find(TB) {
        Some(i) => (text[..i].trim_end().to_owned(), Some(clean_tb(&text[i..]))),
        None => (text, tb),
    }
}

fn clean_tb(t: &str) -> String {
    t.trim_start_matches(TB).trim().to_owned()
}

/// Finds `<package>/<file>.luau:<line>` in `text` (chunk names are `@<package>/<file>`).
pub(crate) fn locate(package: &str, text: &str) -> Option<(String, u32)> {
    let needle = format!("{package}/");
    let mut from = 0;
    while let Some(i) = text[from..].find(&needle) {
        let start = from + i + needle.len();
        let rest = &text[start..];
        if let Some(end) = rest.find(".luau:") {
            let file = &rest[..end + 5];
            let digits: String = rest[end + 6..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if !file.contains(char::is_whitespace)
                && let Ok(line) = digits.parse()
            {
                return Some((file.to_owned(), line));
            }
        }
        from = start;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_file_and_line() {
        assert_eq!(
            locate("pkg", "pkg/model.luau:12: boom"),
            Some(("model.luau".into(), 12))
        );
        assert_eq!(
            locate("pkg", "  [C] in ?\n  pkg/ui/a.luau:3 in function f"),
            Some(("ui/a.luau".into(), 3))
        );
        assert_eq!(locate("pkg", "other/x.luau:1: no"), None);
        assert_eq!(locate("pkg", "pkg/x.luau: no line"), None);
    }

    #[test]
    fn display_is_compact() {
        let d = Diagnostic::error(DiagKind::Runtime, "p", "boom").in_file("a.luau");
        assert_eq!(d.to_string(), "error: p/a.luau: boom");
        let mut d = Diagnostic::warning(DiagKind::Override, "p", "unused");
        assert_eq!(d.to_string(), "warning: p: unused");
        d.file = Some("init.luau".into());
        d.line = Some(4);
        assert_eq!(d.to_string(), "warning: p/init.luau:4: unused");
    }

    #[test]
    fn lua_errors_become_diagnostics() {
        let lua = mlua::Lua::new();
        let e = lua
            .load("local x = \n error('boom')")
            .set_name("@pkg/init.luau")
            .exec()
            .unwrap_err();
        let d = Diagnostic::from_lua("pkg", &e, DiagKind::Runtime);
        assert_eq!(d.kind, DiagKind::Runtime);
        assert_eq!(d.file.as_deref(), Some("init.luau"));
        assert_eq!(d.line, Some(2));
        assert!(d.message.contains("boom"), "{d:?}");

        let e = lua
            .load("local = 1")
            .set_name("@pkg/bad.luau")
            .into_function()
            .unwrap_err();
        let d = Diagnostic::from_lua("pkg", &e, DiagKind::Runtime);
        assert_eq!(d.kind, DiagKind::Syntax);
        assert_eq!((d.file.as_deref(), d.line), (Some("bad.luau"), Some(1)));

        let e = mlua::Error::external(PrimError::new(ErrKind::Budget, "too much"));
        assert_eq!(
            Diagnostic::from_lua("pkg", &e, DiagKind::Runtime).kind,
            DiagKind::Budget
        );
        let e = mlua::Error::MemoryError("x".into());
        assert_eq!(
            Diagnostic::from_lua("pkg", &e, DiagKind::Runtime).kind,
            DiagKind::Budget
        );
    }

    #[test]
    fn tracebacks_are_split_off() {
        let e =
            mlua::Error::RuntimeError("pkg/a.luau:1: x\nstack traceback:\n  pkg/a.luau:1".into());
        let (m, tb) = split_error(&e);
        assert_eq!(m, "pkg/a.luau:1: x");
        assert_eq!(tb.as_deref(), Some("pkg/a.luau:1"));
    }
}
