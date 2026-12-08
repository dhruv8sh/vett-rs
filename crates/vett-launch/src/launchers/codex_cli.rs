//! `OpenAI` Codex CLI launcher in a new terminal window.

use std::ffi::OsString;
use std::path::Path;

use crate::launcher::{
    LaunchEnv, LaunchError, LaunchInput, LaunchStep, Launcher, LauncherCapabilities,
    LauncherSource, PreparedLaunch, PromptDelivery,
};
use crate::launchers::claude_cli::check_program;
use crate::{MAX_PROMPT_BYTES, Mode, PromptTooLong, TASK_VAR, build_plan};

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

pub struct CodexCliLauncher;

/// Maps `vett_launch::Mode` to Codex CLI approval/sandbox flags.
pub fn codex_mode_args(mode: Mode) -> Vec<String> {
    match mode {
        Mode::Plan => vec![
            "--ask-for-approval".into(),
            "on-request".into(),
            "--sandbox".into(),
            "read-only".into(),
        ],
        Mode::Default => Vec::new(),
        Mode::AcceptEdits => vec![
            "--ask-for-approval".into(),
            "on-request".into(),
            "--sandbox".into(),
            "workspace-write".into(),
        ],
        Mode::Auto => vec!["--full-auto".into()],
        Mode::DontAsk => vec![
            "--ask-for-approval".into(),
            "never".into(),
            "--sandbox".into(),
            "workspace-write".into(),
        ],
        Mode::BypassPermissions => vec!["--dangerously-bypass-approvals-and-sandbox".into()],
    }
}

/// Builds `codex [mode flags] [-c model_reasoning_effort=E] [--model M] [--add-dir D]... [-- PROMPT]`.
pub fn codex_argv(input: &LaunchInput, codex_bin: &Path) -> (Vec<OsString>, Vec<String>) {
    let mut argv: Vec<OsString> = vec![codex_bin.as_os_str().to_owned()];
    let mut warnings = Vec::new();
    argv.extend(codex_mode_args(input.mode).into_iter().map(OsString::from));
    if let Some(effort) = &input.effort {
        let mapped = if effort == "max" {
            warnings.push("codex has no `max` reasoning effort; using `xhigh`".to_string());
            "xhigh"
        } else {
            effort.as_str()
        };
        argv.push("-c".into());
        argv.push(format!("model_reasoning_effort={mapped}").into());
    }
    if let Some(model) = &input.model {
        argv.push("--model".into());
        argv.push(model.into());
    }
    let mut dirs: Vec<&Path> = Vec::new();
    for dir in input.attached.iter().filter_map(|a| a.add_dir.as_deref()) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for dir in dirs {
        argv.push("--add-dir".into());
        argv.push(dir.as_os_str().to_owned());
    }
    let prompt = input.full_prompt();
    if !prompt.is_empty() {
        argv.push("--".into());
        argv.push(prompt.into());
    }
    (argv, warnings)
}

impl Launcher for CodexCliLauncher {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn description(&self) -> &'static str {
        "OpenAI Codex CLI in a new terminal window"
    }

    fn source(&self) -> LauncherSource {
        LauncherSource::Builtin
    }

    fn capabilities(&self) -> &LauncherCapabilities {
        &CAPS
    }

    fn availability(&self, env: &LaunchEnv) -> Result<(), String> {
        check_program(&env.codex_bin)?;
        if let Some(err) = &env.terminal_error {
            return Err(err.to_string());
        }
        if env.terminal.is_none() {
            return Err("no terminal configured or found on PATH".to_string());
        }
        Ok(())
    }

    fn prepare(&self, input: &LaunchInput) -> Result<PreparedLaunch, LaunchError> {
        if let Err(msg) = check_program(&input.env.codex_bin) {
            return Err(LaunchError::DependencyMissing {
                message: format!("cannot launch codex: {msg}"),
                hint: Some(
                    "install the Codex CLI (`npm i -g @openai/codex`) or set `[agents] codex` in config.toml"
                        .to_string(),
                ),
            });
        }
        let Some(terminal) = &input.env.terminal else {
            return Err(LaunchError::Terminal(
                input
                    .env
                    .terminal_error
                    .clone()
                    .unwrap_or(crate::terminal::TerminalError::NoneFound),
            ));
        };
        let prompt = input.full_prompt();
        if prompt.len() > MAX_PROMPT_BYTES {
            return Err(PromptTooLong { size: prompt.len() }.into());
        }

        let (codex, warnings) = codex_argv(input, &input.env.codex_bin);
        let mut tagged: Vec<OsString> =
            vec!["env".into(), format!("{TASK_VAR}={}", input.task).into()];
        tagged.extend(codex.iter().cloned());
        let plan = build_plan(
            &input.worktree,
            &input.title(),
            tagged,
            codex.clone(),
            terminal,
            &input.env.script_dir,
        );

        let mut full_cmd = vec![plan.terminal.program.to_string_lossy().into_owned()];
        full_cmd.extend(plan.args.iter().map(|a| a.to_string_lossy().into_owned()));
        let agent_argv: Vec<String> = codex
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        let prompt_delivery = if prompt.is_empty() {
            PromptDelivery::None
        } else {
            PromptDelivery::CliArg
        };

        Ok(PreparedLaunch {
            launcher: self.id().to_string(),
            target: terminal.kind.name().to_string(),
            prompt_delivery,
            commands: vec![full_cmd],
            warnings,
            steps: vec![LaunchStep::SpawnTerminal(plan)],
            agent_argv,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refs::Attached;
    use crate::terminal::{Kind, Terminal};
    use std::path::PathBuf;

    fn sample_input(codex_bin: PathBuf) -> LaunchInput {
        LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix-login"),
            prompt: "fix auth".into(),
            attached: vec![Attached {
                mention: "@/etc/x.conf".into(),
                add_dir: Some(PathBuf::from("/etc")),
            }],
            mode: Mode::Auto,
            effort: Some("max".into()),
            model: Some("o3".into()),
            persona: Some("Be concise.".into()),
            env: LaunchEnv {
                terminal: Some(Terminal {
                    kind: Kind::Kitty,
                    program: PathBuf::from("kitty"),
                }),
                codex_bin,
                ..LaunchEnv::default()
            },
        }
    }

    #[test]
    fn codex_argv_maps_mode_effort_model_dirs_and_prompt() {
        let input = sample_input(PathBuf::from("codex"));
        let (argv, warnings) = codex_argv(&input, Path::new("codex"));
        let strs: Vec<String> = argv
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            strs[..8],
            [
                "codex",
                "--full-auto",
                "-c",
                "model_reasoning_effort=xhigh",
                "--model",
                "o3",
                "--add-dir",
                "/etc",
            ]
        );
        assert_eq!(strs[8], "--");
        assert!(strs[9].starts_with("## Persona\n\nBe concise.\n\nfix auth"));
        assert!(warnings.iter().any(|w| w.contains("xhigh")));
    }

    #[test]
    fn missing_codex_binary_returns_dependency_missing() {
        let input = sample_input(PathBuf::from("definitely-not-installed-codex-xyz"));
        let err = CodexCliLauncher.prepare(&input).unwrap_err();
        assert!(matches!(err, LaunchError::DependencyMissing { .. }));
        assert!(err.hint().unwrap().contains("@openai/codex"));
    }

    #[test]
    fn prepare_succeeds_when_codex_binary_exists() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("codex");
        std::fs::write(&fake, "#!/bin/sh\n").unwrap();
        let input = sample_input(fake.clone());
        let prepared = CodexCliLauncher.prepare(&input).unwrap();
        assert_eq!(prepared.launcher, "codex");
        assert_eq!(prepared.target, "kitty");
        assert_eq!(prepared.prompt_delivery, PromptDelivery::CliArg);
        assert_eq!(prepared.agent_argv[0], fake.to_string_lossy());
    }
}
