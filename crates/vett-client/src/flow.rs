//! Custom tab persistence and headless flow evaluation via [`Client`].

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use vett_api::flow::{
    FlowAction, MAX_IMPORT_BYTES, MatchedRule, TabBaseView, TabConfigFile, TabSpec, WorkflowImport,
    parse_workflow_import,
};
use vett_api::query::{Query, Row};
use vett_api::{
    BuildDto, BuildListParams, CreateTaskReq, ForgeMetaParams, ListDto, ListParams, ProjectDto,
    PruneReq, PullRequestDto, ReviewDto, ReviewListParams, ScopeParam, ScopeParams, StateParam,
    TaskDto, WorktreeRowDto, routes,
};

use crate::{Client, ClientError};

/// Loads `tabs.json` if it exists; returns an empty [`TabConfigFile`] when missing.
///
/// A file that parses but fails [`TabConfigFile::validate_structure`] is an error naming
/// the path. Query problems do not block loading (see [`TabConfigFile::query_problems`]):
/// the tab still shows, its broken clause just matches nothing, and saving requires a fix.
pub fn load_tab_config(path: &Path) -> Result<TabConfigFile, String> {
    match fs::read(path) {
        Ok(bytes) => {
            let cfg: TabConfigFile = serde_json::from_slice(&bytes)
                .map_err(|e| format!("invalid {}: {e}", path.display()))?;
            cfg.validate_structure()
                .map_err(|e| format!("invalid {}: {e}", path.display()))?;
            Ok(cfg)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TabConfigFile::default()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Writes `bytes` to `path` via a unique temp file in the same directory, fsync, then rename.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("cannot create temp file in {}: {e}", parent.display()))?;
    tmp.write_all(bytes)
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    tmp.persist(path)
        .map_err(|e| format!("cannot replace {}: {}", path.display(), e.error))?;
    Ok(())
}

/// Atomically persists `tabs.json`.
pub fn save_tab_config(path: &Path, config: &TabConfigFile) -> Result<(), String> {
    let bytes =
        serde_json::to_vec_pretty(config).map_err(|e| format!("cannot encode tab config: {e}"))?;
    write_atomic(path, &bytes)
}

/// Pretty JSON for `config`, as used for previews and copy/export.
#[must_use]
pub fn workflow_json(config: &TabConfigFile) -> String {
    serde_json::to_string_pretty(config).unwrap_or_default()
}

/// Reads saved workflow `<name>` as pretty JSON text.
pub fn load_workflow_json(dir: &Path, name: &str) -> Result<String, String> {
    load_workflow(dir, name).map(|cfg| workflow_json(&cfg))
}

/// Validates and saves `config` to `tabs_path`; when the active workflow profile in `wf_dir`
/// exists on disk, the same config is written there too (profile first, so a profile failure
/// leaves `tabs.json` untouched). Returns that profile's name.
///
/// `expected_active` is the active profile the caller believes is in effect; when the on-disk
/// `.active` marker differs (another process switched), nothing is written.
pub fn save_tabs_write_through(
    tabs_path: &Path,
    wf_dir: &Path,
    config: &TabConfigFile,
    expected_active: Option<&str>,
) -> Result<Option<String>, String> {
    config.validate()?;
    let on_disk = active_workflow(wf_dir);
    if on_disk.as_deref() != expected_active {
        return Err(match on_disk {
            Some(now) => format!(
                "active workflow changed outside this window (now `{now}`); reopen to reload"
            ),
            None => "active workflow changed outside this window (now none); reopen to reload"
                .to_string(),
        });
    }
    let mut written = None;
    if let Some(name) = on_disk {
        let profile = workflow_file(wf_dir, &name)?;
        if profile.is_file() {
            save_tab_config(&profile, config)?;
            written = Some(name);
        }
    }
    save_tab_config(tabs_path, config)?;
    Ok(written)
}

/// Loads `tabs.json`; when it is unreadable as a config, renames it to
/// `tabs.json.invalid-<unix_ts>` and returns the default config plus a warning naming both
/// paths. A missing file yields the default with no warning. If the rename fails the default
/// is still returned, with a warning saying the bad file was left in place.
#[must_use]
pub fn load_tab_config_or_quarantine(path: &Path) -> (TabConfigFile, Option<String>) {
    let err = match load_tab_config(path) {
        Ok(cfg) => {
            // Loaded, but a query has a mistake: keep the file, say what to fix.
            let problems = cfg.query_problems();
            let warning = (!problems.is_empty()).then(|| {
                format!(
                    "{}: {} (fix it in Settings › Workflows; until then that clause matches nothing)",
                    path.display(),
                    problems.join("; ")
                )
            });
            return (cfg, warning);
        }
        Err(e) => e,
    };
    if !path.exists() {
        return (TabConfigFile::default(), Some(err));
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".invalid-{ts}"));
    let dest = path.with_file_name(name);
    let warning = match fs::rename(path, &dest) {
        Ok(()) => format!(
            "{err}; moved to {} and started with default tabs",
            dest.display()
        ),
        Err(e) => format!(
            "{err}; could not move it aside ({e}); started with default tabs, the bad file was left in place"
        ),
    };
    (TabConfigFile::default(), Some(warning))
}

/// True when `config` holds custom tabs that neither an active workflow nor any saved profile
/// captures (so switching away would lose them).
#[must_use]
pub fn has_unsaved_tabs(config: &TabConfigFile, wf_dir: &Path, active: Option<&str>) -> bool {
    if active.is_some() || config.tabs.is_empty() {
        return false;
    }
    !list_workflows(wf_dir)
        .unwrap_or_default()
        .iter()
        .any(|n| load_workflow(wf_dir, n).is_ok_and(|saved| &saved == config))
}

/// Loads one shareable [`TabSpec`] JSON file.
pub fn load_tab_spec(path: &Path) -> Result<TabSpec, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let spec: TabSpec = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid flow JSON {}: {e}", path.display()))?;
    spec.validate()?;
    Ok(spec)
}

/// Validates and normalizes a named workflow profile name (`a-z`, `0-9`, `-`, `_`).
pub fn sanitize_workflow_name(raw: &str) -> Result<String, String> {
    let slug: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if slug.is_empty() {
        return Err("workflow name cannot be empty".into());
    }
    Ok(slug)
}

fn workflow_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let safe = sanitize_workflow_name(name)?;
    Ok(dir.join(format!("{safe}.json")))
}

/// Lists saved workflow profile names in `dir` (alphabetically).
pub fn list_workflows(dir: &Path) -> Result<Vec<String>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read workflow entry: {e}"))?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("json")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && sanitize_workflow_name(stem).is_ok_and(|canon| canon == stem)
        {
            names.push(stem.to_string());
        }
    }
    names.sort();
    Ok(names)
}

/// Saves `config` under `<dir>/<name>.json`.
pub fn save_workflow(dir: &Path, name: &str, config: &TabConfigFile) -> Result<PathBuf, String> {
    config.validate()?;
    let path = workflow_file(dir, name)?;
    save_tab_config(&path, config)?;
    Ok(path)
}

/// Loads saved workflow `<name>` from `dir`.
pub fn load_workflow(dir: &Path, name: &str) -> Result<TabConfigFile, String> {
    let path = workflow_file(dir, name)?;
    if !path.is_file() {
        return Err(format!("workflow '{name}' not found"));
    }
    load_tab_config(&path)
}

/// Deletes saved workflow `<name>` from `dir`, returning whether it existed.
pub fn delete_workflow(dir: &Path, name: &str) -> Result<bool, String> {
    let path = workflow_file(dir, name)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot delete {}: {e}", path.display())),
    }
}

/// Reads the active workflow profile name stored in `<dir>/.active`, if any.
pub fn active_workflow(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join(".active"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Persists (or clears) the active workflow profile name in `<dir>/.active`.
pub fn set_active_workflow(dir: &Path, name: Option<&str>) -> Result<(), String> {
    let marker = dir.join(".active");
    match name {
        Some(n) => {
            let safe = sanitize_workflow_name(n)?;
            write_atomic(&marker, safe.as_bytes())?;
        }
        None => match fs::remove_file(&marker) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot remove {}: {e}", marker.display())),
        },
    }
    Ok(())
}

/// Parses a file path (if it exists), raw JSON, or a `vett://...` URI into a [`WorkflowImport`].
pub fn load_workflow_import(source: &str) -> Result<WorkflowImport, String> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err("workflow source is empty".into());
    }
    if trimmed.len() > MAX_IMPORT_BYTES {
        return Err(too_large());
    }
    if !trimmed.starts_with('{') && !trimmed.starts_with("vett://") {
        let path = Path::new(trimmed);
        if path.is_file() {
            let len = fs::metadata(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?
                .len();
            if len > MAX_IMPORT_BYTES as u64 {
                return Err(too_large());
            }
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            return parse_workflow_import(&raw);
        }
        if trimmed.contains(['/', '\\'])
            || path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            return Err(format!("file not found: {trimmed}"));
        }
    }
    parse_workflow_import(trimmed)
}

fn too_large() -> String {
    format!(
        "workflow source is larger than {} KiB",
        MAX_IMPORT_BYTES / 1024
    )
}

/// Applies an imported workflow config or single tab into `target`, replacing on full import
/// unless `merge` is set. Returns a short human summary.
pub fn apply_workflow_import(
    target: &mut TabConfigFile,
    import: WorkflowImport,
    merge: bool,
) -> Result<String, String> {
    match import {
        WorkflowImport::Config(cfg) => {
            cfg.validate()?;
            let count = cfg.tabs.len();
            if merge {
                for tab in cfg.tabs {
                    target.upsert(tab)?;
                }
                for view in cfg.hide_builtins {
                    if !target.hide_builtins.contains(&view) {
                        target.hide_builtins.push(view);
                    }
                }
                for (k, v) in cfg.builtin_positions {
                    target.builtin_positions.insert(k, v);
                }
                Ok(format!("merged {count} tab(s) into workflow"))
            } else {
                *target = cfg;
                Ok(format!("imported workflow ({count} custom tab(s))"))
            }
        }
        WorkflowImport::Tab(spec) => {
            let id = spec.id.clone();
            target.upsert(spec)?;
            Ok(format!("imported custom tab '{id}'"))
        }
    }
}

/// A typed row matched by [`TabSpec`], for Rust SDK callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedFlowMatch<T> {
    pub row: T,
    pub matched: MatchedRule,
}

/// One row matched by [`Client::evaluate_tab`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowMatch {
    pub title: String,
    pub subtitle: String,
    pub key: String,
    pub matched: MatchedRule,
    pub raw: Value,
}

/// Outcome of executing a [`TabSpec`]'s matched [`FlowAction`]s via [`Client::execute_tab`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowExecOutcome {
    pub key: String,
    pub action: FlowAction,
    pub rule_name: Option<String>,
    pub dry_run: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowExecReport {
    pub tab_id: String,
    pub dry_run: bool,
    pub matched_count: usize,
    pub outcomes: Vec<FlowExecOutcome>,
    /// The tab's base view has no executable actions (only worktrees and PRs do).
    #[serde(default)]
    pub unsupported: bool,
}

/// Summary of running a [`TabSpec`] headlessly against live daemon data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowEvalReport {
    pub tab_id: String,
    pub tab_title: String,
    pub base_view: TabBaseView,
    pub total_fetched: usize,
    pub matches: Vec<FlowMatch>,
}

fn scope_matches(tab: &TabSpec, candidate: &str) -> bool {
    if tab.projects.is_empty() {
        return true;
    }
    let short = candidate.rsplit('/').next().unwrap_or(candidate);
    tab.projects
        .iter()
        .any(|p| p.eq_ignore_ascii_case(candidate) || p.eq_ignore_ascii_case(short))
}

fn match_typed_rows<T>(
    tab: &TabSpec,
    rows: Vec<T>,
    project_of: impl Fn(&T) -> &str,
) -> Vec<TypedFlowMatch<T>>
where
    T: Row,
{
    let parsed_query = Query::parse(&tab.query);
    let mut kept: Vec<TypedFlowMatch<T>> = rows
        .into_iter()
        .filter(|r| scope_matches(tab, project_of(r)))
        .filter_map(|row| {
            tab.match_row(&row)
                .map(|matched| TypedFlowMatch { row, matched })
        })
        .collect();
    if parsed_query.sort.is_some() {
        // Same ordering the TUI and GUI use (`Query::apply`).
        kept.sort_by(|a, b| {
            parsed_query
                .sort_cmp(&a.row, &b.row)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    kept
}

fn eval_rows<T, F>(
    tab: &TabSpec,
    rows: Vec<T>,
    project_of: impl Fn(&T) -> &str,
    describe: F,
) -> FlowEvalReport
where
    T: Row + Serialize,
    F: Fn(&T) -> (String, String, String),
{
    let total_fetched = rows.len();
    let kept = match_typed_rows(tab, rows, project_of);

    let matches = kept
        .into_iter()
        .map(|m| {
            let (key, title, subtitle) = describe(&m.row);
            let raw = serde_json::to_value(&m.row).unwrap_or(Value::Null);
            FlowMatch {
                title,
                subtitle,
                key,
                matched: m.matched,
                raw,
            }
        })
        .collect();

    FlowEvalReport {
        tab_id: tab.id.clone(),
        tab_title: tab.title.clone(),
        base_view: tab.base_view,
        total_fetched,
        matches,
    }
}

impl Client {
    /// Evaluates a PR [`TabSpec`] and returns typed [`PullRequestDto`] matches for Rust scripts.
    pub async fn match_prs(
        &self,
        tab: &TabSpec,
    ) -> Result<Vec<TypedFlowMatch<PullRequestDto>>, ClientError> {
        let projects_csv = (!tab.projects.is_empty()).then(|| tab.projects.join(","));
        let list: ListDto<PullRequestDto> = self
            .get_query(
                routes::FORGE_PRS,
                &ListParams {
                    scope: ScopeParam::All,
                    cwd: None,
                    state: StateParam::Open,
                    mine: true,
                    limit: 200,
                    offset: 0,
                    projects: projects_csv,
                },
            )
            .await?;
        Ok(match_typed_rows(tab, list.items, |p: &PullRequestDto| {
            &p.repo
        }))
    }

    /// Evaluates a Worktrees [`TabSpec`] and returns typed [`WorktreeRowDto`] matches.
    pub async fn match_worktrees(
        &self,
        tab: &TabSpec,
    ) -> Result<Vec<TypedFlowMatch<WorktreeRowDto>>, ClientError> {
        let map = self.worktree_map(&ScopeParams::default()).await?;
        Ok(match_typed_rows(tab, map.items, |w: &WorktreeRowDto| {
            &w.project
        }))
    }

    /// Evaluates a Tasks [`TabSpec`] and returns typed [`TaskDto`] matches.
    pub async fn match_tasks(
        &self,
        tab: &TabSpec,
    ) -> Result<Vec<TypedFlowMatch<TaskDto>>, ClientError> {
        let single = (tab.projects.len() == 1).then(|| tab.projects[0].as_str());
        let items = self.tasks(single).await?;
        Ok(match_typed_rows(tab, items, |t: &TaskDto| &t.project))
    }

    /// Evaluates `tab` and executes safe declarative [`FlowAction`]s in Rust (`dry_run` previews
    /// without mutating daemon state).
    pub async fn execute_tab(
        &self,
        tab: &TabSpec,
        session_projects: &[String],
        dry_run: bool,
    ) -> Result<FlowExecReport, ClientError> {
        let mut effective = tab.clone();
        if effective.projects.is_empty() && !session_projects.is_empty() {
            effective.projects = session_projects.to_vec();
        }
        match effective.base_view {
            TabBaseView::Worktrees => self.exec_worktrees(&effective, dry_run).await,
            TabBaseView::Prs => self.exec_prs(&effective, dry_run).await,
            TabBaseView::Dashboard
            | TabBaseView::Reviews
            | TabBaseView::Builds
            | TabBaseView::Tasks
            | TabBaseView::Milestones
            | TabBaseView::Settings
            | TabBaseView::Graph => {
                let matched_count = self.evaluate_tab(&effective, &[]).await?.matches.len();
                Ok(FlowExecReport {
                    tab_id: effective.id,
                    dry_run,
                    matched_count,
                    outcomes: Vec::new(),
                    unsupported: true,
                })
            }
        }
    }

    async fn exec_worktrees(
        &self,
        effective: &TabSpec,
        dry_run: bool,
    ) -> Result<FlowExecReport, ClientError> {
        let matches = self.match_worktrees(effective).await?;
        let matched_count = matches.len();
        let candidates: Vec<(String, FlowAction, Option<String>)> = matches
            .iter()
            .filter_map(|m| match m.matched.action {
                Some(action @ (FlowAction::RemoveWorktree | FlowAction::PruneWorktrees)) => {
                    Some((m.row.path.clone(), action, m.matched.rule_name.clone()))
                }
                _ => None,
            })
            .collect();
        let mut outcomes = Vec::new();
        if !candidates.is_empty() {
            // `suggested` limits removal to worktrees the daemon itself deems removable,
            // so an imported rule can never delete more than a normal prune would.
            let report = self
                .worktree_prune(&PruneReq {
                    dry_run,
                    suggested: true,
                    only: Some(candidates.iter().map(|(p, ..)| p.clone()).collect()),
                    ..PruneReq::default()
                })
                .await?;
            for (path, action, rule_name) in candidates {
                if !report.removed.contains(&path) {
                    continue;
                }
                outcomes.push(FlowExecOutcome {
                    key: path,
                    action,
                    rule_name,
                    dry_run,
                    detail: if dry_run {
                        "would remove worktree".into()
                    } else {
                        "removed worktree".into()
                    },
                });
            }
        }
        Ok(FlowExecReport {
            tab_id: effective.id.clone(),
            dry_run,
            matched_count,
            outcomes,
            unsupported: false,
        })
    }

    async fn exec_prs(
        &self,
        effective: &TabSpec,
        dry_run: bool,
    ) -> Result<FlowExecReport, ClientError> {
        let matches = self.match_prs(effective).await?;
        let matched_count = matches.len();
        let mut outcomes = Vec::new();
        for m in matches {
            if m.matched.action != Some(FlowAction::Launch) {
                continue;
            }
            let key = format!("{}#{}", m.row.repo, m.row.number);
            let detail = if dry_run {
                format!("would adopt PR #{} into task", m.row.number)
            } else {
                let task = self
                    .create_task(&CreateTaskReq {
                        name: String::new(),
                        project: Some(m.row.repo.clone()),
                        cwd: None,
                        kind: None,
                        base: None,
                        owned_paths: Vec::new(),
                        priority: None,
                        issue: None,
                        pr: None,
                        adopt_pr: Some(m.row.number),
                    })
                    .await?;
                format!("created/adopted task {}", task.slug)
            };
            outcomes.push(FlowExecOutcome {
                key,
                action: FlowAction::Launch,
                rule_name: m.matched.rule_name,
                dry_run,
                detail,
            });
        }
        Ok(FlowExecReport {
            tab_id: effective.id.clone(),
            dry_run,
            matched_count,
            outcomes,
            unsupported: false,
        })
    }

    /// Evaluates a [`TabSpec`] headlessly against live daemon data without launching a UI.
    pub async fn evaluate_tab(
        &self,
        tab: &TabSpec,
        session_projects: &[String],
    ) -> Result<FlowEvalReport, ClientError> {
        let mut effective = tab.clone();
        if effective.projects.is_empty() && !session_projects.is_empty() {
            effective.projects = session_projects.to_vec();
        }
        let projects_csv = (!effective.projects.is_empty()).then(|| effective.projects.join(","));
        let single_project = (effective.projects.len() == 1).then(|| effective.projects[0].clone());

        match effective.base_view {
            TabBaseView::Prs => self.eval_prs(&effective, projects_csv).await,
            TabBaseView::Worktrees => self.eval_worktrees(&effective).await,
            TabBaseView::Tasks => self.eval_tasks(&effective, single_project).await,
            TabBaseView::Builds => self.eval_builds(&effective, single_project).await,
            TabBaseView::Reviews => self.eval_reviews(&effective, projects_csv).await,
            TabBaseView::Dashboard => self.eval_projects(&effective).await,
            TabBaseView::Milestones => {
                let _ = self.milestones(&ForgeMetaParams::default()).await?;
                Ok(empty_report(&effective))
            }
            TabBaseView::Settings | TabBaseView::Graph => Ok(empty_report(&effective)),
        }
    }

    async fn eval_prs(
        &self,
        effective: &TabSpec,
        projects_csv: Option<String>,
    ) -> Result<FlowEvalReport, ClientError> {
        let list: ListDto<PullRequestDto> = self
            .get_query(
                routes::FORGE_PRS,
                &ListParams {
                    scope: ScopeParam::All,
                    cwd: None,
                    state: StateParam::Open,
                    mine: true,
                    limit: 200,
                    offset: 0,
                    projects: projects_csv,
                },
            )
            .await?;
        Ok(eval_rows(
            effective,
            list.items,
            |p: &PullRequestDto| &p.repo,
            |p| {
                (
                    format!("{}#{}", p.repo, p.number),
                    format!("#{} {}", p.number, p.title),
                    format!("{} ({})", p.repo, p.head_ref),
                )
            },
        ))
    }

    async fn eval_worktrees(&self, effective: &TabSpec) -> Result<FlowEvalReport, ClientError> {
        let map = self.worktree_map(&ScopeParams::default()).await?;
        Ok(eval_rows(
            effective,
            map.items,
            |w: &WorktreeRowDto| &w.project,
            |w| {
                (
                    w.path.clone(),
                    w.branch.clone().unwrap_or_else(|| w.path.clone()),
                    format!("{} [{}]", w.project, w.kind),
                )
            },
        ))
    }

    async fn eval_tasks(
        &self,
        effective: &TabSpec,
        single_project: Option<String>,
    ) -> Result<FlowEvalReport, ClientError> {
        let items = self.tasks(single_project.as_deref()).await?;
        Ok(eval_rows(
            effective,
            items,
            |t: &TaskDto| &t.project,
            |t| {
                (
                    t.slug.clone(),
                    t.name.clone(),
                    format!("{} ({})", t.project, t.status),
                )
            },
        ))
    }

    async fn eval_builds(
        &self,
        effective: &TabSpec,
        single_project: Option<String>,
    ) -> Result<FlowEvalReport, ClientError> {
        let items: Vec<BuildDto> = self
            .get_query(
                routes::BUILDS,
                &BuildListParams {
                    all: true,
                    limit: 100,
                    project: single_project,
                },
            )
            .await?;
        Ok(eval_rows(
            effective,
            items,
            |b: &BuildDto| b.project.as_deref().unwrap_or(""),
            |b| (b.short_id.clone(), b.command.clone(), b.state.clone()),
        ))
    }

    async fn eval_reviews(
        &self,
        effective: &TabSpec,
        projects_csv: Option<String>,
    ) -> Result<FlowEvalReport, ClientError> {
        let items: Vec<ReviewDto> = self
            .reviews(&ReviewListParams {
                state: None,
                limit: 100,
                offset: 0,
                project: None,
                projects: projects_csv,
            })
            .await?;
        Ok(eval_rows(
            effective,
            items,
            |r: &ReviewDto| &r.repo,
            |r| {
                (
                    r.short_id.clone(),
                    format!("#{} {}", r.number, r.title),
                    format!("{} [{}]", r.repo, r.state),
                )
            },
        ))
    }

    async fn eval_projects(&self, effective: &TabSpec) -> Result<FlowEvalReport, ClientError> {
        let items: Vec<ProjectDto> = self.get(routes::PROJECTS).await?;
        Ok(eval_rows(
            effective,
            items,
            |p: &ProjectDto| &p.name,
            |p| (p.id.clone(), p.name.clone(), p.repo.clone()),
        ))
    }
}

fn empty_report(tab: &TabSpec) -> FlowEvalReport {
    FlowEvalReport {
        tab_id: tab.id.clone(),
        tab_title: tab.title.clone(),
        base_view: tab.base_view,
        total_fetched: 0,
        matches: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_profiles_save_export_delete_import_and_switch() {
        let dir = tempfile::tempdir().unwrap();
        let tabs_file = dir.path().join("tabs.json");
        let workflows_dir = dir.path().join("workflows");

        let mut cfg = TabConfigFile::default();
        cfg.upsert(TabSpec {
            id: "pr-triage".into(),
            title: "PR Triage".into(),
            position: Some(3),
            base_view: TabBaseView::Prs,
            projects: vec!["acme/widget".into()],
            query: "is:conflicting OR review:changes_requested".into(),
            rules: Vec::new(),
            shortcut: None,
            hidden: false,
        })
        .unwrap();
        save_tab_config(&tabs_file, &cfg).unwrap();
        save_workflow(&workflows_dir, "Work Triage", &cfg).unwrap();
        set_active_workflow(&workflows_dir, Some("Work Triage")).unwrap();

        assert_eq!(list_workflows(&workflows_dir).unwrap(), vec!["work-triage"]);
        assert_eq!(
            active_workflow(&workflows_dir).as_deref(),
            Some("work-triage")
        );

        let exported = serde_json::to_string_pretty(&cfg).unwrap();
        cfg.remove("pr-triage");
        assert_eq!(cfg.tabs.len(), 0);

        let parsed = load_workflow_import(&exported).unwrap();
        apply_workflow_import(&mut cfg, parsed, false).unwrap();
        assert_eq!(cfg.tabs.len(), 1);
        assert_eq!(cfg.tabs[0].id, "pr-triage");

        let loaded = load_workflow(&workflows_dir, "work-triage").unwrap();
        assert_eq!(loaded, cfg);
        assert!(delete_workflow(&workflows_dir, "work-triage").unwrap());
    }

    fn spec(id: &str, shortcut: Option<char>) -> TabSpec {
        TabSpec {
            id: id.into(),
            title: id.into(),
            position: None,
            base_view: TabBaseView::Prs,
            projects: Vec::new(),
            query: String::new(),
            rules: Vec::new(),
            shortcut,
            hidden: false,
        }
    }

    #[test]
    fn write_through_updates_only_an_existing_active_profile() {
        let dir = tempfile::tempdir().unwrap();
        let tabs = dir.path().join("tabs.json");
        let wf = dir.path().join("wf");
        let mut cfg = TabConfigFile::default();
        cfg.upsert(spec("a", None)).unwrap();

        // No active profile.
        assert_eq!(
            save_tabs_write_through(&tabs, &wf, &cfg, None).unwrap(),
            None
        );
        // Active marker but no profile file.
        set_active_workflow(&wf, Some("Mine")).unwrap();
        assert_eq!(
            save_tabs_write_through(&tabs, &wf, &cfg, Some("mine")).unwrap(),
            None
        );
        assert_eq!(list_workflows(&wf).unwrap().len(), 0);

        save_workflow(&wf, "mine", &TabConfigFile::default()).unwrap();
        cfg.upsert(spec("b", Some('z'))).unwrap();
        assert_eq!(
            save_tabs_write_through(&tabs, &wf, &cfg, Some("mine"))
                .unwrap()
                .as_deref(),
            Some("mine")
        );
        assert_eq!(load_workflow(&wf, "mine").unwrap(), cfg);
        assert_eq!(load_tab_config(&tabs).unwrap(), cfg);
        assert!(workflow_json(&cfg).contains("\"id\": \"b\""));
        assert_eq!(
            load_workflow_json(&wf, "mine").unwrap(),
            workflow_json(&cfg)
        );

        let mut bad = cfg.clone();
        bad.tabs[0].shortcut = Some('q');
        assert!(save_tabs_write_through(&tabs, &wf, &bad, Some("mine")).is_err());
    }

    #[test]
    fn write_through_refuses_when_active_changed_on_disk_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let tabs = dir.path().join("tabs.json");
        let wf = dir.path().join("wf");
        let mut cfg = TabConfigFile::default();
        cfg.upsert(spec("a", None)).unwrap();
        save_workflow(&wf, "one", &TabConfigFile::default()).unwrap();
        save_workflow(&wf, "two", &TabConfigFile::default()).unwrap();
        set_active_workflow(&wf, Some("two")).unwrap();

        let err = save_tabs_write_through(&tabs, &wf, &cfg, Some("one")).unwrap_err();
        assert!(
            err.contains("changed outside this window (now `two`)"),
            "{err}"
        );
        assert!(!tabs.exists());
        assert_eq!(load_workflow(&wf, "two").unwrap(), TabConfigFile::default());
        assert!(save_tabs_write_through(&tabs, &wf, &cfg, None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn profile_failure_leaves_tabs_json_untouched() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let tabs = dir.path().join("tabs.json");
        let wf = dir.path().join("wf");
        let mut cfg = TabConfigFile::default();
        cfg.upsert(spec("a", None)).unwrap();
        save_workflow(&wf, "p", &TabConfigFile::default()).unwrap();
        set_active_workflow(&wf, Some("p")).unwrap();
        // A read-only workflows dir makes the profile write fail.
        fs::set_permissions(&wf, fs::Permissions::from_mode(0o555)).unwrap();
        let result = save_tabs_write_through(&tabs, &wf, &cfg, Some("p"));
        fs::set_permissions(&wf, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert!(!tabs.exists());
    }

    #[test]
    fn invalid_tabs_json_is_quarantined_not_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let tabs = dir.path().join("tabs.json");
        assert_eq!(
            load_tab_config_or_quarantine(&tabs),
            (TabConfigFile::default(), None)
        );
        fs::write(&tabs, "{ not json").unwrap();
        let (cfg, warning) = load_tab_config_or_quarantine(&tabs);
        assert_eq!(cfg, TabConfigFile::default());
        let warning = warning.unwrap();
        assert!(!tabs.exists());
        let moved: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("tabs.json.invalid-"))
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(fs::read_to_string(&moved[0]).unwrap(), "{ not json");
        assert!(warning.contains("tabs.json"));
        assert!(warning.contains(&moved[0].display().to_string()));
    }

    #[test]
    fn a_query_typo_loads_with_a_warning_but_blocks_saving() {
        let dir = tempfile::tempdir().unwrap();
        let tabs = dir.path().join("tabs.json");
        let text = r#"{"version":1,"tabs":[{"id":"t","title":"T","base_view":"prs",
            "query":"is:conflicting OR review:changes_requeste"}]}"#;
        fs::write(&tabs, text).unwrap();
        let (cfg, warning) = load_tab_config_or_quarantine(&tabs);
        assert_eq!(cfg.tabs.len(), 1, "the file is kept and loaded");
        assert!(tabs.exists(), "never quarantined for a query typo");
        let warning = warning.unwrap();
        assert!(
            warning.contains("did you mean `review:changes_requested`?"),
            "{warning}"
        );
        let err = save_tabs_write_through(&tabs, &dir.path().join("wf"), &cfg, None).unwrap_err();
        assert!(err.contains("changes_requeste"), "{err}");
        assert_eq!(fs::read_to_string(&tabs).unwrap(), text, "unchanged");
    }

    #[test]
    fn has_unsaved_tabs_semantics() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf");
        let mut cfg = TabConfigFile::default();
        assert!(!has_unsaved_tabs(&cfg, &wf, None));
        cfg.upsert(spec("a", None)).unwrap();
        assert!(has_unsaved_tabs(&cfg, &wf, None));
        assert!(!has_unsaved_tabs(&cfg, &wf, Some("x")));
        save_workflow(&wf, "saved", &cfg).unwrap();
        assert!(!has_unsaved_tabs(&cfg, &wf, None));
    }

    #[test]
    fn load_tab_config_validates_and_listing_skips_noncanonical_files() {
        let dir = tempfile::tempdir().unwrap();
        let tabs = dir.path().join("tabs.json");
        fs::write(
            &tabs,
            r#"{"tabs":[{"id":"a b","title":"x","base_view":"prs"}]}"#,
        )
        .unwrap();
        let err = load_tab_config(&tabs).unwrap_err();
        assert!(err.contains("tabs.json"), "{err}");

        let wf = dir.path().join("wf");
        fs::create_dir_all(&wf).unwrap();
        for f in ["good.json", "Bad Name.json", "UPPER.json"] {
            fs::write(wf.join(f), "{}").unwrap();
        }
        assert_eq!(list_workflows(&wf).unwrap(), vec!["good"]);
    }

    #[test]
    fn import_rejects_missing_files_and_oversized_input() {
        let err = load_workflow_import("/no/such/flow.json").unwrap_err();
        assert!(err.starts_with("file not found"), "{err}");
        assert!(load_workflow_import("nope.json").is_err());
        let big = format!("{{\"x\":\"{}\"}}", "a".repeat(MAX_IMPORT_BYTES));
        assert!(load_workflow_import(&big).unwrap_err().contains("larger"));
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("big.json");
        fs::write(&f, big).unwrap();
        assert!(
            load_workflow_import(f.to_str().unwrap())
                .unwrap_err()
                .contains("larger")
        );
    }

    struct Num(&'static str);
    impl Row for Num {
        fn values(&self, key: &str) -> Vec<String> {
            (key == "cost")
                .then(|| self.0.to_string())
                .into_iter()
                .collect()
        }
        fn text(&self) -> String {
            String::new()
        }
    }

    #[test]
    fn typed_matches_sort_like_the_ui() {
        let mut tab = spec("s", None);
        tab.query = "sort:cost-asc".into();
        let rows = vec![Num("10"), Num("-2"), Num("0.5")];
        let got: Vec<&str> = match_typed_rows(&tab, rows, |_| "")
            .iter()
            .map(|m| m.row.0)
            .collect();
        assert_eq!(got, ["-2", "0.5", "10"]);
    }
}
