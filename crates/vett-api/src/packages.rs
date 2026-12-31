//! Package executables: what is installed and running, and the calls frontends make.
//!
//! Frontends never talk to a package: they call the daemon (`/v1/packages...`), which runs
//! one process per package and forwards the request (see `docs/packages.md`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
pub use vett_sdk::drawing;
pub use vett_sdk::protocol::{
    Command, FrameEvent, FrameReply, FrameRequest, Mods, Param, ParamType, Size, Surface,
    ViewContext,
};

/// A key in effect on a tab, from `keymaps.ron` over the packages' defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BindingDto {
    pub key: String,
    /// Where it applies: `global`, or the context of its group.
    pub context: String,
    /// Whether that context is a highlighted row's.
    #[serde(default)]
    pub row: bool,
    /// `package:context:action`.
    pub action: String,
    /// As written, placeholders and all.
    #[serde(default)]
    pub params: Value,
    pub help: String,
    pub short: String,
    /// Shown with the item rather than the tab.
    #[serde(default)]
    pub item: bool,
    /// A click on a row runs it, to show or hide the row's details.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_click: bool,
    /// The package whose action it is, when not the page's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// `POST /v1/packages/act`: a bound key was pressed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageActReq {
    pub action: String,
    /// The context of the binding.
    pub context: String,
    #[serde(default)]
    pub params: Value,
    pub view: ViewContext,
    #[serde(default)]
    pub confirmed: bool,
}

/// Why a package is, or is not, serving requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageState {
    /// Initialised and serving.
    Running,
    /// Being started, or restarting after a crash.
    Starting,
    /// Its binary or permissions are not the approved ones: `vett package trust NAME`.
    NeedsApproval,
    /// Kept failing; stays stopped until it changes or packages are reloaded.
    Failed,
    /// Turned off in `vett.ron`.
    Disabled,
    /// Its manifest or binary is missing or invalid.
    Broken,
    /// Approved and enabled, seen without a running daemon.
    Ready,
}

/// One package of `vett.ron`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageDto {
    pub name: String,
    /// From `package.ron`; empty when it cannot be read.
    pub version: String,
    pub state: PackageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Capabilities `package.ron` asks for.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Capabilities the person approved.
    #[serde(default)]
    pub approved: Vec<String>,
    /// Programs `package.ron` asks to run.
    #[serde(default)]
    pub exec: Vec<String>,
    /// Method plugins `package.ron` asks vett to start, as `name: command`.
    #[serde(default)]
    pub plugins: Vec<String>,
    /// Packages whose pages it adds to and whose functions it calls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<String>,
    /// What it adds to their pages, in words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adds: Vec<String>,
    /// SHA-256 of the binary as it is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    /// Projects it is limited to; empty means all.
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub exports: Vec<String>,
    /// Tab id to tab specification, from the running package.
    #[serde(default)]
    pub tabs: Map<String, Value>,
    /// Commands, with their default keys.
    #[serde(default)]
    pub commands: Vec<Command>,
    /// The keys in effect on each of its tabs.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub bindings: std::collections::BTreeMap<String, Vec<BindingDto>>,
}

/// `GET /v1/packages`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackagesDto {
    /// Bumped whenever a package starts, stops or changes.
    pub generation: u64,
    pub packages: Vec<PackageDto>,
    /// Problems not tied to one package (an invalid `vett.ron`, duplicate tab ids, ...).
    #[serde(default)]
    pub diagnostics: Vec<String>,
}

/// `GET /v1/ui`: the person's key bindings and theme, read from the config files on each call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiDto {
    /// Built-in list behaviour (`up`, `down`, ...) to keys.
    pub builtins: std::collections::BTreeMap<String, Vec<String>>,
    /// Shell behaviour (`next_page`, `help`, ...) to keys.
    pub global: std::collections::BTreeMap<String, Vec<String>>,
    /// `theme.ron` as JSON.
    pub theme: Value,
}

/// `POST /v1/packages/source`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageSourceReq {
    pub tab: String,
}

/// `POST /v1/packages/command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageCommandReq {
    pub command: String,
    #[serde(default)]
    pub args: Value,
    pub view: ViewContext,
    /// The person saw what a destructive call would do and agreed.
    #[serde(default)]
    pub confirmed: bool,
}

/// `POST /v1/packages/action_result`: how an action a view started ended
/// (`{ action, ok, value?, error? }`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageActionResultReq {
    pub view: ViewContext,
    pub result: Value,
    #[serde(default)]
    pub confirmed: bool,
}

/// `POST /v1/packages/action`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageActionReq {
    pub tab: String,
    pub action: String,
    #[serde(default)]
    pub rows: Vec<Value>,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub confirmed: bool,
}

/// One mutating call a request made (or, in a preview, would make).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackageEffectDto {
    pub primitive: String,
    /// `write`, `external` or `destructive`.
    pub effect: String,
    #[serde(default)]
    pub preview: Value,
}

/// How a command, input or action ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PackageOutcomeDto {
    /// `result` is the package's answer (an effects object for commands and input).
    Done {
        result: Value,
        #[serde(default)]
        effects: Vec<PackageEffectDto>,
    },
    /// A destructive call was refused: show `effects`, then resend with `confirmed`.
    NeedsConfirmation {
        /// The parameters the action was run with, resolved.
        #[serde(default, skip_serializing_if = "Value::is_null")]
        params: Value,
        effects: Vec<PackageEffectDto>,
    },
}

/// What the daemon tells frontends, one JSON object per SSE `data:` line of
/// `GET /v1/packages/events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PackageNotice {
    /// Ask again for this tab's rows and drawing.
    Invalidate { tab: String },
    /// Show `tab` and, if given, send its `command` with `args` (with `confirmed` false).
    Open {
        tab: String,
        command: Option<String>,
        args: Value,
        /// The package that asked.
        package: String,
    },
    /// Packages changed: fetch `GET /v1/packages` again.
    Changed { generation: u64 },
    /// Projects or focus groups changed: fetch them again.
    Projects,
    /// There is a newer vett, a restart is pending, or the machine is kept awake or no longer:
    /// fetch the status again.
    Status,
    /// What a newer daemon says.
    #[serde(other)]
    Other,
}
