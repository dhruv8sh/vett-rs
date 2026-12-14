//! User settings: one typed key per setting, resolved in layers. Each value comes from the
//! first layer that has it, looking from the most specific:
//!
//! 1. the project (stored per project),
//! 2. global (stored globally; `config.toml` supplies this layer for keys it maps, when
//!    nothing is stored),
//! 3. the system default.
//!
//! Every resolved value says which layer it came from ([`Source`]). This module is pure: the
//! definitions, validation and the layering. Storage is the `Store` port; file checks are the
//! `SelectionFiles` port; [`crate::services::settings`] puts them together.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::ProjectId;
use crate::review::{ParseNameError, hidden_marks};
use crate::selection::ProfileName;

/// Where a setting is stored: globally, or for one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    Global,
    Project(ProjectId),
}

impl Scope {
    /// The storage key: `global`, or the project id.
    pub fn key(self) -> String {
        match self {
            Self::Global => "global".to_string(),
            Self::Project(id) => id.to_string(),
        }
    }

    pub fn project(self) -> Option<ProjectId> {
        match self {
            Self::Global => None,
            Self::Project(id) => Some(id),
        }
    }
}

/// Which layer a resolved value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    System,
    Global,
    Project,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// The groups settings are shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Context,
    Agents,
    Apps,
    Toggles,
    Reviews,
    Notifications,
    Cost,
    /// GitHub API usage.
    Github,
    /// The terminal UI.
    Ui,
    /// New vett releases.
    Updates,
}

impl Section {
    pub const ALL: [Section; 10] = [
        Self::Context,
        Self::Agents,
        Self::Apps,
        Self::Toggles,
        Self::Reviews,
        Self::Notifications,
        Self::Cost,
        Self::Github,
        Self::Ui,
        Self::Updates,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Agents => "agents",
            Self::Apps => "apps",
            Self::Toggles => "toggles",
            Self::Reviews => "reviews",
            Self::Notifications => "notifications",
            Self::Cost => "cost",
            Self::Github => "github",
            Self::Ui => "ui",
            Self::Updates => "updates",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Context => "Context files",
            Self::Agents => "Agents",
            Self::Apps => "Apps",
            Self::Toggles => "Toggles",
            Self::Reviews => "Reviews",
            Self::Notifications => "Notifications",
            Self::Cost => "Cost",
            Self::Github => "GitHub",
            Self::Ui => "Interface",
            Self::Updates => "Updates",
        }
    }
}

/// The type of a setting's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// An integer in `min..=max`.
    Int {
        min: i64,
        max: i64,
    },
    /// One of the strings; `""` among them means "the agent's own default".
    Enum(&'static [&'static str]),
    /// One line of text; `""` means "the agent's own default".
    Text,
    /// A command line, split shell-style into a program and its arguments (never run through
    /// a shell).
    Command,
    /// Files relative to the project root, in order.
    Files,
    /// An amount of US dollars (`0` or more), or `""` for none.
    Money,
    /// Names (one word or path each, e.g. projects), in order.
    Names,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int { .. } => "int",
            Self::Enum(_) => "enum",
            Self::Text => "text",
            Self::Command => "command",
            Self::Files => "files",
            Self::Money => "money",
            Self::Names => "names",
        }
    }
}

/// A setting's system default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultValue {
    Bool(bool),
    Int(i64),
    Str(&'static str),
    /// An empty list.
    NoFiles,
    /// Depends on the environment of the process that uses it (the CLI or TUI, not the
    /// daemon): the value is `null`, and the string says what the default is.
    Env(&'static str),
}

impl DefaultValue {
    pub fn value(self) -> Value {
        match self {
            Self::Bool(b) => Value::Bool(b),
            Self::Int(n) => Value::from(n),
            Self::Str(s) => Value::from(s),
            Self::NoFiles => Value::Array(Vec::new()),
            Self::Env(_) => Value::Null,
        }
    }

    /// What an environment-dependent default is, e.g. `$VISUAL, then $EDITOR, then vi`.
    pub fn env_hint(self) -> Option<&'static str> {
        match self {
            Self::Env(hint) => Some(hint),
            _ => None,
        }
    }
}

/// One setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDef {
    pub key: &'static str,
    pub section: Section,
    pub kind: Kind,
    pub default: DefaultValue,
    pub description: &'static str,
}

/// The actions that take context files.
pub const CONTEXT_ACTIONS: [&str; 7] = [
    "review",
    "planning",
    "pr_create",
    "issue_create",
    "launch",
    "address_review",
    "build",
];

/// The agents vett can run for most work. Only Claude Code today.
pub const AGENTS: &[&str] = &["claude"];
/// The agents that can write pull request, issue and release texts (`agent.pr_issue.agent`).
pub const DRAFT_AGENTS: &[&str] = &["claude", "codex"];
/// `claude --effort` levels.
pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// Effort levels where `""` (pass none: the agent's default) is allowed.
const EFFORTS_OR_DEFAULT: &[&str] = &["", "low", "medium", "high", "xhigh", "max"];
/// The permission modes an interactive session can start in, as `vett-launch` knows them
/// (`default` passes none). A test in the CLI keeps the two lists equal.
pub const PERMISSION_MODES: &[&str] = &[
    "plan",
    "default",
    "acceptEdits",
    "auto",
    "dontAsk",
    "bypassPermissions",
];

/// Most files one action may list.
pub const MAX_FILES: usize = 32;

/// What an agent is used for; each class has its own profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentClass {
    Review,
    Planning,
    /// Making pull requests and issues.
    PrIssue,
    Launch,
    /// The base advisor and other small calls.
    Helper,
    /// Building (implementing) work from a task.
    Build,
}

impl AgentClass {
    pub const ALL: [AgentClass; 6] = [
        Self::Review,
        Self::Planning,
        Self::PrIssue,
        Self::Launch,
        Self::Helper,
        Self::Build,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Planning => "planning",
            Self::PrIssue => "pr_issue",
            Self::Launch => "launch",
            Self::Helper => "helper",
            Self::Build => "build",
        }
    }
}

impl FromStr for AgentClass {
    type Err = ParseNameError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| ParseNameError {
                what: "agent class",
                value: s.to_string(),
                expected: Self::ALL.map(Self::as_str).join(", "),
            })
    }
}

impl fmt::Display for AgentClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

macro_rules! def {
    ($key:expr, $section:ident, $kind:expr, $default:expr, $desc:literal) => {
        SettingDef {
            key: $key,
            section: Section::$section,
            kind: $kind,
            default: $default,
            description: $desc,
        }
    };
}

macro_rules! profile {
    ($class:literal, $effort_kind:expr, $effort:literal) => {
        profile!($class, AGENTS, $effort_kind, $effort)
    };
    ($class:literal, $agents:expr, $effort_kind:expr, $effort:literal) => {
        [
            def!(
                concat!("agent.", $class, ".agent"),
                Agents,
                Kind::Enum($agents),
                DefaultValue::Str("claude"),
                "The agent that runs this kind of work"
            ),
            def!(
                concat!("agent.", $class, ".model"),
                Agents,
                Kind::Text,
                DefaultValue::Str(""),
                "Model: an alias (opus, sonnet, haiku) or a full id; empty: the agent's default"
            ),
            def!(
                concat!("agent.", $class, ".effort"),
                Agents,
                Kind::Enum($effort_kind),
                DefaultValue::Str($effort),
                "How hard the agent thinks (low, medium, high, xhigh, max)"
            ),
        ]
    };
}

const fn files(key: &'static str, description: &'static str) -> SettingDef {
    SettingDef {
        key,
        section: Section::Context,
        kind: Kind::Files,
        default: DefaultValue::NoFiles,
        description,
    }
}

const REVIEW_PROFILE: [SettingDef; 3] = profile!("review", EFFORTS, "medium");
const PLANNING_PROFILE: [SettingDef; 3] = profile!("planning", EFFORTS_OR_DEFAULT, "");
const PR_ISSUE_PROFILE: [SettingDef; 3] =
    profile!("pr_issue", DRAFT_AGENTS, EFFORTS_OR_DEFAULT, "");
const LAUNCH_PROFILE: [SettingDef; 3] = profile!("launch", EFFORTS_OR_DEFAULT, "");
const HELPER_PROFILE: [SettingDef; 3] = profile!("helper", EFFORTS, "low");
const BUILD_PROFILE: [SettingDef; 3] = profile!("build", EFFORTS, "medium");

/// Every setting, in display order.
/// The values of `pr.merge_method`.
pub const MERGE_METHODS: &[&str] = &["", "merge", "squash", "rebase"];

pub const SETTINGS: &[SettingDef] = &[
    files(
        "context.review",
        "Files given to the review agent as the project's review guide (from your clone, never the PR)",
    ),
    files(
        "context.planning",
        "Files for planning (stored for a later version)",
    ),
    files(
        "context.pr_create",
        "Files that guide the agent writing pull request titles and bodies (from your clone)",
    ),
    files(
        "context.issue_create",
        "Files that guide the agent writing issue titles and bodies (from your clone)",
    ),
    files(
        "context.launch",
        "Files attached to every launched session (removable per launch)",
    ),
    files(
        "context.address_review",
        "Files for addressing review comments (stored for a later version)",
    ),
    files(
        "context.build",
        "Files given to the agent that builds a task (from your clone)",
    ),
    def!(
        "profile.task",
        Agents,
        Kind::Text,
        DefaultValue::Str(""),
        "The profile used for task work when none is chosen; empty: none"
    ),
    def!(
        "profile.review",
        Agents,
        Kind::Text,
        DefaultValue::Str(""),
        "The profile used for reviews when none is chosen; clears persona.review in the same scope"
    ),
    def!(
        "profile.build",
        Agents,
        Kind::Text,
        DefaultValue::Str(""),
        "The profile used for building when none is chosen; empty: none"
    ),
    def!(
        "persona.review",
        Agents,
        Kind::Text,
        DefaultValue::Str(""),
        "A persona file for reviews (relative path); clears profile.review in the same scope"
    ),
    REVIEW_PROFILE[0],
    REVIEW_PROFILE[1],
    REVIEW_PROFILE[2],
    PLANNING_PROFILE[0],
    PLANNING_PROFILE[1],
    PLANNING_PROFILE[2],
    PR_ISSUE_PROFILE[0],
    PR_ISSUE_PROFILE[1],
    PR_ISSUE_PROFILE[2],
    LAUNCH_PROFILE[0],
    LAUNCH_PROFILE[1],
    LAUNCH_PROFILE[2],
    def!(
        "agent.launch.permission_mode",
        Agents,
        Kind::Enum(PERMISSION_MODES),
        DefaultValue::Str("default"),
        "The permission mode launched sessions start in (bypass always asks first)"
    ),
    def!(
        "agent.launch.launcher",
        Agents,
        Kind::Text,
        DefaultValue::Str("claude"),
        "Default launcher for `vett task launch` and `vett worktree launch` (e.g. claude, codex, vscode-claude, vscode-codex)"
    ),
    def!(
        "agent.launch.vscode_at_root",
        Agents,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Open VS Code at the project root instead of the task worktree (the prompt directs Claude/Codex to the worktree)"
    ),
    HELPER_PROFILE[0],
    HELPER_PROFILE[1],
    HELPER_PROFILE[2],
    BUILD_PROFILE[0],
    BUILD_PROFILE[1],
    BUILD_PROFILE[2],
    def!(
        "agent.max_concurrent",
        Agents,
        Kind::Int { min: 0, max: 16 },
        DefaultValue::Int(0),
        "Most agent reviews that run at once: globally (lowers agents.max_review), or for one project (0: no limit)"
    ),
    def!(
        "explain.max_concurrent",
        Agents,
        Kind::Int { min: 1, max: 16 },
        DefaultValue::Int(1),
        "Most explanations that run at once (global only)"
    ),
    def!(
        "apps.editor",
        Apps,
        Kind::Command,
        DefaultValue::Env("$VISUAL, then $EDITOR, then vi"),
        "Editor for drafts, comments and prompts (split like a shell, never run by one)"
    ),
    def!(
        "apps.browser",
        Apps,
        Kind::Command,
        DefaultValue::Env("xdg-open (open on macOS)"),
        "Opens pull requests and issues; gets the URL as its last argument"
    ),
    def!(
        "apps.terminal",
        Apps,
        Kind::Command,
        DefaultValue::Env(
            "$TERMINAL, then the first found of kitty, alacritty, foot, wezterm, ghostty, konsole, gnome-terminal, xterm"
        ),
        "Terminal for launched sessions; one of kitty, alacritty, foot, wezterm, ghostty, konsole, gnome-terminal, xterm"
    ),
    def!(
        "apps.vscode",
        Apps,
        Kind::Command,
        DefaultValue::Str("code"),
        "VS Code CLI command for `vscode-*` launchers (e.g. code, cursor, codium)"
    ),
    def!(
        "open_in_browser.on_create_issue",
        Toggles,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Open an issue vett creates in the browser"
    ),
    def!(
        "open_in_browser.on_create_pr",
        Toggles,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Open a pull request vett creates in the browser"
    ),
    def!(
        "open_in_browser.after_review_post",
        Toggles,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Open the pull request after posting its review (asks once for several)"
    ),
    def!(
        "milestones.semver",
        Toggles,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Milestone titles must be versions (vX.Y.Z) when vett creates or renames them"
    ),
    def!(
        "refresh.forge_secs",
        Toggles,
        Kind::Int { min: 5, max: 3600 },
        DefaultValue::Int(30),
        "How often the TUI refetches GitHub data on screen, in seconds"
    ),
    def!(
        "refresh.reviews_secs",
        Toggles,
        Kind::Int { min: 2, max: 3600 },
        DefaultValue::Int(10),
        "How often the TUI refetches review runs, in seconds"
    ),
    def!(
        "confirm.bulk",
        Toggles,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Ask before bulk actions (bypassPermissions always asks)"
    ),
    def!(
        "power.keep_awake",
        Toggles,
        Kind::Enum(crate::power::KEEP_AWAKE_MODES),
        DefaultValue::Str("while_busy"),
        "Keep the machine awake: off, while_busy (reviews, builds, agent calls) or always"
    ),
    def!(
        "worktree.dir",
        Toggles,
        Kind::Text,
        DefaultValue::Str(""),
        "Base directory for new task worktrees (relative to the project root, or an absolute/~/ path; empty: vett's data directory)"
    ),
    def!(
        "worktree.gc.remove_after_days",
        Toggles,
        Kind::Int { min: 0, max: 3650 },
        DefaultValue::Int(0),
        "Remove worktrees of done or abandoned tasks untouched this many days (never ones with local changes or unpushed commits); 0: never"
    ),
    def!(
        "worktree.gc.clean_build_after_days",
        Toggles,
        Kind::Int { min: 0, max: 3650 },
        DefaultValue::Int(0),
        "Delete the build output (target/) of idle task worktrees untouched this many days, keeping the checkout; 0: never"
    ),
    def!(
        "worktree.auto_remove_merged",
        Toggles,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Automatically remove clean, pushed, idle worktrees whose branch or PR is merged (branches are kept)"
    ),
    def!(
        "review.allow_stale_post",
        Reviews,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Post a draft even when the pull request head moved since it was written"
    ),
    def!(
        "review.max_comments",
        Reviews,
        Kind::Int { min: 1, max: 200 },
        DefaultValue::Int(30),
        "Most inline comments a review keeps (the most severe); the rest go in the summary"
    ),
    def!(
        "notifications.enabled",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Desktop notifications from the daemon (notify-send); each kind has its own toggle"
    ),
    def!(
        "notifications.desktop",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Show notifications on this computer's desktop"
    ),
    def!(
        "notifications.phone",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Send notifications to paired phones too (`vett device pair`)"
    ),
    def!(
        "notifications.session_finished",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when a background agent session ends"
    ),
    def!(
        "notifications.session_launched",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when a paired phone launches an agent session on this computer"
    ),
    def!(
        "notifications.review_drafted",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when an agent review is drafted (verdict and comment count)"
    ),
    def!(
        "notifications.review_failed",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when an agent review fails"
    ),
    def!(
        "notifications.posted",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when a review and its comments are posted to GitHub"
    ),
    def!(
        "notifications.review_requested",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify about new review requests (the daemon polls every notifications.poll_secs)"
    ),
    def!(
        "notifications.poll_secs",
        Notifications,
        Kind::Int {
            min: 60,
            max: 86_400
        },
        DefaultValue::Int(300),
        "How often the daemon checks for new review requests, in seconds"
    ),
    def!(
        "notifications.build_finished",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when a build fails (and succeeds, with notifications.build_success)"
    ),
    def!(
        "notifications.build_success",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Also notify when a build succeeds"
    ),
    def!(
        "notifications.created",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when vett opens a pull request or creates an issue"
    ),
    def!(
        "notifications.merged",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when vett merges a pull request (`vett pr merge`)"
    ),
    def!(
        "notifications.cost_cap",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify at 80% of cost.daily_cap_usd and when it is reached (once a day each)"
    ),
    def!(
        "notifications.worktree_removable",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when merged, clean, idle worktrees are ready to remove"
    ),
    def!(
        "notifications.update",
        Notifications,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Notify when a new vett release is out (updates.auto) and after vett updated itself"
    ),
    def!(
        "cost.daily_cap_usd",
        Cost,
        Kind::Money,
        DefaultValue::Str(""),
        "Most US dollars agent calls may cost per local day (empty: no cap); past it new background calls are refused"
    ),
    def!(
        "pr.merge_method",
        Github,
        Kind::Enum(MERGE_METHODS),
        DefaultValue::Str(""),
        "How `vett pr merge` merges when no --merge/--squash/--rebase is given (empty: the first the repository allows of merge, squash, rebase)"
    ),
    def!(
        GITHUB_TASK_SYNC_SECS,
        Github,
        Kind::Int {
            min: 60,
            max: 86_400
        },
        DefaultValue::Int(300),
        "How often the daemon moves tasks along from their pull requests, in seconds (slowed as the GitHub budget runs low)"
    ),
    def!(
        GITHUB_MAX_CALLS,
        Github,
        Kind::Int {
            min: 0,
            max: 1_000_000
        },
        DefaultValue::Int(0),
        "Most GitHub points per hour vett plans with, per API (0: GitHub's own limit); background polling slows as it runs out (global only)"
    ),
    def!(
        GITHUB_FLOOR_PCT,
        Github,
        Kind::Int { min: 0, max: 100 },
        DefaultValue::Int(10),
        "Below this percent of a GitHub budget, background polling pauses until it resets and reads go through the other API (global only)"
    ),
    def!(
        "ui.default_projects",
        Ui,
        Kind::Names,
        DefaultValue::NoFiles,
        "Projects the terminal UI starts focused on (names, ids, roots or owner/name; empty: all; global only)"
    ),
    def!(
        "updates.check",
        Updates,
        Kind::Bool,
        DefaultValue::Bool(true),
        "Check for new vett releases (on start, then every updates.check_hours; global only)"
    ),
    def!(
        "updates.auto",
        Updates,
        Kind::Enum(crate::update::AUTO_MODES),
        DefaultValue::Str("notify"),
        "What a new release leads to: off (only the status hint), notify, or install (without asking, once idle; global only)"
    ),
    def!(
        "updates.check_hours",
        Updates,
        Kind::Int { min: 1, max: 720 },
        DefaultValue::Int(24),
        "Hours between checks for new vett releases (global only)"
    ),
    def!(
        "updates.prereleases",
        Updates,
        Kind::Bool,
        DefaultValue::Bool(false),
        "Count pre-releases (v1.2.0-rc.1) as new releases (global only)"
    ),
];

/// How often the daemon syncs tasks with their pull requests.
pub const GITHUB_TASK_SYNC_SECS: &str = "github.poll.task_sync_secs";
/// vett's own hourly cap on each GitHub API budget.
pub const GITHUB_MAX_CALLS: &str = "github.max_calls_per_hour";
/// Percent of a GitHub budget below which background polling pauses.
pub const GITHUB_FLOOR_PCT: &str = "github.floor_pct";

/// Settings only the global scope may set.
pub fn global_only(key: &str) -> bool {
    matches!(
        key,
        "explain.max_concurrent"
            | "ui.default_projects"
            | GITHUB_MAX_CALLS
            | GITHUB_FLOOR_PCT
            | crate::update::CHECK_KEY
            | crate::update::AUTO_KEY
            | crate::update::CHECK_HOURS_KEY
            | crate::update::PRERELEASES_KEY
            | crate::update::NOTIFY_KEY
    )
}

/// The setting named `key`.
pub fn def(key: &str) -> Option<&'static SettingDef> {
    SETTINGS.iter().find(|d| d.key == key)
}

/// The setting named `key`, or an error listing the keys.
pub fn find(key: &str) -> Result<&'static SettingDef, String> {
    def(key).ok_or_else(|| format!("unknown setting `{key}` (see `vett config list`)"))
}

/// A string for `kind` given as text (from the command line): `true`/`false`, a number, a
/// comma-separated or JSON list. Anything already typed passes through.
pub fn coerce(kind: Kind, value: Value) -> Result<Value, String> {
    let Value::String(text) = &value else {
        return Ok(value);
    };
    let text = text.trim();
    match kind {
        Kind::Bool => match text.to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" | "1" => Ok(Value::Bool(true)),
            "false" | "off" | "no" | "0" => Ok(Value::Bool(false)),
            _ => Err(format!("`{text}` is not true or false")),
        },
        Kind::Int { .. } => text
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| format!("`{text}` is not a whole number")),
        Kind::Files | Kind::Names => {
            if text.starts_with('[') {
                serde_json::from_str(text).map_err(|e| format!("not a JSON list: {e}"))
            } else {
                Ok(Value::Array(
                    text.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(Value::from)
                        .collect(),
                ))
            }
        }
        Kind::Money => {
            if text.is_empty() || text == "none" {
                return Ok(Value::from(""));
            }
            text.trim_start_matches('$')
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .ok_or_else(|| format!("`{text}` is not an amount of dollars like 5 or 12.50"))
        }
        Kind::Enum(_) | Kind::Text | Kind::Command => Ok(value),
    }
}

fn hidden(text: &str) -> bool {
    hidden_marks(text).any(|(c, hidden)| hidden || c == '\n' || c == '\r')
}

/// Checks `value` for `def` and returns it normalized. File lists are only checked for
/// shape here; whether each file exists and may be read is checked against the project.
pub fn validate(def: &SettingDef, value: Value) -> Result<Value, String> {
    let value = coerce(def.kind, value)?;
    let key = def.key;
    if key.starts_with("profile.")
        && let Some(name) = value.as_str().filter(|s| !s.is_empty())
    {
        name.trim()
            .parse::<ProfileName>()
            .map_err(|e| format!("{key}: {e}"))?;
    }
    match def.kind {
        Kind::Bool => match value {
            Value::Bool(_) => Ok(value),
            _ => Err(format!("{key} is true or false")),
        },
        Kind::Int { min, max } => match value.as_i64() {
            Some(n) if (min..=max).contains(&n) => Ok(Value::from(n)),
            Some(n) => Err(format!("{key} must be between {min} and {max}, not {n}")),
            None => Err(format!("{key} is a whole number")),
        },
        Kind::Enum(choices) => match value.as_str() {
            Some(s) if choices.contains(&s) => Ok(value),
            Some(s) => Err(format!(
                "`{s}` is not a valid {key} (expected one of: {})",
                choices
                    .iter()
                    .map(|c| if c.is_empty() { "\"\" (default)" } else { c })
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            None => Err(format!("{key} is a string")),
        },
        Kind::Text => {
            let Some(s) = value.as_str() else {
                return Err(format!("{key} is a string"));
            };
            let s = s.trim();
            if s.len() > 200 || s.chars().any(char::is_whitespace) || hidden(s) {
                return Err(format!(
                    "{key} must be one word without spaces (e.g. sonnet, or a full model id)"
                ));
            }
            if s.starts_with('-') {
                return Err(format!("{key} may not start with `-`"));
            }
            Ok(Value::from(s))
        }
        Kind::Command => {
            let Some(s) = value.as_str() else {
                return Err(format!("{key} is a command line (a string)"));
            };
            split_command(s).map_err(|e| format!("{key}: {e}"))?;
            Ok(Value::from(s.trim()))
        }
        Kind::Money => match &value {
            Value::String(s) if s.is_empty() => Ok(value),
            Value::Number(n) => match n.as_f64() {
                Some(x) if x.is_finite() && (0.0..=1_000_000.0).contains(&x) => Ok(value),
                _ => Err(format!("{key} must be between 0 and 1000000 dollars")),
            },
            _ => Err(format!("{key} is an amount of dollars, or empty for none")),
        },
        Kind::Files => {
            let Value::Array(items) = value else {
                return Err(format!("{key} is a list of files"));
            };
            if items.len() > MAX_FILES {
                return Err(format!("{key} may list at most {MAX_FILES} files"));
            }
            let mut out: Vec<Value> = Vec::with_capacity(items.len());
            for item in items {
                let Some(path) = item.as_str().map(str::trim) else {
                    return Err(format!("{key}: every file is a string"));
                };
                if path.is_empty() || hidden(path) || path.contains('\0') {
                    return Err(format!("{key}: `{path}` is not a usable file path"));
                }
                let v = Value::from(path);
                if !out.contains(&v) {
                    out.push(v);
                }
            }
            Ok(Value::Array(out))
        }
        Kind::Names => names(key, value),
    }
}

/// A list of names for `key`: trimmed, each once, none empty or hiding characters.
fn names(key: &str, value: Value) -> Result<Value, String> {
    let Value::Array(items) = value else {
        return Err(format!("{key} is a list of names"));
    };
    let mut out: Vec<Value> = Vec::with_capacity(items.len());
    for item in items {
        let Some(name) = item.as_str().map(str::trim) else {
            return Err(format!("{key}: every name is a string"));
        };
        if name.is_empty() || name.len() > 4096 || hidden(name) || name.contains('\0') {
            return Err(format!("{key}: `{name}` is not a usable name"));
        }
        let v = Value::from(name);
        if !out.contains(&v) {
            out.push(v);
        }
    }
    Ok(Value::Array(out))
}

/// A file path that names a file in any project: relative, without `..`. Global file lists
/// may only hold these (there is no project root to resolve others against).
pub fn check_relative(key: &str, path: &str) -> Result<(), String> {
    let p = std::path::Path::new(path);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "{key}: `{path}` must be relative to the project root, without `..`, when set globally"
        ));
    }
    Ok(())
}

/// Splits a command line like a POSIX shell would split words (quotes and backslashes), but
/// expands nothing: no variables, globs or command substitution. Fails on unbalanced quotes
/// or an empty command.
pub fn split_command(command: &str) -> Result<Vec<String>, String> {
    let words = shlex::split(command)
        .ok_or_else(|| format!("`{command}` has unbalanced quotes or a trailing backslash"))?;
    if words.first().is_none_or(String::is_empty) {
        return Err("the command is empty".to_string());
    }
    Ok(words)
}

/// `word` quoted so that [`split_command`] gives it back as one word.
pub fn quote_word(word: &str) -> String {
    shlex::try_quote(word).map_or_else(|_| word.to_string(), std::borrow::Cow::into_owned)
}

/// The stored layers of one setting, most general first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layers {
    /// From `config.toml`, part of the global layer.
    pub config: Option<Value>,
    pub global: Option<Value>,
    /// From the project's [`PROJECT_FILE`], part of the project layer.
    pub file: Option<Value>,
    pub project: Option<Value>,
}

/// A setting's effective value and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub def: &'static SettingDef,
    /// `null` for an environment-dependent default (see [`DefaultValue::Env`]).
    pub value: Value,
    pub source: Source,
    /// The value came from a config file, not the database: `config.toml` for a global
    /// value, the project's [`PROJECT_FILE`] for a project one.
    pub from_config: bool,
    /// What unsetting it in the scope asked about would leave.
    pub inherited: Value,
    pub inherited_source: Source,
    /// Set only by `SettingsService::set`: the setting that was cleared in the same scope
    /// because it excludes the one just set.
    pub cleared: Option<&'static str>,
}

/// The value of `def` in `scope`: project (only for a project scope; stored, else the project
/// file), else global (stored, else `config.toml`), else the system default.
pub fn resolve(def: &'static SettingDef, layers: &Layers, project_scope: bool) -> Resolved {
    let system = (def.default.value(), Source::System, false);
    let global = layers
        .global
        .clone()
        .map(|v| (v, Source::Global, false))
        .or_else(|| layers.config.clone().map(|v| (v, Source::Global, true)));
    let below = global.unwrap_or(system);
    let top = if project_scope {
        layers
            .project
            .clone()
            .map(|v| (v, Source::Project, false))
            .or_else(|| layers.file.clone().map(|v| (v, Source::Project, true)))
    } else {
        None
    };
    let (inherited, inherited_source) = if project_scope {
        (below.0.clone(), below.1)
    } else {
        (def.default.value(), Source::System)
    };
    let (value, source, from_config) = top.unwrap_or(below);
    Resolved {
        def,
        value,
        source,
        from_config,
        inherited,
        inherited_source,
        cleared: None,
    }
}

/// The stored values of every setting, by scope; values that are no longer valid (a newer or
/// older vett wrote them) are left out.
pub fn layers_of(
    config: &BTreeMap<String, Value>,
    global: &BTreeMap<String, Value>,
    file: Option<&BTreeMap<String, Value>>,
    project: Option<&BTreeMap<String, Value>>,
    def: &SettingDef,
) -> Layers {
    let valid =
        |m: &BTreeMap<String, Value>| m.get(def.key).and_then(|v| validate(def, v.clone()).ok());
    Layers {
        config: valid(config),
        global: valid(global),
        file: file.and_then(valid),
        project: project.and_then(valid),
    }
}

/// A project's neutral configuration, in its own clone (never a PR checkout): what the
/// project wants, whichever agent runs it. Each agent adapter maps it to its own format.
pub const PROJECT_FILE: &str = ".vett/project.toml";

/// Whether the project file may set `key`: what work the project wants and who does it
/// (context files, profiles, personas, agent, model and effort, the default launcher), never
/// how much an agent may do (`agent.launch.permission_mode`) or machine-wide limits. A
/// checked-out branch can change the file, so it gets no say over permissions.
pub fn project_file_allows(key: &str) -> bool {
    if global_only(key) {
        return false;
    }
    if key.starts_with("context.") || key.starts_with("profile.") || key == "persona.review" {
        return true;
    }
    if key == "agent.launch.launcher" {
        return true;
    }
    key.strip_prefix("agent.")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(class, field)| {
            class.parse::<AgentClass>().is_ok() && matches!(field, "agent" | "model" | "effort")
        })
}

/// The settings in a project file's text, and what was wrong with it: nested tables name
/// dotted keys (`[agent.review]` `model = "opus"` is `agent.review.model`). A file that is not
/// TOML gives no settings; an unknown key, a key the file may not set (see
/// [`project_file_allows`]) or an invalid value is left out, and the others still count. A
/// branch checked out in the clone must not break every setting of the project.
pub fn parse_project_file(text: &str) -> (BTreeMap<String, Value>, Vec<String>) {
    fn flatten(
        prefix: &str,
        table: toml::Table,
        out: &mut BTreeMap<String, Value>,
        problems: &mut Vec<String>,
    ) {
        for (name, value) in table {
            let key = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}.{name}")
            };
            match value {
                // No setting takes a table: one on a setting's own key is a mistake, not
                // nested keys (`[profile.review]` instead of `profile.review = "name"`).
                toml::Value::Table(_) if def(&key).is_some() => problems.push(format!(
                    "{key} takes a single value, not a table (e.g. `{key} = ...`)"
                )),
                toml::Value::Table(t) => flatten(&key, t, out, problems),
                v => match one(&key, v) {
                    Ok(value) => {
                        out.insert(key, value);
                    }
                    Err(e) => problems.push(e),
                },
            }
        }
    }
    fn one(key: &str, v: toml::Value) -> Result<Value, String> {
        let def = find(key)?;
        if !project_file_allows(key) {
            return Err(format!("{key} cannot be set in {PROJECT_FILE}"));
        }
        // File paths are checked against the clone when they are read.
        let json = serde_json::to_value(v).map_err(|e| format!("{key}: {e}"))?;
        validate(def, json)
    }
    let mut out = BTreeMap::new();
    let mut problems = Vec::new();
    match toml::from_str::<toml::Table>(text) {
        Ok(table) => flatten("", table, &mut out, &mut problems),
        Err(e) => problems.push(format!("not valid TOML, ignored: {}", e.message())),
    }
    (out, problems)
}

/// An agent profile: who runs a class of work, and how.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentProfile {
    /// One of [`AGENTS`].
    pub agent: String,
    /// `None`: the agent's default model.
    pub model: Option<String>,
    /// `None`: the agent's default effort.
    pub effort: Option<String>,
    /// Launch only: the permission mode.
    pub permission_mode: Option<String>,
}

/// Per-run overrides of a profile (a request's or a command line's).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProfileOverride {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl AgentProfile {
    /// The profile with `over` applied, each value checked like the setting it overrides.
    pub fn with(mut self, class: AgentClass, over: &ProfileOverride) -> Result<Self, String> {
        let key = |field: &str| format!("agent.{}.{field}", class.as_str());
        if let Some(agent) = &over.agent {
            let def = find(&key("agent"))?;
            self.agent = validate(def, Value::from(agent.as_str()))?
                .as_str()
                .unwrap_or_default()
                .to_string();
        }
        if let Some(model) = &over.model {
            let def = find(&key("model"))?;
            let model = validate(def, Value::from(model.as_str()))?;
            self.model = model.as_str().filter(|m| !m.is_empty()).map(str::to_string);
        }
        if let Some(effort) = &over.effort {
            let def = find(&key("effort"))?;
            let effort = validate(def, Value::from(effort.as_str()))?;
            self.effort = effort
                .as_str()
                .filter(|e| !e.is_empty())
                .map(str::to_string);
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_profiles_complete() {
        let mut keys: Vec<&str> = SETTINGS.iter().map(|d| d.key).collect();
        keys.sort_unstable();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n);
        for class in AgentClass::ALL {
            for field in ["agent", "model", "effort"] {
                assert!(def(&format!("agent.{class}.{field}")).is_some());
            }
        }
        for action in CONTEXT_ACTIONS {
            assert_eq!(def(&format!("context.{action}")).unwrap().kind, Kind::Files);
        }
        for d in SETTINGS {
            if d.default.env_hint().is_none() {
                assert_eq!(
                    validate(d, d.default.value()),
                    Ok(d.default.value()),
                    "{}",
                    d.key
                );
            }
        }
    }
}
