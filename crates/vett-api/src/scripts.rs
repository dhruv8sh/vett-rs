//! Luau scripting: packages, diagnostics, commands, the journal.

use serde::{Deserialize, Serialize};

/// One problem found loading or running Luau packages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ScriptDiagnosticDto {
    /// What reported it: `loader`, `model`, ...
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub message: String,
    /// `error`, `warning` or `info`.
    pub severity: String,
}

/// A loaded package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ScriptPackageDto {
    pub name: String,
    pub version: String,
    /// `first_party`, `user` or `project`.
    pub layer: String,
    pub location: String,
    /// Capabilities it asked for.
    pub declared: Vec<String>,
    /// Capabilities it got, after its source's ceiling and trust.
    pub granted: Vec<String>,
    pub tabs: Vec<String>,
    pub commands: Vec<String>,
    pub views: Vec<String>,
}

/// `GET /v1/scripts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ScriptsDto {
    /// Bumped by every reload.
    pub generation: u64,
    pub packages: Vec<ScriptPackageDto>,
    pub diagnostics: Vec<ScriptDiagnosticDto>,
}

/// `POST /v1/scripts/run`: runs a package command (`commands.<name>.run`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct RunCommandReq {
    pub command: String,
    #[serde(default)]
    pub args: serde_json::Value,
    /// Only preview: mutating calls change nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// The person saw the preview and agreed: run even if it is destructive.
    #[serde(default)]
    pub confirmed: bool,
    /// Nobody is watching (`vett run --yes`): destructive calls need the package's
    /// `confirm_free`.
    #[serde(default)]
    pub unattended: bool,
}

/// One call a command made (or, in a preview, would make).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct EffectDto {
    pub primitive: String,
    /// `write`, `external` or `destructive`.
    pub effect: String,
    #[serde(default)]
    pub preview: serde_json::Value,
}

/// How a command run ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct RunCommandDto {
    /// `done`, `preview` or `needs_confirmation` (resend with `confirmed`).
    pub outcome: String,
    #[serde(default)]
    pub result: serde_json::Value,
    #[serde(default)]
    pub effects: Vec<EffectDto>,
}

/// `GET /v1/journal` query.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct JournalParams {
    /// Entries after this sequence number.
    #[serde(default)]
    pub after: u64,
    /// At most this many, newest kept (default 200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// A mutating call or preview, as the journal recorded it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct JournalEntryDto {
    pub seq: u64,
    /// When it was recorded (RFC 3339).
    #[serde(default)]
    pub at: String,
    pub trace: u64,
    pub primitive: String,
    pub package: String,
    pub effect: String,
    /// `live` or `dry_run`.
    pub mode: String,
    /// `person`, `hook` or `unattended`.
    pub initiator: String,
    #[serde(default)]
    pub preview: serde_json::Value,
    /// The error kind, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
