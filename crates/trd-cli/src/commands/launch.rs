//! `trd task launch` and `trd task new --launch`: an interactive Claude Code session for a
//! task, in a new terminal window. The window is opened here (this process has the desktop
//! session's environment); the daemon only records the launch.

use std::io::IsTerminal;
use std::path::PathBuf;

use serde::Serialize;
use trd_api::{ErrorBody, ErrorCode, SuggestBaseDto, TaskDto, TaskLaunchedReq, TaskQuery, routes};
use trd_daemon::config::Config;
use trd_launch::{Attached, Mode, Request, refs, terminal};

use super::{CmdResult, cwd};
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
    let term = terminal::choose_here(config.terminal.command.as_deref()).map_err(|e| {
        ErrorBody::new(ErrorCode::DependencyMissing, e.to_string()).with_hint(format!(
            "{} ({})",
            e.hint(),
            ctx.paths.config_file().display()
        ))
    })?;
    let mode = Mode::parse(opts.mode.as_deref().unwrap_or("default"))
        .ok_or_else(|| usage("unknown --mode"))?;
    let tty = std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal();
    let asks =
        trd_launch::confirmations(mode, tty, opts.yes, opts.i_understand_bypass).map_err(usage)?;

    let (worktree, attached, prompt, warnings) = gather(task, &opts, tty)?;

    let req = Request {
        task: task.slug.clone(),
        worktree: worktree.clone(),
        prompt,
        attached,
        mode,
        effort: opts.effort.clone(),
        claude: config
            .agents
            .claude
            .clone()
            .unwrap_or_else(|| PathBuf::from("claude")),
    };
    ask(asks, mode, &task.slug, term.kind.name())?;

    let plan = trd_launch::plan(&req, &term, &ctx.paths.launchers());
    let pid = trd_launch::spawn(&plan).map_err(|e| {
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
                effort: opts.effort.clone(),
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
            effort: opts.effort.as_deref(),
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

/// Asks what `asks` says must be asked; an answer other than yes stops the launch.
fn ask(
    asks: trd_launch::Confirmations,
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

/// The worktree, attached files, prompt and warnings about the prompt's references.
fn gather(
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
        attached.push(refs::attach(&worktree, &here, file));
    }

    let prompt = match (&opts.prompt, &opts.prompt_file) {
        (Some(p), _) => p.clone(),
        (None, Some(f)) => std::fs::read_to_string(f).map_err(|e| {
            ErrorBody::new(
                ErrorCode::Invalid,
                format!("cannot read {}: {e}", f.display()),
            )
        })?,
        (None, None) if tty => edit_prompt(task, &attached)?,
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

/// Opens `$EDITOR` on a file for the prompt; comment lines (`#`) are dropped.
fn edit_prompt(task: &TaskDto, attached: &[Attached]) -> Result<String, ErrorBody> {
    let file = tempfile::Builder::new()
        .prefix("trd-prompt-")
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
    super::review::run_editor(file.path())?;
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
        assert_eq!(crate::cli::EFFORTS, trd_launch::EFFORTS);
    }
}
