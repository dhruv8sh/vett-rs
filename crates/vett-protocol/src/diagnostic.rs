//! Diagnostics: problems found loading or running Luau packages.

use serde::{Deserialize, Serialize};

/// How bad a diagnostic is. Unknown severities decode as [`Severity::Info`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Severity {
    /// Something likely wrong; the package still runs.
    Warning,
    /// The package (or part of it) could not run.
    Error,
    /// For information. Last so it can catch unknown severities.
    #[serde(other)]
    Info,
}

/// One problem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// What reported it, e.g. `"loader"`, `"model"`, `"typecheck"`.
    pub source: String,
    /// The package, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// File path within the package, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// 1-based line, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// What is wrong.
    pub message: String,
    /// How bad.
    pub severity: Severity,
}
