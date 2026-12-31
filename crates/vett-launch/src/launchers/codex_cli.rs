//! The Codex CLI's command line.

use super::terminal_agent::{AgentArgs, TerminalAgent};
use crate::Mode;
use crate::launcher::{LaunchInput, LauncherCapabilities, PromptDelivery};

pub const CODEX: TerminalAgent = TerminalAgent {
    agent: "codex",
    description: "OpenAI Codex CLI in a new terminal window",
    install: "install the Codex CLI (`npm i -g @openai/codex`)",
    capabilities: LauncherCapabilities {
        prompt_delivery: PromptDelivery::Paste,
        ..LauncherCapabilities::TERMINAL
    },
    args,
};

/// Maps `vett_launch::Mode` to Codex CLI approval/sandbox flags.
fn codex_mode_args(mode: Mode) -> Vec<String> {
    match mode {
        Mode::Plan => vec![
            "--ask-for-approval".into(),
            "on-request".into(),
            "--sandbox".into(),
            "read-only".into(),
        ],
        Mode::Default => Vec::new(),
        // `--full-auto` was these two flags; newer versions of codex refuse it.
        Mode::AcceptEdits | Mode::Auto => vec![
            "--ask-for-approval".into(),
            "on-request".into(),
            "--sandbox".into(),
            "workspace-write".into(),
        ],
        Mode::DontAsk => vec![
            "--ask-for-approval".into(),
            "never".into(),
            "--sandbox".into(),
            "workspace-write".into(),
        ],
        Mode::BypassPermissions => vec!["--dangerously-bypass-approvals-and-sandbox".into()],
    }
}

/// `[mode flags] [-c model_reasoning_effort=E] [--model M] [--add-dir D]... [-- PROMPT]`.
fn args(input: &LaunchInput) -> AgentArgs {
    let mut a = AgentArgs::default();
    a.args
        .extend(codex_mode_args(input.mode).into_iter().map(Into::into));
    if let Some(effort) = &input.effort {
        let mapped = if effort == "max" {
            let why = "codex has no `max` reasoning effort; using `xhigh`";
            a.warnings.push(why.to_string());
            "xhigh"
        } else {
            effort.as_str()
        };
        a.arg("-c");
        a.arg(format!("model_reasoning_effort={mapped}"));
    }
    a.option("--model", input.model.as_ref());
    a.dirs("--add-dir", input);
    // An argument would be sent at once, and `developer_instructions` would replace the
    // person's own.
    a.paste(input.noted_prompt());
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::{LaunchEnv, LaunchError, Launcher};
    use crate::launchers::terminal_agent::AgentCommand;
    use crate::refs::Attached;
    use crate::terminal::{Kind, Terminal};
    use std::path::PathBuf;

    fn sample_input(codex_bin: PathBuf) -> LaunchInput {
        LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix-login"),
            workspace: None,
            prompt: "fix auth".into(),
            attached: vec![Attached {
                mention: "@/etc/x.conf".into(),
                add_dir: Some(PathBuf::from("/etc")),
            }],
            mode: Mode::Auto,
            effort: Some("max".into()),
            model: Some("o3".into()),
            persona: Some("Be concise.".into()),
            note: Some("You are on a task.".into()),
            env: LaunchEnv {
                terminal: Some(Terminal {
                    kind: Kind::Kitty,
                    program: PathBuf::from("kitty"),
                }),
                programs: [("codex".to_owned(), codex_bin)].into(),
                ..LaunchEnv::default()
            },
        }
    }

    #[test]
    fn codex_argv_maps_mode_effort_model_dirs_and_prompt() {
        let input = sample_input(PathBuf::from("codex"));
        let AgentCommand {
            argv,
            warnings,
            paste,
        } = CODEX.command(&input);
        let strs: Vec<String> = argv
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            strs,
            [
                "codex",
                "--ask-for-approval",
                "on-request",
                "--sandbox",
                "workspace-write",
                "-c",
                "model_reasoning_effort=xhigh",
                "--model",
                "o3",
                "--add-dir",
                "/etc",
            ]
        );
        assert_eq!(
            paste.as_deref(),
            Some("You are on a task.\n\n## Persona\n\nBe concise.\n\nfix auth\n\n@/etc/x.conf")
        );
        assert!(warnings.iter().any(|w| w.contains("xhigh")));
    }

    #[test]
    fn missing_codex_binary_returns_dependency_missing() {
        let input = sample_input(PathBuf::from("definitely-not-installed-codex-xyz"));
        let err = CODEX.prepare(&input).unwrap_err();
        assert!(matches!(err, LaunchError::DependencyMissing { .. }));
        assert!(err.hint().unwrap().contains("@openai/codex"));
    }

    #[test]
    fn prepare_succeeds_when_codex_binary_exists() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("codex");
        std::fs::write(&fake, "#!/bin/sh\n").unwrap();
        let input = sample_input(fake.clone());
        let prepared = CODEX.prepare(&input).unwrap();
        assert_eq!(prepared.launcher, "codex");
        assert_eq!(prepared.target, "kitty");
        assert_eq!(prepared.prompt_delivery, PromptDelivery::Paste);
        assert_eq!(prepared.agent_argv[0], fake.to_string_lossy());
    }
}
