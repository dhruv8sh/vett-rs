//! Claude Code CLI launcher in a new terminal window.

use std::ffi::OsString;
use std::path::Path;

use crate::launcher::{
    LaunchEnv, LaunchError, LaunchInput, LaunchStep, Launcher, LauncherCapabilities,
    LauncherSource, PreparedLaunch, PromptDelivery,
};
use crate::{MAX_PROMPT_BYTES, PromptTooLong, Request, TASK_VAR, build_plan, claude_argv};

static CAPS: LauncherCapabilities = LauncherCapabilities {
    interactive: true,
    headless: false,
    prompt_delivery: PromptDelivery::CliArg,
    supports_mode: true,
    supports_effort: true,
    supports_model: true,
    supports_persona: true,
    supports_add_dir: true,
};

pub struct ClaudeCliLauncher;

impl Launcher for ClaudeCliLauncher {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn description(&self) -> &'static str {
        "Claude Code CLI in a new terminal window"
    }

    fn source(&self) -> LauncherSource {
        LauncherSource::Builtin
    }

    fn capabilities(&self) -> &LauncherCapabilities {
        &CAPS
    }

    fn availability(&self, env: &LaunchEnv) -> Result<(), String> {
        if let Some(err) = &env.terminal_error {
            return Err(err.to_string());
        }
        if env.terminal.is_none() {
            return Err("no terminal configured or found on PATH".to_string());
        }
        check_program(&env.claude_bin)
    }

    fn prepare(&self, input: &LaunchInput) -> Result<PreparedLaunch, LaunchError> {
        let Some(terminal) = &input.env.terminal else {
            return Err(LaunchError::Terminal(
                input
                    .env
                    .terminal_error
                    .clone()
                    .unwrap_or(crate::terminal::TerminalError::NoneFound),
            ));
        };
        let prompt_len = input.full_prompt().len();
        if prompt_len > MAX_PROMPT_BYTES {
            return Err(PromptTooLong { size: prompt_len }.into());
        }

        let req = Request {
            task: input.task.clone(),
            worktree: input.worktree.clone(),
            prompt: input.prompt.clone(),
            attached: input.attached.clone(),
            mode: input.mode,
            effort: input.effort.clone(),
            model: input.model.clone(),
            persona: input.persona.clone(),
            claude: input.env.claude_bin.clone(),
        };
        let claude = claude_argv(&req);
        let mut tagged: Vec<OsString> =
            vec!["env".into(), format!("{TASK_VAR}={}", input.task).into()];
        tagged.extend(claude.iter().cloned());
        let plan = build_plan(
            &input.worktree,
            &input.title(),
            tagged,
            claude.clone(),
            terminal,
            &input.env.script_dir,
        );

        let mut full_cmd = vec![plan.terminal.program.to_string_lossy().into_owned()];
        full_cmd.extend(plan.args.iter().map(|a| a.to_string_lossy().into_owned()));
        let agent_argv: Vec<String> = claude
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        let prompt_delivery = if input.full_prompt().is_empty() {
            PromptDelivery::None
        } else {
            PromptDelivery::CliArg
        };

        Ok(PreparedLaunch {
            launcher: self.id().to_string(),
            target: terminal.kind.name().to_string(),
            prompt_delivery,
            commands: vec![full_cmd],
            warnings: Vec::new(),
            steps: vec![LaunchStep::SpawnTerminal(plan)],
            agent_argv,
        })
    }
}

pub(crate) fn check_program(program: &Path) -> Result<(), String> {
    if program.components().count() > 1 {
        if program.is_file() {
            return Ok(());
        }
        return Err(format!("`{}` does not exist", program.display()));
    }
    which::which(program)
        .map(|_| ())
        .map_err(|_| format!("`{}` not found on PATH", program.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Kind, Terminal};
    use std::path::PathBuf;

    #[test]
    fn claude_launcher_matches_legacy_plan() {
        let terminal = Terminal {
            kind: Kind::Kitty,
            program: PathBuf::from("kitty"),
        };
        let input = LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix-login"),
            prompt: "hello".into(),
            attached: Vec::new(),
            mode: crate::Mode::Plan,
            effort: Some("high".into()),
            model: Some("opus".into()),
            persona: None,
            env: LaunchEnv {
                terminal: Some(terminal),
                script_dir: PathBuf::from("/data/launchers"),
                ..LaunchEnv::default()
            },
        };
        let prepared = ClaudeCliLauncher.prepare(&input).unwrap();
        assert_eq!(prepared.launcher, "claude");
        assert_eq!(prepared.target, "kitty");
        assert_eq!(prepared.prompt_delivery, PromptDelivery::CliArg);
        assert_eq!(
            prepared.agent_argv,
            [
                "claude",
                "--permission-mode",
                "plan",
                "--effort",
                "high",
                "--model",
                "opus",
                "--",
                "hello"
            ]
        );
    }
}
