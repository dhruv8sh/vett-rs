//! `vett tab`, `vett flow`, and `vett open` commands.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::Path;

use vett_api::flow::{DeepLink, TabBaseView, TabConfigFile, TabSpec, WorkflowImport};
use vett_api::{ErrorBody, ErrorCode};
use vett_client::flow::{
    active_workflow, apply_workflow_import, delete_workflow,
    has_unsaved_tabs as has_unsaved_tabs_in, list_workflows, load_tab_config, load_tab_spec,
    load_workflow, load_workflow_import, sanitize_workflow_name, save_tab_config,
    save_tabs_write_through, save_workflow, set_active_workflow,
};

use super::CmdResult;
use crate::cli::{FlowCommand, TabCommand, WorkflowCommand};
use crate::ctx::Ctx;
use crate::output;

/// Malformed payload or unreadable user-supplied source (file, stdin, clipboard).
fn invalid(e: impl std::fmt::Display) -> ErrorBody {
    ErrorBody::new(ErrorCode::Invalid, e.to_string())
}

/// Bad CLI usage (for example an unusable workflow name).
fn usage(e: impl std::fmt::Display) -> ErrorBody {
    ErrorBody::new(ErrorCode::Usage, e.to_string())
}

fn load_config(path: &Path) -> Result<TabConfigFile, ErrorBody> {
    load_tab_config(path).map_err(invalid)
}

/// Saves `tabs.json`, keeping the active workflow profile in sync (write-through).
fn persist_tabs(
    tabs_path: &Path,
    wf_dir: &Path,
    config: &TabConfigFile,
) -> Result<Option<String>, ErrorBody> {
    // The CLI is a one-shot process: the marker it reads now is the one it expects.
    let expected = active_workflow(wf_dir);
    save_tabs_write_through(tabs_path, wf_dir, config, expected.as_deref())
        .map_err(|e| ErrorBody::internal(format!("cannot save tabs: {e}")))
}

fn note_profile(ctx: &Ctx, profile: Option<&str>) {
    if let Some(p) = profile
        && !ctx.json
    {
        out!("Also updated active workflow `{p}`.");
    }
}

/// Validates and normalizes a profile name; returns `(safe, normalized_from)`.
fn normalize_name(raw: &str) -> Result<(String, Option<String>), ErrorBody> {
    let safe = sanitize_workflow_name(raw).map_err(usage)?;
    let from = (safe != raw).then(|| raw.to_string());
    Ok((safe, from))
}

fn announce_normalized(ctx: &Ctx, safe: &str, from: Option<&str>, verb: &str) {
    if let Some(raw) = from
        && !ctx.json
    {
        eprintln!("note: {verb} as `{safe}` (normalized from `{raw}`)");
    }
}

/// Writes `text` to `path` via a temp file in the same directory, then renames it into place.
fn write_file_atomic(path: &Path, text: &str) -> Result<(), ErrorBody> {
    let fail = |e: &dyn std::fmt::Display| invalid(format!("cannot write {}: {e}", path.display()));
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| fail(&e))?;
    tmp.write_all(text.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| fail(&e))?;
    tmp.persist(path).map_err(|e| fail(&e.error))?;
    Ok(())
}

pub fn tab(ctx: &Ctx, command: TabCommand) -> CmdResult {
    let path = ctx.paths.tabs_file();
    let wf_dir = ctx.paths.workflows_dir();
    let mut config = load_config(&path)?;

    match command {
        TabCommand::List => {
            if ctx.json {
                output::print_json(&config);
                return Ok(());
            }
            if config.tabs.is_empty() && config.hide_builtins.is_empty() {
                out!("No custom tabs configured ({}).", path.display());
                return Ok(());
            }
            for t in &config.tabs {
                let pos = t
                    .position
                    .map_or_else(|| "end".to_string(), |p| p.to_string());
                let rules = t.rules.len();
                out!(
                    "{}\t{}\tview={}\tpos={pos}\trules={rules}\t{}",
                    t.id,
                    t.title,
                    t.base_view.as_str(),
                    t.query
                );
            }
            Ok(())
        }
        TabCommand::Add {
            file,
            id,
            title,
            position,
        } => {
            let mut spec = load_tab_spec(&file).map_err(invalid)?;
            if let Some(id) = id {
                spec.id = id;
            }
            if let Some(title) = title {
                spec.title = title;
            }
            if let Some(pos) = position {
                spec.position = Some(pos);
            }
            let saved_id = spec.id.clone();
            config.upsert(spec.clone()).map_err(invalid)?;
            let profile = persist_tabs(&path, &wf_dir, &config)?;
            if ctx.json {
                output::print_json(&spec);
            } else {
                out!("Saved custom tab `{saved_id}` to {}.", path.display());
                note_profile(ctx, profile.as_deref());
            }
            Ok(())
        }
        TabCommand::Remove { id } => {
            if !config.remove(&id) {
                return Err(ErrorBody::new(
                    ErrorCode::NotFound,
                    format!("custom tab `{id}` not found"),
                ));
            }
            let profile = persist_tabs(&path, &wf_dir, &config)?;
            if ctx.json {
                output::print_json(&serde_json::json!({ "removed": id, "profile": profile }));
            } else {
                out!("Removed custom tab `{id}`.");
                note_profile(ctx, profile.as_deref());
            }
            Ok(())
        }
        TabCommand::Export { id, out } => export_tabs(ctx, &config, id.as_deref(), out.as_deref()),
        TabCommand::Import { source, merge } => {
            let import = read_import_source(&source)?;
            let counts = ImportCounts::before(&config, &import, merge);
            let summary = apply_workflow_import(&mut config, import, merge).map_err(invalid)?;
            let profile = persist_tabs(&path, &wf_dir, &config)?;
            let (added, replaced) = counts.after();
            if ctx.json {
                output::print_json(&serde_json::json!({
                    "summary": summary,
                    "added": added,
                    "replaced": replaced,
                    "profile": profile,
                    "config": config,
                }));
            } else {
                out!("{}.", with_counts(&summary, added, replaced));
                note_profile(ctx, profile.as_deref());
            }
            Ok(())
        }
    }
}

/// Which incoming tab ids already existed in the target (replaced) versus are new (added).
struct ImportCounts {
    incoming: usize,
    replaced: usize,
    tracked: bool,
}

impl ImportCounts {
    fn before(config: &TabConfigFile, import: &WorkflowImport, merge: bool) -> Self {
        let existing: HashSet<&str> = config.tabs.iter().map(|t| t.id.as_str()).collect();
        let ids: Vec<&str> = match import {
            WorkflowImport::Config(c) => c.tabs.iter().map(|t| t.id.as_str()).collect(),
            WorkflowImport::Tab(t) => vec![t.id.as_str()],
        };
        Self {
            incoming: ids.len(),
            replaced: ids.iter().filter(|id| existing.contains(*id)).count(),
            tracked: merge || matches!(import, WorkflowImport::Tab(_)),
        }
    }

    /// `(added, replaced)`; a non-merge full import replaces everything, so no split applies.
    fn after(&self) -> (Option<usize>, Option<usize>) {
        if self.tracked {
            (Some(self.incoming - self.replaced), Some(self.replaced))
        } else {
            (None, None)
        }
    }
}

fn with_counts(summary: &str, added: Option<usize>, replaced: Option<usize>) -> String {
    match (added, replaced) {
        (Some(a), Some(r)) => format!("{summary} ({a} added, {r} replaced)"),
        _ => summary.to_string(),
    }
}

fn export_tabs(
    ctx: &Ctx,
    config: &TabConfigFile,
    id: Option<&str>,
    out: Option<&Path>,
) -> CmdResult {
    let json_value = match id {
        Some(id) => {
            let spec = config.tabs.iter().find(|t| t.id == id).ok_or_else(|| {
                ErrorBody::new(ErrorCode::NotFound, format!("custom tab `{id}` not found"))
            })?;
            serde_json::to_value(spec)
        }
        None => serde_json::to_value(config),
    }
    .map_err(|e| ErrorBody::internal(format!("cannot serialize export: {e}")))?;
    if let Some(out_path) = out {
        let text = serde_json::to_string_pretty(&json_value)
            .map_err(|e| ErrorBody::internal(format!("cannot serialize export: {e}")))?;
        write_file_atomic(out_path, &text)?;
        if ctx.json {
            output::print_json(&serde_json::json!({ "exported": out_path }));
        } else {
            out!("Exported to {}.", out_path.display());
        }
    } else {
        output::print_json(&json_value);
    }
    Ok(())
}

pub fn workflow(ctx: &Ctx, command: WorkflowCommand) -> CmdResult {
    let tabs_path = ctx.paths.tabs_file();
    let wf_dir = ctx.paths.workflows_dir();

    // `tabs.json` is loaded only by the commands that need it, so list/switch/delete keep
    // working when it is corrupt.
    match command {
        WorkflowCommand::List => workflow_list(ctx, &wf_dir),
        WorkflowCommand::Export { out, clipboard } => {
            let config = load_config(&tabs_path)?;
            workflow_export(ctx, &config, out.as_deref(), clipboard)
        }
        WorkflowCommand::Copy { link } => {
            let config = load_config(&tabs_path)?;
            workflow_copy(ctx, &config, link)
        }
        WorkflowCommand::Import {
            source,
            name,
            merge,
        } => {
            let import = read_import_source(&source)?;
            apply_import_and_persist(ctx, &tabs_path, &wf_dir, import, name.as_deref(), merge)
        }
        WorkflowCommand::Paste { name, merge } => {
            // The clipboard is untrusted: parse it as text only, never as a local file path.
            let raw = vett_launch::clipboard::paste()
                .map_err(|e| invalid(format!("clipboard paste failed: {e}")))?;
            let import = vett_api::flow::parse_workflow_import(&raw).map_err(invalid)?;
            apply_import_and_persist(ctx, &tabs_path, &wf_dir, import, name.as_deref(), merge)
        }
        WorkflowCommand::Save { name } => {
            let config = load_config(&tabs_path)?;
            workflow_save(ctx, &wf_dir, &config, &name)
        }
        WorkflowCommand::Switch { name, force } => {
            workflow_switch(ctx, &tabs_path, &wf_dir, &name, force)
        }
        WorkflowCommand::Delete { name } => workflow_delete(ctx, &wf_dir, &name),
    }
}

fn workflow_list(ctx: &Ctx, wf_dir: &Path) -> CmdResult {
    let names = list_workflows(wf_dir)
        .map_err(|e| ErrorBody::internal(format!("cannot list workflows: {e}")))?;
    let active = active_workflow(wf_dir);
    if ctx.json {
        output::print_json(&serde_json::json!({ "active": active, "workflows": names }));
        return Ok(());
    }
    if names.is_empty() {
        out!("No named workflows saved yet (`vett workflow save <name>`).");
        return Ok(());
    }
    for name in &names {
        let mark = if active.as_deref() == Some(name.as_str()) {
            "*"
        } else {
            " "
        };
        out!("{mark} {name}");
    }
    Ok(())
}

fn workflow_export(
    ctx: &Ctx,
    config: &TabConfigFile,
    out: Option<&Path>,
    clipboard: bool,
) -> CmdResult {
    let text = serde_json::to_string_pretty(config)
        .map_err(|e| ErrorBody::internal(format!("cannot serialize workflow: {e}")))?;
    // File first (atomic), so a clipboard failure never leaves a half-done export.
    if let Some(out_path) = out {
        write_file_atomic(out_path, &text)?;
    }
    if clipboard {
        vett_launch::clipboard::copy(&text)
            .map_err(|e| invalid(format!("clipboard copy failed: {e}")))?;
    }
    if let Some(out_path) = out {
        if ctx.json {
            output::print_json(&serde_json::json!({ "exported": out_path, "copied": clipboard }));
        } else {
            out!("Exported workflow to {}.", out_path.display());
        }
    } else {
        output::print_json(config);
    }
    Ok(())
}

fn workflow_copy(ctx: &Ctx, config: &TabConfigFile, link: bool) -> CmdResult {
    let payload = if link {
        DeepLink::Workflow {
            config: Box::new(config.clone()),
        }
        .to_uri()
    } else {
        serde_json::to_string_pretty(config)
            .map_err(|e| ErrorBody::internal(format!("cannot serialize workflow: {e}")))?
    };
    vett_launch::clipboard::copy(&payload)
        .map_err(|e| invalid(format!("clipboard copy failed: {e}")))?;
    let kind = if link { "vett:// link" } else { "JSON" };
    if ctx.json {
        output::print_json(&serde_json::json!({
            "copied": true,
            "kind": kind,
            "tabs": config.tabs.len(),
        }));
    } else {
        out!(
            "Copied workflow {kind} to clipboard ({} custom tab(s)).",
            config.tabs.len()
        );
    }
    Ok(())
}

fn workflow_save(ctx: &Ctx, wf_dir: &Path, config: &TabConfigFile, name: &str) -> CmdResult {
    let (safe, from) = normalize_name(name)?;
    let saved_path = save_workflow(wf_dir, &safe, config)
        .map_err(|e| ErrorBody::internal(format!("cannot save workflow: {e}")))?;
    set_active_workflow(wf_dir, Some(&safe))
        .map_err(|e| ErrorBody::internal(format!("cannot record active workflow: {e}")))?;
    announce_normalized(ctx, &safe, from.as_deref(), "saved");
    if ctx.json {
        output::print_json(&serde_json::json!({
            "saved": safe,
            "normalized_from": from,
            "path": saved_path,
            "tabs": config.tabs.len(),
        }));
    } else {
        out!(
            "Saved active workflow as `{safe}` ({}).",
            saved_path.display()
        );
    }
    Ok(())
}

/// True when `tabs.json` holds custom tabs that no saved profile captures. An unreadable
/// `tabs.json` is not treated as unsaved work, so a corrupt file can be switched away from.
fn has_unsaved_tabs(tabs_path: &Path, wf_dir: &Path) -> bool {
    load_tab_config(tabs_path).is_ok_and(|current| {
        has_unsaved_tabs_in(&current, wf_dir, active_workflow(wf_dir).as_deref())
    })
}

fn workflow_switch(
    ctx: &Ctx,
    tabs_path: &Path,
    wf_dir: &Path,
    name: &str,
    force: bool,
) -> CmdResult {
    let (safe, from) = normalize_name(name)?;
    let loaded =
        load_workflow(wf_dir, &safe).map_err(|e| ErrorBody::new(ErrorCode::NotFound, e))?;
    if !force && active_workflow(wf_dir).is_none() && has_unsaved_tabs(tabs_path, wf_dir) {
        return Err(usage(
            "current tabs are not saved as a workflow; run `vett workflow save <name>` first or pass --force",
        ));
    }
    let previous = active_workflow(wf_dir);
    set_active_workflow(wf_dir, Some(&safe))
        .map_err(|e| ErrorBody::internal(format!("cannot record active workflow: {e}")))?;
    if let Err(e) = save_tab_config(tabs_path, &loaded) {
        // Roll the marker back so it keeps matching the (unchanged) tabs.json.
        let _ = set_active_workflow(wf_dir, previous.as_deref());
        return Err(ErrorBody::internal(format!("cannot update tabs: {e}")));
    }
    announce_normalized(ctx, &safe, from.as_deref(), "using");
    if ctx.json {
        output::print_json(&serde_json::json!({
            "switched": safe,
            "tabs": loaded.tabs.len(),
            "config": loaded,
        }));
    } else {
        out!(
            "Switched to workflow `{safe}` ({} custom tab(s)).",
            loaded.tabs.len()
        );
    }
    Ok(())
}

fn workflow_delete(ctx: &Ctx, wf_dir: &Path, name: &str) -> CmdResult {
    let (safe, from) = normalize_name(name)?;
    if !delete_workflow(wf_dir, &safe)
        .map_err(|e| ErrorBody::internal(format!("cannot delete workflow: {e}")))?
    {
        return Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!("workflow `{safe}` not found"),
        ));
    }
    let mut warning = None;
    if active_workflow(wf_dir).as_deref() == Some(safe.as_str())
        && let Err(e) = set_active_workflow(wf_dir, None)
    {
        let msg = format!("deleted `{safe}` but could not clear the active marker: {e}");
        if !ctx.json {
            eprintln!("warning: {msg}");
        }
        warning = Some(msg);
    }
    announce_normalized(ctx, &safe, from.as_deref(), "deleted");
    if ctx.json {
        output::print_json(&serde_json::json!({ "deleted": safe, "warning": warning }));
    } else {
        out!("Deleted saved workflow `{safe}`.");
    }
    Ok(())
}

/// Order: validate name, apply in memory, save profile, save `tabs.json`, set `.active`.
/// Without `--name` the active marker is cleared first, since the imported config no longer
/// matches any profile (and write-through would otherwise overwrite the active one).
fn apply_import_and_persist(
    ctx: &Ctx,
    tabs_path: &Path,
    wf_dir: &Path,
    import: WorkflowImport,
    name: Option<&str>,
    merge: bool,
) -> CmdResult {
    let profile = name.map(normalize_name).transpose()?;
    // A replacing full import never reads the current file, so a corrupt `tabs.json` is fine.
    let full_replace = !merge && matches!(import, WorkflowImport::Config(_));
    let mut config = if full_replace {
        TabConfigFile::default()
    } else {
        load_config(tabs_path)?
    };
    let counts = ImportCounts::before(&config, &import, merge);
    let summary = apply_workflow_import(&mut config, import, merge).map_err(invalid)?;
    let (added, replaced) = counts.after();

    let mut saved_as = None;
    if let Some((safe, from)) = profile {
        save_workflow(wf_dir, &safe, &config)
            .map_err(|e| ErrorBody::internal(format!("cannot save workflow: {e}")))?;
        save_tab_config(tabs_path, &config)
            .map_err(|e| ErrorBody::internal(format!("cannot save tabs: {e}")))?;
        set_active_workflow(wf_dir, Some(&safe))
            .map_err(|e| ErrorBody::internal(format!("cannot set active workflow: {e}")))?;
        announce_normalized(ctx, &safe, from.as_deref(), "saved");
        saved_as = Some(safe);
    } else {
        set_active_workflow(wf_dir, None)
            .map_err(|e| ErrorBody::internal(format!("cannot clear active workflow: {e}")))?;
        persist_tabs(tabs_path, wf_dir, &config)?;
    }
    if ctx.json {
        output::print_json(&serde_json::json!({
            "summary": summary,
            "added": added,
            "replaced": replaced,
            "saved_as": saved_as,
            "config": config,
        }));
    } else {
        let summary = with_counts(&summary, added, replaced);
        if let Some(n) = saved_as {
            out!("{summary}; saved and activated workflow `{n}`.");
        } else {
            out!("{summary}.");
        }
    }
    Ok(())
}

fn read_import_source(source: &str) -> Result<WorkflowImport, ErrorBody> {
    if source == "-" {
        let mut raw = String::new();
        std::io::stdin()
            .read_to_string(&mut raw)
            .map_err(|e| invalid(format!("cannot read stdin: {e}")))?;
        return vett_api::flow::parse_workflow_import(&raw).map_err(invalid);
    }
    load_workflow_import(source).map_err(invalid)
}

pub async fn flow(ctx: &Ctx, command: FlowCommand) -> CmdResult {
    match command {
        FlowCommand::Run { target, projects } => {
            let spec = resolve_target_spec(ctx, &target)?;
            let report = ctx.client.evaluate_tab(&spec, &projects).await?;
            if ctx.json {
                output::print_json(&report);
                return Ok(());
            }
            out!(
                "{} ({}) — {} of {} rows matched:",
                report.tab_title,
                report.base_view.as_str(),
                report.matches.len(),
                report.total_fetched
            );
            for m in &report.matches {
                let rule = m
                    .matched
                    .rule_name
                    .as_deref()
                    .map_or(String::new(), |r| format!(" [{r}]"));
                let action = m
                    .matched
                    .action
                    .map_or(String::new(), |a| format!(" -> {}", a.as_str()));
                out!("  {}{}{}  {}", m.title, rule, action, m.subtitle);
                if let Some(prompt) = &m.matched.prompt {
                    out!("      prompt: {prompt}");
                }
            }
            Ok(())
        }
        FlowCommand::Link {
            target,
            query,
            projects,
        } => {
            // A saved tab id wins over a built-in view name of the same spelling.
            let is_saved_tab = load_tab_config(&ctx.paths.tabs_file())
                .is_ok_and(|c| c.tabs.iter().any(|t| t.id == target));
            let link = if is_saved_tab {
                DeepLink::Tab { id: target }
            } else if let Ok(view) = target.parse::<TabBaseView>() {
                DeepLink::View {
                    view,
                    query,
                    projects,
                }
            } else if Path::new(&target).is_file() {
                let abs = std::fs::canonicalize(&target)
                    .map_err(|e| invalid(format!("cannot resolve {target}: {e}")))?;
                DeepLink::FlowFile {
                    path: abs.to_string_lossy().into_owned(),
                }
            } else {
                DeepLink::Tab { id: target }
            };
            let uri = link.to_uri();
            if ctx.json {
                output::print_json(&serde_json::json!({ "uri": uri, "link": link }));
            } else {
                out!("{uri}");
            }
            Ok(())
        }
    }
}

fn resolve_target_spec(ctx: &Ctx, target: &str) -> Result<TabSpec, ErrorBody> {
    if target.starts_with("vett://") {
        let link = DeepLink::parse(target).map_err(invalid)?;
        return match link {
            DeepLink::FlowFile { path } => load_tab_spec(Path::new(&path)).map_err(invalid),
            DeepLink::FlowSpec { spec } => Ok(*spec),
            DeepLink::Workflow { config } => config.tabs.into_iter().next().ok_or_else(|| {
                ErrorBody::new(
                    ErrorCode::Usage,
                    "workflow URI has no custom tabs to evaluate",
                )
            }),
            DeepLink::Tab { id } => load_saved_tab(ctx, &id),
            DeepLink::View {
                view,
                query,
                projects,
            } => Ok(TabSpec {
                id: format!("view-{}", view.as_str()),
                title: view.title().to_string(),
                position: None,
                base_view: view,
                projects,
                query: query.unwrap_or_default(),
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            }),
            DeepLink::Pr { repo, number } => Ok(TabSpec {
                id: format!("pr-{number}"),
                title: format!("PR #{number}"),
                position: None,
                base_view: TabBaseView::Prs,
                projects: Vec::new(),
                query: format!("repo:{repo} #{number}"),
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            }),
            DeepLink::Worktree { path } => Ok(TabSpec {
                id: "worktree".into(),
                title: "Worktree".into(),
                position: None,
                base_view: TabBaseView::Worktrees,
                projects: Vec::new(),
                query: path,
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            }),
        };
    }
    let path = Path::new(target);
    if path.is_file() {
        return load_tab_spec(path).map_err(invalid);
    }
    load_saved_tab(ctx, target)
}

fn load_saved_tab(ctx: &Ctx, id: &str) -> Result<TabSpec, ErrorBody> {
    let config = load_tab_config(&ctx.paths.tabs_file())
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, e))?;
    config
        .tabs
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, format!("custom tab `{id}` not found")))
}
