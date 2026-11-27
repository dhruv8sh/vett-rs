//! `vett task launch` and `vett task new --launch`: an interactive Claude Code session for a
//! task, in a new terminal window. The window is opened here (this process has the desktop
//! session's environment); the daemon only records the launch.

use std::io::IsTerminal;
use std::path::PathBuf;

use serde::Serialize;
use vett_api::{
    ErrorBody, ErrorCode, SettingsDto, SuggestBaseDto, TaskDto, TaskLaunchedReq, TaskQuery, routes,
};
use vett_daemon::config::Config;
use vett_launch::{Attached, Mode, Request, refs, terminal};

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
    mode: &'static str,
    effort: Option<&'a str>,
    model: Option<&'a str>,
    terminal: &'static str,
    /// The terminal program and its arguments.
    argv: Vec<String>,
    /// The command run in the window.
    claude: Vec<String>,
    /// `@` references attached with `--file`.
    files: Vec<String>,
    pid: u32,
    /// Whether the daemon recorded the launch (`task.launched`).
    recorded: bool,
    warnings: Vec<String>,
    /// The agent's suggestion, when the task was created with `--base auto`.
    #[serde(skip_serializing_if = "Option::is_none")]
    suggested_base: Option<&'a SuggestBaseDto>,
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
    run_with(ctx, task, project, opts, None).await
}

/// [`run`], with the base suggestion the task was created from in the `--json` document.
pub async fn run_with(
    ctx: &Ctx,
    task: &TaskDto,
    project: Option<String>,
    opts: LaunchArgs,
    suggested_base: Option<&SuggestBaseDto>,
) -> CmdResult {
    let config = Config::load(&ctx.paths.config_file())
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, format!("{e:#}")))?;
    // The project's launch profile, apps and context files; flags override the profile.
    let settings = apps::settings(ctx, Some(&task.project_id)).await;
    let launch = Profile::of(settings.as_ref(), &opts)?;
    let term = choose_terminal(settings.as_ref(), &config)?;
    let mode = Mode::parse(&launch.mode).ok_or_else(|| usage("unknown --mode"))?;
    let tty = std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal();
    let asks =
        vett_launch::confirmations(mode, tty, opts.yes, opts.i_understand_bypass).map_err(usage)?;

    let context = if opts.no_context {
        Vec::new()
    } else {
        settings
            .as_ref()
            .and_then(|s| s.get("context.launch"))
            .map(vett_api::SettingDto::files)
            .unwrap_or_default()
    };
    let (worktree, attached, prompt, warnings) = gather(ctx, task, &opts, &context, tty).await?;

    let req = Request {
        task: task.slug.clone(),
        worktree: worktree.clone(),
        prompt,
        attached,
        mode,
        effort: launch.effort.clone(),
        model: launch.model.clone(),
        claude: config
            .agents
            .claude
            .clone()
            .unwrap_or_else(|| PathBuf::from("claude")),
    };
    ask(asks, mode, &task.slug, term.kind.name())?;

    let plan = vett_launch::plan(&req, &term, &ctx.paths.launchers());
    let pid = vett_launch::spawn(&plan).map_err(|e| {
        ErrorBody::new(
            ErrorCode::DependencyMissing,
            format!("cannot start {}: {e}", plan.terminal.program.display()),
        )
        .with_hint(terminal::TerminalError::NoneFound.hint())
    })?;

    let recorded = ctx
        .client
        .post_query::<_, _, TaskDto>(
            &routes::task_launched(&task.id),
            &TaskQuery { project },
            &TaskLaunchedReq {
                mode: mode.as_str().to_string(),
                effort: launch.effort.clone(),
                terminal: term.kind.name().to_string(),
            },
        )
        .await;
    if let Err(e) = &recorded {
        eprintln!("warning: the window is open, but the daemon did not record the launch: {e}");
    }
    let lossy = |v: &[std::ffi::OsString]| -> Vec<String> {
        v.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    };
    if ctx.json {
        let mut argv = vec![plan.terminal.program.to_string_lossy().into_owned()];
        argv.extend(lossy(&plan.args));
        output::print_json(&Launched {
            task: &task.slug,
            project: &task.project,
            worktree: &task.worktree,
            mode: mode.as_str(),
            effort: launch.effort.as_deref(),
            model: launch.model.as_deref(),
            terminal: term.kind.name(),
            argv,
            claude: lossy(&plan.claude),
            files: req.attached.iter().map(|a| a.mention.clone()).collect(),
            pid,
            recorded: recorded.is_ok(),
            warnings,
            suggested_base,
        });
    } else {
        out!(
            "Launched claude ({}) for {} in a new {} window",
            mode.as_str(),
            task.slug,
            term.kind.name()
        );
        out!("  worktree: {}", task.worktree);
    }
    Ok(())
}

/// `apps.terminal`, else `$TERMINAL`, else the first terminal found. A value the daemon took
/// from the config file is read fresh from the file here.
fn choose_terminal(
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

/// The launch's mode, effort and model: the flags, else the project's `agent.launch.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub mode: String,
    pub effort: Option<String>,
    pub model: Option<String>,
}

impl Profile {
    pub fn of(settings: Option<&SettingsDto>, opts: &LaunchArgs) -> Result<Self, ErrorBody> {
        if let Some(agent) = &opts.agent
            && agent != "claude"
        {
            return Err(usage(format!("--agent {agent}: the only agent is claude")));
        }
        let text = |key: &str| apps::text(settings, key);
        Ok(Self {
            mode: opts
                .mode
                .clone()
                .or_else(|| text("agent.launch.permission_mode"))
                .unwrap_or_else(|| "default".to_string()),
            effort: opts.effort.clone().or_else(|| text("agent.launch.effort")),
            model: opts.model.clone().or_else(|| text("agent.launch.model")),
        })
    }
}

/// Asks what `asks` says must be asked; an answer other than yes stops the launch.
fn ask(
    asks: vett_launch::Confirmations,
    mode: Mode,
    slug: &str,
    terminal: &str,
) -> Result<(), ErrorBody> {
    if asks.launch
        && !confirm(&format!(
            "Open claude ({}) for {} in {}?",
            mode.as_str(),
            slug,
            terminal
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

/// The worktree, attached files (the `context` files of the project first, relative to the
/// worktree), prompt and warnings about the prompt's references.
async fn gather(
    ctx: &Ctx,
    task: &TaskDto,
    opts: &LaunchArgs,
    context: &[String],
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
    let mut warnings: Vec<String> = Vec::new();
    for file in context {
        if worktree.join(file).exists() {
            let a = refs::attach(&worktree, &worktree, std::path::Path::new(file));
            if !attached.contains(&a) {
                attached.push(a);
            }
        } else {
            warnings.push(format!(
                "context file {file} does not exist in the worktree; not attached"
            ));
        }
    }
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
    warnings.extend(
        refs::missing(&worktree, &prompt)
            .into_iter()
            .map(|r| format!("@{r} does not exist in the worktree; passed on as written")),
    );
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

fn strip_comments(text: &str) -> String {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn confirm(question: &str) -> bool {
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

    fn settings(values: &[(&str, &str)]) -> SettingsDto {
        SettingsDto {
            scope: "p".into(),
            project_id: None,
            project_root: None,
            settings: values
                .iter()
                .map(|(k, v)| vett_api::SettingDto {
                    key: (*k).into(),
                    section: "agents".into(),
                    kind: "text".into(),
                    value: serde_json::Value::from(*v),
                    source: "project".into(),
                    from_config: false,
                    inherited: serde_json::Value::Null,
                    inherited_source: "system".into(),
                    default: serde_json::Value::Null,
                    default_hint: None,
                    choices: Vec::new(),
                    min: None,
                    max: None,
                    description: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_launch_profile_fills_what_the_flags_leave_out() {
        let s = settings(&[
            ("agent.launch.permission_mode", "plan"),
            ("agent.launch.effort", "high"),
            ("agent.launch.model", "opus"),
        ]);
        let p = Profile::of(Some(&s), &LaunchArgs::default()).unwrap();
        assert_eq!(p.mode, "plan");
        assert_eq!(p.effort.as_deref(), Some("high"));
        assert_eq!(p.model.as_deref(), Some("opus"));
        let mut opts = LaunchArgs {
            mode: Some("acceptEdits".into()),
            ..LaunchArgs::default()
        };
        opts.model = Some("sonnet".into());
        opts.effort = Some("max".into());
        let p = Profile::of(Some(&s), &opts).unwrap();
        assert_eq!(
            (p.mode.as_str(), p.effort.as_deref(), p.model.as_deref()),
            ("acceptEdits", Some("max"), Some("sonnet"))
        );
        let p = Profile::of(None, &LaunchArgs::default()).unwrap();
        assert_eq!(
            (p.mode.as_str(), p.effort, p.model),
            ("default", None, None)
        );
        opts.agent = Some("codex".into());
        assert!(Profile::of(None, &opts).is_err());
    }
}
