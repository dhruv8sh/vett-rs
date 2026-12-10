//! `vett task launch` and `vett task new --launch`: an interactive Claude Code session for a
//! task, in a new terminal window. The window is opened here (this process has the desktop
//! session's environment); the daemon only records the launch.

use std::io::IsTerminal;
use std::path::PathBuf;

use serde::Serialize;
use vett_api::{
    ErrorBody, ErrorCode, SelectionRequestDto, SettingsDto, TaskDto, TaskLaunchPlanDto,
    TaskLaunchReq, TaskLaunchedReq, TaskQuery, routes,
};
use vett_daemon::config::Config;
use vett_launch::launcher::{LaunchEnv, LaunchError, LaunchInput, LaunchOutcome, PreparedLaunch};
use vett_launch::{Attached, Mode, refs, terminal};

use super::{CmdResult, apps, cwd};
use crate::cli::LaunchArgs;
use crate::ctx::Ctx;
use crate::output;

/// The `--json` document.
#[derive(Debug, Serialize)]
struct Launched<'a> {
    task: &'a str,
    project: &'a str,
    worktree: &'a str,
    launcher: &'a str,
    target: &'a str,
    prompt_delivery: &'a str,
    mode: &'static str,
    effort: Option<&'a str>,
    model: Option<&'a str>,
    /// Legacy alias of `target` (terminal name for CLI launchers).
    terminal: &'a str,
    /// The primary command and its arguments.
    argv: Vec<String>,
    /// All commands executed by the launcher.
    commands: &'a [Vec<String>],
    /// The agent command run in the window (empty for GUI/IDE launchers).
    claude: Vec<String>,
    /// `@` references attached with `--file`.
    files: Vec<String>,
    pid: Option<u32>,
    /// Whether the daemon recorded the launch (`task.launched`).
    recorded: bool,
    warnings: Vec<String>,
}

fn usage(message: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Usage, message)
}

/// Launches a session for `task` as `opts` say.
pub async fn run(
    ctx: &Ctx,
    task: &TaskDto,
    project: Option<String>,
    opts: LaunchArgs,
) -> CmdResult {
    if let Some(doc) = start(ctx, task, project, opts).await? {
        output::print_json(&doc);
    }
    Ok(())
}

/// [`run`], but with `--json` the launch document is returned instead of printed, so
/// `task new --launch` can put it in the task's document.
#[allow(clippy::too_many_lines)]
pub async fn start(
    ctx: &Ctx,
    task: &TaskDto,
    project: Option<String>,
    opts: LaunchArgs,
) -> Result<Option<serde_json::Value>, ErrorBody> {
    let config = Config::load(&ctx.paths.config_file())
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, format!("{e:#}")))?;
    let settings = apps::settings(ctx, Some(&task.project_id)).await;
    let launcher_id = resolve_launcher_id(&opts, settings.as_ref())?;
    let registry = vett_launch::launchers::default_registry();
    let launcher = registry.get(&launcher_id).map_err(|e| launch_error(&e))?;
    validate_at_root(launcher.id(), opts.at_root)?;
    if opts.selection.dry_run_selection {
        dry_run(ctx, &task.project_id, &opts).await?;
        return Ok(None);
    }

    let env = build_env(ctx, settings.as_ref(), &config);
    let tty = std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal();
    let (worktree, attached, prompt, mut warnings) = gather(ctx, task, &opts, tty).await?;

    let (launch, attached) = resolve(
        ctx,
        &task.id,
        project.clone(),
        &opts,
        &worktree,
        &prompt,
        attached,
        &mut warnings,
    )
    .await?;
    for w in &launch.warnings {
        eprintln!("warning: {w}");
        warnings.push(w.clone());
    }
    let prompt = with_issue(launch.issue.as_deref(), prompt);
    let mode = Mode::parse(&launch.mode).ok_or_else(|| usage("unknown --mode"))?;
    let effective_mode = if launcher.capabilities().supports_mode {
        mode
    } else {
        Mode::Default
    };
    let asks = vett_launch::confirmations(effective_mode, tty, opts.yes, opts.i_understand_bypass)
        .map_err(usage)?;

    let vscode_at_root = settings
        .as_ref()
        .and_then(|s| s.get("agent.launch.vscode_at_root"))
        .and_then(|s| s.value.as_bool())
        .unwrap_or(false);
    let workspace = resolve_workspace(
        launcher.id(),
        opts.at_root,
        vscode_at_root,
        launch.project_root.as_deref(),
        &mut warnings,
    )?;

    let input = LaunchInput {
        task: task.slug.clone(),
        worktree: worktree.clone(),
        workspace,
        prompt,
        attached: attached.clone(),
        mode,
        effort: launch.effort.clone(),
        model: launch.model.clone(),
        persona: launch.persona.clone(),
        env,
    };
    let prepared = launcher.prepare(&input).map_err(|e| launch_error(&e))?;
    ask(
        asks,
        effective_mode,
        &task.slug,
        launcher.id(),
        &prepared.target,
    )?;

    let outcome = execute_prepared(ctx, prepared).await?;
    for w in &outcome.warnings {
        eprintln!("warning: {w}");
    }
    warnings.extend(outcome.warnings.clone());

    let recorded = ctx
        .client
        .post_query::<_, _, TaskDto>(
            &routes::task_launched(&task.id),
            &TaskQuery { project },
            &TaskLaunchedReq {
                mode: effective_mode.as_str().to_string(),
                effort: launch.effort.clone(),
                terminal: outcome.target.clone(),
                launcher: Some(outcome.launcher.clone()),
            },
        )
        .await;
    if let Err(e) = &recorded {
        eprintln!("warning: the session is open, but the daemon did not record the launch: {e}");
    }
    if ctx.json {
        let argv = outcome.commands.first().cloned().unwrap_or_default();
        let doc = serde_json::to_value(Launched {
            task: &task.slug,
            project: &task.project,
            worktree: &task.worktree,
            launcher: &outcome.launcher,
            target: &outcome.target,
            prompt_delivery: outcome.prompt_delivery.as_str(),
            mode: effective_mode.as_str(),
            effort: launch.effort.as_deref(),
            model: launch.model.as_deref(),
            terminal: &outcome.target,
            argv,
            commands: &outcome.commands,
            claude: outcome.agent_argv,
            files: attached.iter().map(|a| a.mention.clone()).collect(),
            pid: outcome.pid,
            recorded: recorded.is_ok(),
            warnings,
        })
        .map_err(|e| ErrorBody::internal(format!("serializing the launch: {e}")))?;
        return Ok(Some(doc));
    }
    out!(
        "Launched {} ({}) for {} in {}",
        outcome.launcher,
        effective_mode.as_str(),
        task.slug,
        outcome.target
    );
    out!("  worktree: {}", task.worktree);
    Ok(None)
}

/// Runs blocking launcher steps (CLI waits, focus delay, clipboard) off the Tokio worker pool.
pub(super) async fn execute_prepared(
    ctx: &Ctx,
    prepared: PreparedLaunch,
) -> Result<LaunchOutcome, ErrorBody> {
    let dir = ctx.paths.data_dir.join("launchers");
    tokio::task::spawn_blocking(move || prepared.execute(&dir))
        .await
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, format!("launcher task failed: {e}")))?
        .map_err(|e| launch_error(&e))
}

pub(super) fn resolve_launcher_id(
    opts: &LaunchArgs,
    settings: Option<&SettingsDto>,
) -> Result<String, ErrorBody> {
    if let (Some(agent), Some(via)) = (&opts.agent, &opts.via) {
        let conflict = (agent == "claude" && (via == "codex" || via == "vscode-codex"))
            || (agent == "codex" && (via == "claude" || via == "vscode-claude"));
        if conflict {
            return Err(usage(format!("--agent {agent} conflicts with --via {via}")));
        }
    }
    if let Some(via) = &opts.via {
        return Ok(via.clone());
    }
    if let Some(agent) = &opts.agent {
        return Ok(agent.clone());
    }
    if let Some(configured) = settings
        .and_then(|s| s.get("agent.launch.launcher"))
        .and_then(|s| s.as_text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(configured.to_string());
    }
    Ok("claude".to_string())
}

pub(super) fn validate_at_root(launcher_id: &str, at_root: bool) -> Result<(), ErrorBody> {
    if at_root && !launcher_id.starts_with("vscode") {
        return Err(usage(format!(
            "--at-root only applies to VS Code launchers (vscode-claude, vscode-codex), not `{launcher_id}`"
        )));
    }
    Ok(())
}

pub(super) fn resolve_workspace(
    launcher_id: &str,
    at_root: bool,
    vscode_at_root: bool,
    project_root: Option<&str>,
    warnings: &mut Vec<String>,
) -> Result<Option<PathBuf>, ErrorBody> {
    if !launcher_id.starts_with("vscode") || (!at_root && !vscode_at_root) {
        return Ok(None);
    }
    if let Some(root) = project_root {
        return Ok(Some(PathBuf::from(root)));
    }
    let msg = "project root is not available from daemon; opening VS Code at task worktree";
    if at_root {
        return Err(ErrorBody::new(ErrorCode::Invalid, msg));
    }
    eprintln!("warning: {msg}");
    warnings.push(msg.to_string());
    Ok(None)
}

pub(super) fn build_env(ctx: &Ctx, settings: Option<&SettingsDto>, config: &Config) -> LaunchEnv {
    let setting = match settings.and_then(|s| s.get("apps.terminal")) {
        Some(t) if !(t.source == "global" && t.from_config) => t.as_text().map(str::to_string),
        _ => config.terminal.command.clone().map(|c| vett_core_quote(&c)),
    };
    let program = vett_launch::apps::terminal_program(setting.as_deref());
    let (terminal, terminal_error) = match terminal::choose_here(program.as_deref()) {
        Ok(t) => (Some(t), None),
        Err(err) => (None, Some(err)),
    };
    let vscode_cmd = settings
        .and_then(|s| s.get("apps.vscode"))
        .and_then(|s| s.as_text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| "code".to_string(), str::to_string);
    let browser_cmd = settings
        .and_then(|s| s.get("apps.browser"))
        .and_then(|s| s.as_text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    LaunchEnv {
        terminal,
        terminal_error,
        script_dir: ctx.paths.data_dir.join("launchers"),
        claude_bin: config
            .agents
            .claude
            .clone()
            .unwrap_or_else(|| PathBuf::from("claude")),
        codex_bin: config
            .agents
            .codex
            .clone()
            .unwrap_or_else(|| PathBuf::from("codex")),
        vscode_cmd,
        browser_cmd,
        ..LaunchEnv::default()
    }
}

pub(super) fn launch_error(err: &LaunchError) -> ErrorBody {
    let hint = err.hint();
    let code = match err {
        LaunchError::Terminal(_) | LaunchError::DependencyMissing { .. } => {
            ErrorCode::DependencyMissing
        }
        LaunchError::UnknownLauncher { .. } => ErrorCode::Usage,
        LaunchError::PromptTooLong(_) | LaunchError::Invalid { .. } | LaunchError::Io { .. } => {
            ErrorCode::Invalid
        }
    };
    let body = ErrorBody::new(code, err.to_string());
    match hint {
        Some(h) => body.with_hint(h),
        None => body,
    }
}

/// `apps.terminal`, else `$TERMINAL`, else the first terminal found. A value the daemon took
/// from the config file is read fresh from the file here.
pub(super) fn choose_terminal(
    settings: Option<&SettingsDto>,
    config: &Config,
) -> Result<terminal::Terminal, ErrorBody> {
    let setting = match settings.and_then(|s| s.get("apps.terminal")) {
        Some(t) if !(t.source == "global" && t.from_config) => t.as_text().map(str::to_string),
        _ => config.terminal.command.clone().map(|c| vett_core_quote(&c)),
    };
    let program = vett_launch::apps::terminal_program(setting.as_deref());
    terminal::choose_here(program.as_deref()).map_err(|e| {
        ErrorBody::new(ErrorCode::DependencyMissing, e.to_string()).with_hint(e.hint())
    })
}

/// `[terminal] command` was one program; keep it one word for the splitter.
fn vett_core_quote(command: &str) -> String {
    let word = command.trim();
    if word.contains(|c: char| c.is_whitespace() || "'\"\\".contains(c)) {
        format!("'{}'", word.replace('\'', r"'\''"))
    } else {
        word.to_string()
    }
}

/// `--dry-run-selection` of a task launch: what the flags resolve to for `project`.
pub async fn dry_run(ctx: &Ctx, project: &str, opts: &LaunchArgs) -> CmdResult {
    super::selection_args::dry_run(ctx, project, "task", selection_request(opts)).await
}

/// The flags as the daemon's selection request: the selection flags, and the launch's own
/// `--model`, `--effort` and `--mode`. `--no-context` and `--no-context-defaults` are the same.
fn selection_request(opts: &LaunchArgs) -> SelectionRequestDto {
    SelectionRequestDto {
        model: opts.model.clone(),
        effort: opts.effort.clone(),
        permission_mode: opts.mode.clone(),
        no_context_defaults: opts.no_context || opts.selection.no_context_defaults,
        ..opts.selection.to_dto()
    }
}

/// What the session runs as, and the files it gets: the daemon resolves the flags, the task
/// profile and the project's settings, and reads the persona and context files from the
/// clone. The context files go before `attached` (the files of `--file`).
#[allow(clippy::too_many_arguments)]
async fn resolve(
    ctx: &Ctx,
    task_id: &str,
    project: Option<String>,
    opts: &LaunchArgs,
    worktree: &std::path::Path,
    prompt: &str,
    attached: Vec<Attached>,
    warnings: &mut Vec<String>,
) -> Result<(TaskLaunchPlanDto, Vec<Attached>), ErrorBody> {
    let launch: TaskLaunchPlanDto = ctx
        .client
        .post_query(
            &routes::task_launch_plan(task_id),
            &TaskQuery { project },
            &TaskLaunchReq {
                mentions: refs::extract(prompt),
                selection: selection_request(opts),
            },
        )
        .await?;
    let mut files = Vec::new();
    for file in &launch.context {
        if worktree.join(file).exists() {
            let a = refs::attach(worktree, worktree, std::path::Path::new(file));
            if !files.contains(&a) {
                files.push(a);
            }
        } else {
            let warning =
                format!("context file {file} does not exist in the worktree; not attached");
            eprintln!("warning: {warning}");
            warnings.push(warning);
        }
    }
    for a in attached {
        if !files.contains(&a) {
            files.push(a);
        }
    }
    Ok((launch, files))
}

/// Asks what `asks` says must be asked; an answer other than yes stops the launch.
fn ask(
    asks: vett_launch::Confirmations,
    mode: Mode,
    slug: &str,
    launcher: &str,
    target: &str,
) -> Result<(), ErrorBody> {
    if asks.launch
        && !confirm(&format!(
            "Open {launcher} ({}) for {slug} in {target}?",
            mode.as_str(),
        ))
    {
        return Err(ErrorBody::new(ErrorCode::Interrupted, "not launched"));
    }
    if asks.bypass && !confirm_bypass() {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            "not launched: bypassPermissions was not confirmed",
        ));
    }
    Ok(())
}

/// The worktree, the files of `--file`, the prompt and warnings about the prompt's references.
async fn gather(
    ctx: &Ctx,
    task: &TaskDto,
    opts: &LaunchArgs,
    tty: bool,
) -> Result<(PathBuf, Vec<Attached>, String, Vec<String>), ErrorBody> {
    let worktree = PathBuf::from(&task.worktree);
    if !worktree.is_dir() {
        return Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!(
                "the worktree of {} is missing: {}",
                task.slug, task.worktree
            ),
        ));
    }
    let here = cwd()?;
    let mut attached: Vec<Attached> = Vec::new();
    for file in &opts.files {
        let path = here.join(file);
        if !path.exists() {
            return Err(ErrorBody::new(
                ErrorCode::Invalid,
                format!("--file {}: no such file or directory", file.display()),
            ));
        }
        let a = refs::attach(&worktree, &here, file);
        if !attached.contains(&a) {
            attached.push(a);
        }
    }

    let prompt = match (&opts.prompt, &opts.prompt_file) {
        (Some(p), _) => p.clone(),
        (None, Some(f)) => std::fs::read_to_string(f).map_err(|e| {
            ErrorBody::new(
                ErrorCode::Invalid,
                format!("cannot read {}: {e}", f.display()),
            )
        })?,
        (None, None) if tty => edit_prompt(ctx, task, &attached).await?,
        (None, None) => String::new(),
    };
    let warnings: Vec<String> = refs::missing(&worktree, &prompt)
        .into_iter()
        .map(|r| format!("@{r} does not exist in the worktree; passed on as written"))
        .collect();
    for w in &warnings {
        eprintln!("warning: {w}");
    }

    Ok((worktree, attached, prompt, warnings))
}

/// Opens the editor (`apps.editor`, `$VISUAL`, `$EDITOR`) on a file for the prompt; comment lines (`#`) are dropped.
async fn edit_prompt(
    ctx: &Ctx,
    task: &TaskDto,
    attached: &[Attached],
) -> Result<String, ErrorBody> {
    let file = tempfile::Builder::new()
        .prefix("vett-prompt-")
        .suffix(".md")
        .tempfile()
        .map_err(|e| ErrorBody::internal(format!("cannot create a temporary file: {e}")))?;
    let mut text = format!(
        "\n# The prompt for claude in task {} ({}).\n# Use @path to put files in context. Lines starting with # are dropped.\n",
        task.slug, task.worktree
    );
    for a in attached {
        text.push_str("# attached: ");
        text.push_str(&a.mention);
        text.push('\n');
    }
    std::fs::write(file.path(), text)
        .map_err(|e| ErrorBody::internal(format!("cannot write the prompt file: {e}")))?;
    super::review::edit_file(ctx, Some(&task.project_id), file.path()).await?;
    let edited = std::fs::read_to_string(file.path())
        .map_err(|e| ErrorBody::internal(format!("cannot read the prompt file: {e}")))?;
    Ok(strip_comments(&edited))
}

/// The task's issue first, then what the user wrote.
fn with_issue(issue: Option<&str>, prompt: String) -> String {
    match issue.map(str::trim) {
        Some(issue) if !issue.is_empty() && prompt.is_empty() => issue.to_string(),
        Some(issue) if !issue.is_empty() => format!("{issue}\n\n{prompt}"),
        _ => prompt,
    }
}

fn strip_comments(text: &str) -> String {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

pub(super) fn confirm(question: &str) -> bool {
    dialoguer::Confirm::new()
        .with_prompt(question)
        .default(true)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn confirm_bypass() -> bool {
    eprintln!(
        "bypassPermissions lets claude run any command without asking, including deleting files and pushing code."
    );
    dialoguer::Input::<String>::new()
        .with_prompt("Type yes to launch anyway")
        .allow_empty(true)
        .interact_text()
        .is_ok_and(|s| s.trim() == "yes")
}

/// Whether `opts` asks for anything (for `task new` without `--launch`).
pub fn any_set(opts: &LaunchArgs) -> bool {
    *opts != LaunchArgs::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_request_merges_the_launch_flags_and_the_selection_flags() {
        let opts = LaunchArgs {
            model: Some("opus".into()),
            effort: Some("high".into()),
            mode: Some("plan".into()),
            selection: crate::commands::SelectionArgs {
                profile: Some("fast".into()),
                context: vec!["a.md".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let r = selection_request(&opts);
        assert_eq!(r.model.as_deref(), Some("opus"));
        assert_eq!(r.effort.as_deref(), Some("high"));
        assert_eq!(r.permission_mode.as_deref(), Some("plan"));
        assert_eq!(r.profile.as_deref(), Some("fast"));
        assert_eq!(r.context, ["a.md"]);
        assert!(!r.no_context_defaults);
    }

    #[test]
    fn either_no_context_flag_leaves_out_the_default_context() {
        let old = LaunchArgs {
            no_context: true,
            ..Default::default()
        };
        let new = LaunchArgs {
            selection: crate::commands::SelectionArgs {
                no_context_defaults: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(selection_request(&old).no_context_defaults);
        assert!(selection_request(&new).no_context_defaults);
    }

    #[test]
    fn comment_lines_are_dropped_from_edited_prompts() {
        assert_eq!(
            strip_comments("\n# hi\nfix @a.rs\n#x\n  #kept\n"),
            "fix @a.rs\n  #kept"
        );
    }

    #[test]
    fn cli_lists_match_the_launcher() {
        assert_eq!(
            crate::cli::MODES.to_vec(),
            Mode::ALL.map(Mode::as_str).to_vec()
        );
        assert_eq!(crate::cli::EFFORTS, vett_launch::EFFORTS);
        assert_eq!(
            vett_core::settings::PERMISSION_MODES.to_vec(),
            Mode::ALL.map(Mode::as_str).to_vec()
        );
        assert_eq!(vett_core::settings::EFFORTS, vett_launch::EFFORTS);
    }

    #[test]
    fn at_root_rejects_non_vscode_and_requires_project_root_when_explicit() {
        let err = validate_at_root("claude", true).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        validate_at_root("vscode-claude", true).unwrap();
        validate_at_root("claude", false).unwrap();

        let mut warnings = Vec::new();
        let err = resolve_workspace("vscode-claude", true, false, None, &mut warnings).unwrap_err();
        assert_eq!(err.code, ErrorCode::Invalid);

        let ws = resolve_workspace("vscode-claude", false, true, None, &mut warnings).unwrap();
        assert_eq!(ws, None);
        assert_eq!(warnings.len(), 1);

        let ws = resolve_workspace(
            "vscode-codex",
            true,
            false,
            Some("/src/widget"),
            &mut warnings,
        )
        .unwrap();
        assert_eq!(ws, Some(PathBuf::from("/src/widget")));
    }
}
