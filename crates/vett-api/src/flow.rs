//! Declarative custom tabs, conditional workflow rules, `vett://` deep links, and UI/flow
//! test scripts shared across CLI, client, TUI, and GUI.

use std::collections::BTreeMap;
use std::str::FromStr;

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use crate::query::{Query, Row};

pub const TAB_CONFIG_VERSION: u32 = 1;
pub const SCRIPT_VERSION: u32 = 1;

const QUERY_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'&')
    .add(b'=')
    .add(b'+')
    .add(b'%')
    .add(b'?');

/// Characters escaped inside a single `vett://` path segment.
const SEGMENT_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`');

/// Largest workflow payload (file or inline) accepted for import.
pub const MAX_IMPORT_BYTES: usize = 1024 * 1024;

/// Shortcut characters a custom tab cannot claim.
///
/// The TUI tries a view's own `on_key` before the custom-tab shortcut match, so any key a view
/// handles would silently shadow the shortcut. This is therefore the union of:
/// - global keys in `vett-tui/src/app.rs` `on_key` (`q ? F r ! Z T E X W / 0-9`, and the `j k g G`
///   navigation keys);
/// - the single-character keys handled by the view `on_key`s in `vett-tui/src/views/` (builds,
///   dashboard, graph, milestones, project views, PRs, reviews, settings, tasks, worktrees) and
///   the workflows manager in `vett-tui/src/workflows.rs`.
///
/// Keep it in step when a new view key is added. Free: lowercase `y`/`z`, most uppercase letters
/// (e.g. `A`, `C`, `H`, `M`, `N`, `O`, `Q`, `U`, `V`, `Y`) and punctuation other than `[`/`]`
/// (dashboard card focus).
pub const RESERVED_SHORTCUTS: &[char] = &[
    // Global (app.rs).
    'q', 'r', 'F', '?', 'T', 'E', 'X', 'W', '!', 'Z', '/', 'j', 'k', 'g', 'G', '0', '1', '2', '3',
    '4', '5', '6', '7', '8', '9', // View-local (views/*.rs, workflows.rs).
    'a', 'b', 'c', 'd', 'e', 'f', 'h', 'i', 'l', 'm', 'n', 'o', 'p', 's', 't', 'u', 'v', 'w', 'x',
    'B', 'D', 'I', 'J', 'K', 'L', 'P', 'R', 'S', // Dashboard card focus (views/dashboard.rs).
    '[', ']',
];

const MAX_TITLE_CHARS: usize = 80;
const MAX_QUERY_CHARS: usize = 1000;
const MAX_RULES: usize = 32;

/// Built-in views a custom tab can render on top of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabBaseView {
    Dashboard,
    Reviews,
    Prs,
    Builds,
    Tasks,
    Milestones,
    Worktrees,
    Settings,
    Graph,
}

impl TabBaseView {
    pub const ALL: [Self; 9] = [
        Self::Dashboard,
        Self::Reviews,
        Self::Prs,
        Self::Builds,
        Self::Tasks,
        Self::Milestones,
        Self::Worktrees,
        Self::Settings,
        Self::Graph,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Reviews => "reviews",
            Self::Prs => "prs",
            Self::Builds => "builds",
            Self::Tasks => "tasks",
            Self::Milestones => "milestones",
            Self::Worktrees => "worktrees",
            Self::Settings => "settings",
            Self::Graph => "graph",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Reviews => "Reviews",
            Self::Prs => "PRs",
            Self::Builds => "Builds",
            Self::Tasks => "Tasks",
            Self::Milestones => "Milestones",
            Self::Worktrees => "Worktrees",
            Self::Settings => "Settings",
            Self::Graph => "Graph",
        }
    }
}

impl FromStr for TabBaseView {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "dashboard" | "dash" => Ok(Self::Dashboard),
            "reviews" | "review" => Ok(Self::Reviews),
            "prs" | "pr" | "pull_requests" | "pull-requests" => Ok(Self::Prs),
            "builds" | "build" => Ok(Self::Builds),
            "tasks" | "task" => Ok(Self::Tasks),
            "milestones" | "milestone" => Ok(Self::Milestones),
            "worktrees" | "worktree" | "wt" => Ok(Self::Worktrees),
            "settings" | "setting" => Ok(Self::Settings),
            "graph" => Ok(Self::Graph),
            other => Err(format!("unknown view '{other}'")),
        }
    }
}

/// Safe, declarative built-in actions a rule can associate with matching rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowAction {
    Inspect,
    Launch,
    StartReview,
    OpenBrowser,
    RemoveWorktree,
    PruneWorktrees,
    SuggestRemovals,
    Refresh,
}

impl FlowAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inspect => "inspect",
            Self::Launch => "launch",
            Self::StartReview => "start_review",
            Self::OpenBrowser => "open_browser",
            Self::RemoveWorktree => "remove_worktree",
            Self::PruneWorktrees => "prune_worktrees",
            Self::SuggestRemovals => "suggest_removals",
            Self::Refresh => "refresh",
        }
    }
}

/// One conditional branch inside a custom tab / workflow (evaluated in order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowRule {
    pub name: String,
    #[serde(default)]
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<FlowAction>,
    /// Optional agent prompt or instruction template for matching rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// A shareable, declarative custom tab / workflow definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabSpec {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    pub base_view: TabBaseView,
    /// Optional project IDs/names to scope this tab to (`empty` = inherit session focus).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    /// Tab-level filter and sort query (`AND`/`OR`/`sort:` qualifiers).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query: String,
    /// Optional ordered conditional rules (e.g. conflicts -> changes requested -> approved).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<FlowRule>,
    /// Optional shortcut digit/char for quick jump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<char>,
    #[serde(default)]
    pub hidden: bool,
}

/// How a row matched a [`TabSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchedRule {
    pub rule_index: Option<usize>,
    pub rule_name: Option<String>,
    pub action: Option<FlowAction>,
    pub prompt: Option<String>,
}

impl TabSpec {
    /// Checks whether `row` matches the tab's base query and (if present) any ordered rule.
    #[must_use]
    pub fn match_row<T: Row>(&self, row: &T) -> Option<MatchedRule> {
        if !self.query.trim().is_empty() && !Query::parse(&self.query).matches(row) {
            return None;
        }
        if self.rules.is_empty() {
            return Some(MatchedRule {
                rule_index: None,
                rule_name: None,
                action: None,
                prompt: None,
            });
        }
        for (idx, rule) in self.rules.iter().enumerate() {
            if rule.query.trim().is_empty() || Query::parse(&rule.query).matches(row) {
                return Some(MatchedRule {
                    rule_index: Some(idx),
                    rule_name: Some(rule.name.clone()),
                    action: rule.action,
                    prompt: rule.prompt.clone(),
                });
            }
        }
        None
    }

    /// [`Self::validate_structure`] plus [`Self::validate_queries`]: what every save and
    /// import must pass.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_structure()?;
        self.validate_queries()
    }

    /// Checks the tab's and its rules' queries with [`crate::query::validate_query`]
    /// (syntax, qualifier keys and closed values for the base view).
    pub fn validate_queries(&self) -> Result<(), String> {
        let id = &self.id;
        crate::query::validate_query(&self.query, self.base_view)
            .map_err(|e| format!("tab '{id}' query: {e}"))?;
        for rule in &self.rules {
            crate::query::validate_query(&rule.query, self.base_view)
                .map_err(|e| format!("tab '{id}' rule `{}`: {e}", rule.name))?;
        }
        Ok(())
    }

    /// Ids, titles, lengths and shortcuts: what a file must pass to be loaded at all. Query
    /// problems are deliberately not here, so a typo (or a value a newer daemon added) in one
    /// query never makes the whole `tabs.json` unloadable.
    pub fn validate_structure(&self) -> Result<(), String> {
        let id = self.id.trim();
        if id.is_empty() {
            return Err("tab id cannot be empty".into());
        }
        if self.id != id {
            return Err(format!(
                "tab id '{}' has leading or trailing whitespace",
                self.id
            ));
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!(
                "tab id '{id}' may only contain ASCII letters, digits, '-' or '_'"
            ));
        }
        if self.title.trim().is_empty() {
            return Err(format!("tab '{id}' title cannot be empty"));
        }
        if self.title.chars().count() > MAX_TITLE_CHARS {
            return Err(format!(
                "tab '{id}' title is longer than {MAX_TITLE_CHARS} characters"
            ));
        }
        if self.query.chars().count() > MAX_QUERY_CHARS {
            return Err(format!(
                "tab '{id}' query is longer than {MAX_QUERY_CHARS} characters"
            ));
        }
        if self.rules.len() > MAX_RULES {
            return Err(format!("tab '{id}' has more than {MAX_RULES} rules"));
        }
        for rule in &self.rules {
            if rule.name.trim().is_empty() {
                return Err(format!("tab '{id}' contains a rule with an empty name"));
            }
            if rule.name.chars().count() > MAX_TITLE_CHARS
                || rule.query.chars().count() > MAX_QUERY_CHARS
            {
                return Err(format!("tab '{id}' rule '{}' is too long", rule.name));
            }
        }
        if let Some(c) = self.shortcut
            && (RESERVED_SHORTCUTS.contains(&c) || c.is_whitespace() || c.is_control())
        {
            return Err(format!(
                "tab '{id}' shortcut '{}' is reserved or not printable",
                c.escape_default()
            ));
        }
        Ok(())
    }
}

/// User configuration file for built-in tab customization and custom tabs (`tabs.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabConfigFile {
    #[serde(default = "default_tab_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide_builtins: Vec<TabBaseView>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub builtin_positions: BTreeMap<String, usize>,
    #[serde(default)]
    pub tabs: Vec<TabSpec>,
}

const fn default_tab_version() -> u32 {
    TAB_CONFIG_VERSION
}

impl Default for TabConfigFile {
    fn default() -> Self {
        Self {
            version: TAB_CONFIG_VERSION,
            hide_builtins: Vec::new(),
            builtin_positions: BTreeMap::new(),
            tabs: Vec::new(),
        }
    }
}

impl TabConfigFile {
    /// Adds or replaces a custom tab by `id`.
    pub fn upsert(&mut self, spec: TabSpec) -> Result<(), String> {
        spec.validate()?;
        if let Some(c) = spec.shortcut
            && let Some(other) = self
                .tabs
                .iter()
                .find(|t| t.id != spec.id && t.shortcut == Some(c))
        {
            return Err(format!(
                "shortcut '{c}' is already used by tab '{}'",
                other.id
            ));
        }
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.id == spec.id) {
            *existing = spec;
        } else {
            self.tabs.push(spec);
        }
        Ok(())
    }

    /// Removes a custom tab by `id`, returning whether it existed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.tabs.len();
        self.tabs.retain(|t| t.id != id);
        self.tabs.len() != before
    }

    /// Validates all contained custom tabs (structure and queries) and checks for duplicate
    /// tab ids and shortcuts: what every save and import must pass.
    pub fn validate(&self) -> Result<(), String> {
        self.validate_structure()?;
        self.tabs.iter().try_for_each(TabSpec::validate_queries)
    }

    /// Every tab's query problems, one message each (empty when all are fine).
    #[must_use]
    pub fn query_problems(&self) -> Vec<String> {
        self.tabs
            .iter()
            .filter_map(|t| t.validate_queries().err())
            .collect()
    }

    /// [`TabSpec::validate_structure`] for every tab plus duplicate ids and shortcuts: what a
    /// file must pass to be loaded. See [`Self::query_problems`] for the rest.
    pub fn validate_structure(&self) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        let mut shortcuts = std::collections::HashMap::new();
        for tab in &self.tabs {
            tab.validate_structure()?;
            if !seen.insert(tab.id.as_str()) {
                return Err(format!("duplicate tab id '{}'", tab.id));
            }
            if let Some(c) = tab.shortcut
                && let Some(first) = shortcuts.insert(c, tab.id.as_str())
            {
                return Err(format!(
                    "shortcut '{c}' is used by both '{first}' and '{}'",
                    tab.id
                ));
            }
        }
        Ok(())
    }
}

/// Result of parsing copied/shared workflow text (`TabConfigFile` JSON, `TabSpec` JSON, or `vett://...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowImport {
    Config(TabConfigFile),
    Tab(TabSpec),
}

/// Parses pasted/shared workflow text (full [`TabConfigFile`] JSON, single [`TabSpec`] JSON,
/// or a `vett://...` deep link).
pub fn parse_workflow_import(raw: &str) -> Result<WorkflowImport, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("workflow payload is empty".into());
    }
    if trimmed.len() > MAX_IMPORT_BYTES {
        return Err(format!(
            "workflow payload is larger than {} KiB",
            MAX_IMPORT_BYTES / 1024
        ));
    }
    if trimmed.starts_with("vett://") {
        return match DeepLink::parse(trimmed)? {
            DeepLink::Workflow { config } => Ok(WorkflowImport::Config(*config)),
            DeepLink::FlowSpec { spec } => Ok(WorkflowImport::Tab(*spec)),
            DeepLink::View {
                view,
                query,
                projects,
            } => Ok(WorkflowImport::Tab(TabSpec {
                id: format!("view-{}", view.as_str()),
                title: view.title().to_string(),
                position: None,
                base_view: view,
                projects,
                query: query.unwrap_or_default(),
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            })),
            DeepLink::FlowFile { .. } => Err(
                "file links can't be pasted; use `vett tab import <file>`".into(),
            ),
            _ => Err(
                "expected a vett://workflow?json=..., vett://flow?json=..., or vett://view/... link"
                    .into(),
            ),
        };
    }
    let val: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid workflow JSON: {e}"))?;
    let Some(obj) = val.as_object() else {
        return Err("workflow JSON must be an object".into());
    };
    if obj.contains_key("id") && obj.contains_key("base_view") {
        let spec: TabSpec =
            serde_json::from_value(val).map_err(|e| format!("invalid tab spec JSON: {e}"))?;
        spec.validate()?;
        return Ok(WorkflowImport::Tab(spec));
    }
    if obj.contains_key("tabs")
        || obj.contains_key("hide_builtins")
        || obj.contains_key("builtin_positions")
        || obj.contains_key("version")
    {
        let cfg: TabConfigFile =
            serde_json::from_value(val).map_err(|e| format!("invalid workflow JSON: {e}"))?;
        cfg.validate()?;
        return Ok(WorkflowImport::Config(cfg));
    }
    Err("JSON must be a vett workflow (`{\"tabs\": [...]}`) or a tab spec (`{\"id\", \"base_view\", ...}`)".into())
}

/// Parsed `vett://...` deep link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeepLink {
    Tab {
        id: String,
    },
    View {
        view: TabBaseView,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        projects: Vec<String>,
    },
    FlowFile {
        path: String,
    },
    FlowSpec {
        spec: Box<TabSpec>,
    },
    Workflow {
        config: Box<TabConfigFile>,
    },
    Pr {
        repo: String,
        number: u64,
    },
    Worktree {
        path: String,
    },
}

fn parse_qs(qs: &str) -> Vec<(String, String)> {
    qs.split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (
                percent_decode_str(k).decode_utf8_lossy().into_owned(),
                percent_decode_str(&v.replace('+', " "))
                    .decode_utf8_lossy()
                    .into_owned(),
            ),
            None => (
                percent_decode_str(pair).decode_utf8_lossy().into_owned(),
                String::new(),
            ),
        })
        .collect()
}

impl DeepLink {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("vett://")
            .ok_or_else(|| format!("expected a vett:// URI, got '{trimmed}'"))?;
        let (path_part, query_part) = match rest.split_once('?') {
            Some((p, q)) => (p.trim_end_matches('/'), Some(q)),
            None => (rest.trim_end_matches('/'), None),
        };
        let params = query_part.map(parse_qs).unwrap_or_default();
        let param = |name: &str| -> Option<String> {
            params
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        let decode = |s: &str| percent_decode_str(s).decode_utf8_lossy().into_owned();
        let mut segs = path_part.split('/').filter(|s| !s.is_empty()).map(decode);
        let head = segs.next().ok_or_else(|| {
            "deep link missing target (expected tab, view, flow, pr, or worktree)".to_string()
        })?;
        match head.as_str() {
            "tab" => {
                let id = segs
                    .next()
                    .ok_or_else(|| "vett://tab/<id> is missing the tab id".to_string())?;
                Ok(Self::Tab { id })
            }
            "view" => {
                let v = segs
                    .next()
                    .ok_or_else(|| "vett://view/<name> is missing the view name".to_string())?;
                let view = TabBaseView::from_str(&v)?;
                let query = param("query").filter(|s| !s.is_empty());
                let projects = param("projects")
                    .map(|p| {
                        p.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(Self::View {
                    view,
                    query,
                    projects,
                })
            }
            "flow" => {
                if let Some(json) = param("json").filter(|s| !s.is_empty()) {
                    let spec: TabSpec = serde_json::from_str(&json)
                        .map_err(|e| format!("invalid inline flow JSON: {e}"))?;
                    spec.validate()?;
                    return Ok(Self::FlowSpec {
                        spec: Box::new(spec),
                    });
                }
                if let Some(file) = param("file").filter(|s| !s.is_empty()) {
                    return Ok(Self::FlowFile { path: file });
                }
                Err("vett://flow requires ?file=<path> or ?json=<spec>".into())
            }
            "workflow" => {
                if let Some(json) = param("json").filter(|s| !s.is_empty()) {
                    let config: TabConfigFile = serde_json::from_str(&json)
                        .map_err(|e| format!("invalid inline workflow JSON: {e}"))?;
                    config.validate()?;
                    return Ok(Self::Workflow {
                        config: Box::new(config),
                    });
                }
                Err("vett://workflow requires ?json=<workflow>".into())
            }
            "pr" => {
                let parts: Vec<String> = segs.collect();
                let [owner, name, num_str] = parts.as_slice() else {
                    return Err(
                        "vett://pr/<owner>/<repo>/<number> requires owner, repo and PR number"
                            .into(),
                    );
                };
                let number = num_str
                    .parse::<u64>()
                    .map_err(|_| format!("invalid PR number '{num_str}'"))?;
                Ok(Self::Pr {
                    repo: format!("{owner}/{name}"),
                    number,
                })
            }
            "worktree" => {
                let path = param("path")
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "vett://worktree requires ?path=<worktree-path>".to_string())?;
                Ok(Self::Worktree { path })
            }
            other => Err(format!("unknown deep link target '{other}'")),
        }
    }

    #[must_use]
    pub fn to_uri(&self) -> String {
        match self {
            Self::Tab { id } => format!("vett://tab/{}", utf8_percent_encode(id, SEGMENT_ENCODE)),
            Self::View {
                view,
                query,
                projects,
            } => {
                let mut qs = Vec::new();
                if let Some(q) = query.as_deref().filter(|s| !s.is_empty()) {
                    qs.push(format!("query={}", utf8_percent_encode(q, QUERY_ENCODE)));
                }
                if !projects.is_empty() {
                    qs.push(format!(
                        "projects={}",
                        utf8_percent_encode(&projects.join(","), QUERY_ENCODE)
                    ));
                }
                if qs.is_empty() {
                    format!("vett://view/{}", view.as_str())
                } else {
                    format!("vett://view/{}?{}", view.as_str(), qs.join("&"))
                }
            }
            Self::FlowFile { path } => format!(
                "vett://flow?file={}",
                utf8_percent_encode(path, QUERY_ENCODE)
            ),
            Self::FlowSpec { spec } => {
                let json = serde_json::to_string(spec).unwrap_or_default();
                format!(
                    "vett://flow?json={}",
                    utf8_percent_encode(&json, QUERY_ENCODE)
                )
            }
            Self::Workflow { config } => {
                let json = serde_json::to_string(config).unwrap_or_default();
                format!(
                    "vett://workflow?json={}",
                    utf8_percent_encode(&json, QUERY_ENCODE)
                )
            }
            Self::Pr { repo, number } => {
                let repo = repo
                    .split('/')
                    .map(|p| utf8_percent_encode(p, SEGMENT_ENCODE).to_string())
                    .collect::<Vec<_>>()
                    .join("/");
                format!("vett://pr/{repo}/{number}")
            }
            Self::Worktree { path } => format!(
                "vett://worktree?path={}",
                utf8_percent_encode(path, QUERY_ENCODE)
            ),
        }
    }
}

/// Declarative script for Flutter-style automated UI/flow verification (`--script`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptSpec {
    #[serde(default = "default_script_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Global deadline for the whole script, in milliseconds.
    #[serde(default = "default_script_timeout_ms")]
    pub timeout_ms: u64,
    pub steps: Vec<ScriptStep>,
}

/// Default whole-script deadline (two minutes).
pub const DEFAULT_SCRIPT_TIMEOUT_MS: u64 = 120_000;

const fn default_script_timeout_ms() -> u64 {
    DEFAULT_SCRIPT_TIMEOUT_MS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepOutcome {
    pub index: usize,
    pub step: String,
    pub ok: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptReport {
    pub name: Option<String>,
    pub passed: bool,
    pub outcomes: Vec<StepOutcome>,
    pub failure_bundle: Option<String>,
}

const fn default_script_version() -> u32 {
    SCRIPT_VERSION
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ScriptStep {
    OpenTab {
        target: String,
    },
    OpenView {
        view: TabBaseView,
    },
    OpenDeepLink {
        uri: String,
    },
    SetQuery {
        query: String,
    },
    FocusProjects {
        projects: Vec<String>,
    },
    SelectRow {
        index: usize,
    },
    PressKey {
        key: String,
    },
    WaitLoaded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource: Option<String>,
        #[serde(default = "default_wait_ms")]
        timeout_ms: u64,
    },
    AssertView {
        view: TabBaseView,
    },
    AssertTab {
        target: String,
    },
    AssertCount {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exact: Option<usize>,
    },
    AssertText {
        contains: String,
    },
    AssertNoErrors,
    CaptureTrace {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        out: Option<String>,
    },
}

const fn default_wait_ms() -> u64 {
    3000
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ItemStateDto, PullRequestDto, ReviewStatusDto};

    fn sample_pr(mergeable: &str, review: &str, threads: u32) -> PullRequestDto {
        PullRequestDto {
            repo: "dhruv8sh/vett-rs".into(),
            number: 42,
            title: "Fix things".into(),
            author: "alice".into(),
            state: ItemStateDto::Open,
            draft: false,
            url: "https://github.com/dhruv8sh/vett-rs/pull/42".into(),
            head_ref: "fix/things".into(),
            base_ref: "main".into(),
            milestone: None,
            labels: vec!["bug".into()],
            updated_at: "2026-12-17T00:00:00Z".into(),
            board_status: None,
            review_status: Some(ReviewStatusDto {
                status: review.into(),
                comments: 0,
                changes_requested_by: Vec::new(),
                approved_by: Vec::new(),
                pending_from: Vec::new(),
            }),
            mergeable: mergeable.into(),
            ci_status: None,
            unresolved_threads: Some(threads),
        }
    }

    #[test]
    fn tab_rules_match_in_order() {
        let tab = TabSpec {
            id: "pr-prep".into(),
            title: "PR Prep".into(),
            position: Some(2),
            base_view: TabBaseView::Prs,
            projects: Vec::new(),
            query: "is:ready".into(),
            rules: vec![
                FlowRule {
                    name: "Conflicts".into(),
                    query: "is:conflicting".into(),
                    action: Some(FlowAction::Launch),
                    prompt: Some("Resolve merge conflicts".into()),
                },
                FlowRule {
                    name: "Requested changes".into(),
                    query: "review:changes_requested".into(),
                    action: Some(FlowAction::Launch),
                    prompt: Some("Address requested changes".into()),
                },
                FlowRule {
                    name: "Approved suggestions".into(),
                    query: "review:approved threads:>0".into(),
                    action: Some(FlowAction::Launch),
                    prompt: Some("Fix suggested review comments".into()),
                },
            ],
            shortcut: None,
            hidden: false,
        };

        let conflict = sample_pr("conflicting", "changes_requested", 2);
        let m1 = tab.match_row(&conflict).unwrap();
        assert_eq!(m1.rule_name.as_deref(), Some("Conflicts"));

        let req = sample_pr("mergeable", "changes_requested", 0);
        let m2 = tab.match_row(&req).unwrap();
        assert_eq!(m2.rule_name.as_deref(), Some("Requested changes"));

        let approved_threads = sample_pr("mergeable", "approved", 3);
        let m3 = tab.match_row(&approved_threads).unwrap();
        assert_eq!(m3.rule_name.as_deref(), Some("Approved suggestions"));

        let clean_approved = sample_pr("mergeable", "approved", 0);
        assert!(tab.match_row(&clean_approved).is_none());
    }

    #[test]
    fn deep_links_round_trip() {
        let links = [
            DeepLink::Tab {
                id: "pr-prep".into(),
            },
            DeepLink::View {
                view: TabBaseView::Prs,
                query: Some("is:conflicting OR review:changes_requested".into()),
                projects: vec!["vett-rs".into()],
            },
            DeepLink::FlowFile {
                path: "/tmp/pr prep.json".into(),
            },
            DeepLink::Pr {
                repo: "dhruv8sh/vett-rs".into(),
                number: 162,
            },
            DeepLink::Worktree {
                path: "/Users/me/wt".into(),
            },
        ];
        for link in links {
            let uri = link.to_uri();
            let parsed = DeepLink::parse(&uri).expect(&uri);
            assert_eq!(parsed, link);
        }
    }

    #[test]
    fn deep_links_round_trip_percent_and_question_marks() {
        let spec = TabSpec {
            id: "pct".into(),
            title: "100% done?".into(),
            position: None,
            base_view: TabBaseView::Prs,
            projects: vec![],
            query: "title:\"50%\" OR title:why? sort:updated".into(),
            rules: vec![],
            shortcut: None,
            hidden: false,
        };
        let link = DeepLink::FlowSpec {
            spec: Box::new(spec),
        };
        assert_eq!(DeepLink::parse(&link.to_uri()).unwrap(), link);
        let view = DeepLink::View {
            view: TabBaseView::Prs,
            query: Some("100%25 ?x=1&y".into()),
            projects: vec![],
        };
        assert_eq!(DeepLink::parse(&view.to_uri()).unwrap(), view);
    }

    #[test]
    fn deep_link_path_segments_decode_and_pr_requires_owner() {
        assert_eq!(
            DeepLink::parse("vett://tab/a%2Db").unwrap(),
            DeepLink::Tab { id: "a-b".into() }
        );
        assert_eq!(
            DeepLink::parse("vett://view/p%72s").unwrap(),
            DeepLink::View {
                view: TabBaseView::Prs,
                query: None,
                projects: vec![]
            }
        );
        assert_eq!(
            DeepLink::parse("vett://pr/own%2Dr/repo/7").unwrap(),
            DeepLink::Pr {
                repo: "own-r/repo".into(),
                number: 7
            }
        );
        assert!(DeepLink::parse("vett://pr/repo/7").is_err());
        assert!(DeepLink::parse("vett://pr/a/b/c/7").is_err());
    }

    #[test]
    fn file_links_cannot_be_imported_and_payload_is_capped() {
        let err = parse_workflow_import("vett://flow?file=%2Ftmp%2Fx.json").unwrap_err();
        assert!(err.contains("vett tab import"), "{err}");
        let big = format!("{{\"x\": \"{}\"}}", "a".repeat(MAX_IMPORT_BYTES));
        assert!(parse_workflow_import(&big).unwrap_err().contains("larger"));
    }

    fn spec(id: &str) -> TabSpec {
        TabSpec {
            id: id.into(),
            title: "T".into(),
            position: None,
            base_view: TabBaseView::Prs,
            projects: vec![],
            query: String::new(),
            rules: vec![],
            shortcut: None,
            hidden: false,
        }
    }

    #[test]
    fn validation_rejects_bad_ids_shortcuts_and_oversized_fields() {
        assert!(spec(" a").validate().is_err());
        let mut s = spec("a");
        s.shortcut = Some('q');
        assert!(s.validate().is_err());
        s.shortcut = Some('z');
        assert!(s.validate().is_ok());
        s.title = "x".repeat(81);
        assert!(s.validate().is_err());
        let mut s = spec("a");
        s.query = "x".repeat(1001);
        assert!(s.validate().is_err());
        let mut s = spec("a");
        s.rules = (0..33)
            .map(|i| FlowRule {
                name: format!("r{i}"),
                query: String::new(),
                action: None,
                prompt: None,
            })
            .collect();
        assert!(s.validate().is_err());

        let (mut a, mut b) = (spec("a"), spec("b"));
        a.shortcut = Some('z');
        b.shortcut = Some('z');
        let cfg = TabConfigFile {
            tabs: vec![a.clone(), b.clone()],
            ..TabConfigFile::default()
        };
        assert!(cfg.validate().unwrap_err().contains("shortcut"));
        let mut cfg = TabConfigFile::default();
        cfg.upsert(a).unwrap();
        assert!(cfg.upsert(b).is_err());
    }

    #[test]
    fn parse_workflow_import_handles_config_tab_and_links() {
        let mut cfg = TabConfigFile::default();
        cfg.upsert(TabSpec {
            id: "pr-prep".into(),
            title: "PR Prep".into(),
            position: Some(3),
            base_view: TabBaseView::Prs,
            projects: vec![],
            query: "is:conflicting OR review:changes_requested".into(),
            rules: vec![],
            shortcut: None,
            hidden: false,
        })
        .unwrap();

        let cfg_json = serde_json::to_string(&cfg).unwrap();
        assert_eq!(
            parse_workflow_import(&cfg_json).unwrap(),
            WorkflowImport::Config(cfg.clone())
        );

        let wf_uri = DeepLink::Workflow {
            config: Box::new(cfg.clone()),
        }
        .to_uri();
        assert_eq!(
            parse_workflow_import(&wf_uri).unwrap(),
            WorkflowImport::Config(cfg.clone())
        );

        let tab_json = serde_json::to_string(&cfg.tabs[0]).unwrap();
        assert_eq!(
            parse_workflow_import(&tab_json).unwrap(),
            WorkflowImport::Tab(cfg.tabs[0].clone())
        );

        assert!(parse_workflow_import("{\"unrelated\": 1}").is_err());
    }
}
