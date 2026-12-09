//! VS Code extension launchers (`vscode-claude` and `vscode-codex`).

use std::ffi::OsString;
use std::path::Path;

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

use crate::launcher::{
    LaunchEnv, LaunchError, LaunchInput, LaunchStep, Launcher, LauncherCapabilities,
    LauncherSource, PreparedLaunch, PromptDelivery,
};
use crate::launchers::claude_cli::check_program;
use crate::{Mode, TASK_VAR};

/// Maximum encoded URI length before falling back to clipboard delivery for `vscode-claude`.
const MAX_URI_BYTES: usize = 8192;

static VSCODE_CLAUDE_CAPS: LauncherCapabilities = LauncherCapabilities {
    interactive: true,
    headless: false,
    prompt_delivery: PromptDelivery::DeepLink,
    supports_mode: false,
    supports_effort: false,
    supports_model: false,
    supports_persona: true,
    supports_add_dir: false,
};

static VSCODE_CODEX_CAPS: LauncherCapabilities = LauncherCapabilities {
    interactive: true,
    headless: false,
    prompt_delivery: PromptDelivery::Clipboard,
    supports_mode: false,
    supports_effort: false,
    supports_model: false,
    supports_persona: true,
    supports_add_dir: false,
};

/// Parameterized launcher for a VS Code extension chat window.
pub struct VscodeLauncher {
    pub id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub extension_id: &'static str,
    pub uri_path: &'static str,
    pub supports_prompt_query: bool,
}

/// Built-in launcher for VS Code + the Claude Code extension (`anthropic.claude-code`).
pub fn vscode_claude() -> VscodeLauncher {
    VscodeLauncher {
        id: "vscode-claude",
        display_name: "Claude Code",
        description: "VS Code with the Claude Code extension (anthropic.claude-code)",
        extension_id: "anthropic.claude-code",
        uri_path: "open",
        supports_prompt_query: true,
    }
}

/// Built-in launcher for VS Code + the Codex extension (`openai.chatgpt`).
pub fn vscode_codex() -> VscodeLauncher {
    VscodeLauncher {
        id: "vscode-codex",
        display_name: "Codex",
        description: "VS Code with the OpenAI Codex extension (openai.chatgpt)",
        extension_id: "openai.chatgpt",
        uri_path: "open",
        supports_prompt_query: false,
    }
}

/// Derives the URL scheme (`vscode`, `cursor`, `vscode-insiders`, `vscodium`) from `apps.vscode`.
fn uri_scheme(program: &str) -> &'static str {
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    if name.contains("cursor") {
        "cursor"
    } else if name.contains("insiders") {
        "vscode-insiders"
    } else if name.contains("codium") {
        "vscodium"
    } else {
        "vscode"
    }
}

fn split_vscode(cmd: &str) -> Result<(String, Vec<String>), String> {
    let mut words = shlex::split(cmd)
        .filter(|w| !w.is_empty())
        .ok_or_else(|| format!("`apps.vscode` command `{cmd}` is empty or badly quoted"))?;
    let prog = words.remove(0);
    Ok((prog, words))
}

impl VscodeLauncher {
    fn base_uri(&self, program: &str) -> String {
        let scheme = uri_scheme(program);
        format!("{scheme}://{}/{}", self.extension_id, self.uri_path)
    }

    fn build_uri(&self, program: &str, prompt: &str) -> (String, bool) {
        let base_uri = self.base_uri(program);
        if prompt.is_empty() {
            return (base_uri, false);
        }
        if self.supports_prompt_query {
            let encoded = utf8_percent_encode(prompt, NON_ALPHANUMERIC).to_string();
            let candidate = format!("{base_uri}?prompt={encoded}");
            if candidate.len() <= MAX_URI_BYTES {
                return (candidate, false);
            }
        }
        (base_uri, true)
    }

    fn ignored_flag_warnings(&self, input: &LaunchInput) -> Vec<String> {
        let mut ignored = Vec::new();
        if input.mode != Mode::Default {
            ignored.push(format!("mode={}", input.mode.as_str()));
        }
        if let Some(effort) = &input.effort {
            ignored.push(format!("effort={effort}"));
        }
        if let Some(model) = &input.model {
            ignored.push(format!("model={model}"));
        }
        if ignored.is_empty() {
            Vec::new()
        } else {
            vec![format!(
                "{} ignores mode/effort/model settings ({}); configure them inside the {} extension",
                self.id,
                ignored.join(", "),
                self.display_name
            )]
        }
    }
}

impl Launcher for VscodeLauncher {
    fn id(&self) -> &str {
        self.id
    }

    fn description(&self) -> &str {
        self.description
    }

    fn source(&self) -> LauncherSource {
        LauncherSource::Builtin
    }

    fn capabilities(&self) -> &LauncherCapabilities {
        if self.supports_prompt_query {
            &VSCODE_CLAUDE_CAPS
        } else {
            &VSCODE_CODEX_CAPS
        }
    }

    fn availability(&self, env: &LaunchEnv) -> Result<(), String> {
        let (prog, _) = split_vscode(&env.vscode_cmd)?;
        check_program(Path::new(&prog))
    }

    fn prepare(&self, input: &LaunchInput) -> Result<PreparedLaunch, LaunchError> {
        let (prog, extra) =
            split_vscode(&input.env.vscode_cmd).map_err(|message| LaunchError::Invalid {
                message,
                hint: Some("set `apps.vscode` to a valid CLI command, e.g. `code`".to_string()),
            })?;
        if let Err(msg) = check_program(Path::new(&prog)) {
            return Err(LaunchError::DependencyMissing {
                message: format!("cannot open VS Code ({msg})"),
                hint: Some(
                    "install the `code` CLI in PATH (VS Code: Shell Command: Install 'code' command in PATH) or set `apps.vscode`"
                        .to_string(),
                ),
            });
        }

        let mut warnings = self.ignored_flag_warnings(input);
        // `code --open-url` takes no folder: VS Code hands the URI to its last focused
        // window, which is the new worktree's only if it has opened and kept focus.
        warnings.push(format!(
            "{} opens its deep link in the last focused VS Code window; check it is {}'s",
            self.id, input.task
        ));
        let open_dir = input.workspace.as_deref().unwrap_or(&input.worktree);
        let mut code_args: Vec<OsString> = extra.iter().map(OsString::from).collect();
        code_args.push(open_dir.as_os_str().to_owned());

        let mut code_cmd = vec![prog.clone()];
        code_cmd.extend(code_args.iter().map(|a| a.to_string_lossy().into_owned()));

        let prompt = input.full_prompt();
        let (uri, use_clipboard) = self.build_uri(&prog, &prompt);

        let mut steps = vec![
            LaunchStep::RunCommand {
                program: prog.clone().into(),
                args: code_args,
                cwd: open_dir.to_path_buf(),
                env: vec![(TASK_VAR.to_string(), input.task.clone())],
            },
            LaunchStep::DelayMs(input.env.uri_delay_ms),
        ];

        let mut open_url_args: Vec<OsString> = extra.into_iter().map(OsString::from).collect();
        open_url_args.push(OsString::from("--open-url"));
        open_url_args.push(OsString::from(&uri));
        let mut url_cmd = vec![prog.clone()];
        url_cmd.extend(
            open_url_args
                .iter()
                .map(|a| a.to_string_lossy().into_owned()),
        );
        steps.push(LaunchStep::RunCommand {
            program: prog.clone().into(),
            args: open_url_args,
            cwd: open_dir.to_path_buf(),
            env: Vec::new(),
        });

        let prompt_delivery = if prompt.is_empty() {
            PromptDelivery::None
        } else if use_clipboard {
            steps.push(LaunchStep::CopyClipboard {
                text: prompt,
                task: input.task.clone(),
                notice: format!(
                    "Copied prompt to clipboard — paste it into the {} chat window in VS Code",
                    self.display_name
                ),
            });
            PromptDelivery::Clipboard
        } else {
            PromptDelivery::DeepLink
        };

        let scheme = uri_scheme(&prog);
        Ok(PreparedLaunch {
            launcher: self.id.to_string(),
            target: format!("{scheme} ({})", self.extension_id),
            prompt_delivery,
            commands: vec![code_cmd, url_cmd],
            warnings,
            steps,
            agent_argv: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn vscode_codex_opens_worktree_triggers_uri_and_copies_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let fake_code = dir.path().join("code");
        std::fs::write(&fake_code, "#!/bin/sh\n").unwrap();

        let input = LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix-login"),
            workspace: None,
            prompt: "implement login".into(),
            attached: Vec::new(),
            mode: Mode::Plan,
            effort: Some("high".into()),
            model: None,
            persona: None,
            env: LaunchEnv {
                vscode_cmd: fake_code.display().to_string(),
                uri_delay_ms: 0,
                browser_cmd: Some("firefox".into()),
                ..LaunchEnv::default()
            },
        };
        let prepared = vscode_codex().prepare(&input).unwrap();
        assert_eq!(prepared.launcher, "vscode-codex");
        assert_eq!(prepared.target, "vscode (openai.chatgpt)");
        assert_eq!(prepared.prompt_delivery, PromptDelivery::Clipboard);
        assert_eq!(prepared.steps.len(), 4);
        assert!(matches!(
            &prepared.steps[2],
            LaunchStep::RunCommand { args, .. }
                if args == &[OsString::from("--open-url"), OsString::from("vscode://openai.chatgpt/open")]
        ));
        assert!(matches!(
            &prepared.steps[3],
            LaunchStep::CopyClipboard { text, .. } if text == "implement login"
        ));
        assert!(prepared.warnings[0].contains("mode=plan"));
        assert!(prepared.warnings[0].contains("effort=high"));
    }

    #[test]
    fn vscode_claude_passes_prompt_in_deep_link_uri() {
        let dir = tempfile::tempdir().unwrap();
        let fake_cursor = dir.path().join("cursor");
        std::fs::write(&fake_cursor, "#!/bin/sh\n").unwrap();

        let input = LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix-login"),
            workspace: None,
            prompt: "fix login".into(),
            attached: Vec::new(),
            mode: Mode::Default,
            effort: None,
            model: None,
            persona: None,
            env: LaunchEnv {
                vscode_cmd: fake_cursor.display().to_string(),
                uri_delay_ms: 0,
                browser_cmd: Some("firefox".into()),
                ..LaunchEnv::default()
            },
        };
        let prepared = vscode_claude().prepare(&input).unwrap();
        assert_eq!(prepared.target, "cursor (anthropic.claude-code)");
        assert_eq!(prepared.prompt_delivery, PromptDelivery::DeepLink);
        assert_eq!(prepared.steps.len(), 3);
        assert!(matches!(
            &prepared.steps[2],
            LaunchStep::RunCommand { args, .. }
                if args == &[
                    OsString::from("--open-url"),
                    OsString::from("cursor://anthropic.claude-code/open?prompt=fix%20login")
                ]
        ));
    }

    #[test]
    fn missing_vscode_binary_fails_with_hint() {
        let input = LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix-login"),
            workspace: None,
            prompt: "hi".into(),
            attached: Vec::new(),
            mode: Mode::Default,
            effort: None,
            model: None,
            persona: None,
            env: LaunchEnv {
                vscode_cmd: "definitely-not-installed-code-xyz".into(),
                ..LaunchEnv::default()
            },
        };
        let err = vscode_codex().prepare(&input).unwrap_err();
        assert!(matches!(err, LaunchError::DependencyMissing { .. }));
        assert!(err.hint().unwrap().contains("apps.vscode"));
    }

    #[test]
    fn vscode_opened_at_project_root_points_prompt_to_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let fake_code = dir.path().join("code");
        std::fs::write(&fake_code, "#!/bin/sh\n").unwrap();

        let input = LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix-login"),
            workspace: Some(PathBuf::from("/src/project")),
            prompt: String::new(),
            attached: Vec::new(),
            mode: Mode::Default,
            effort: None,
            model: None,
            persona: None,
            env: LaunchEnv {
                vscode_cmd: fake_code.display().to_string(),
                uri_delay_ms: 0,
                ..LaunchEnv::default()
            },
        };
        let prepared = vscode_codex().prepare(&input).unwrap();
        assert_eq!(prepared.commands[0][1], "/src/project");
        assert_eq!(prepared.prompt_delivery, PromptDelivery::Clipboard);
        assert!(matches!(
            &prepared.steps[3],
            LaunchStep::CopyClipboard { text, .. }
                if text.contains("/wt/fix-login") && text.contains("/src/project")
        ));

        let prepared_claude = vscode_claude().prepare(&input).unwrap();
        assert_eq!(prepared_claude.commands[0][1], "/src/project");
        assert_eq!(prepared_claude.prompt_delivery, PromptDelivery::DeepLink);
        assert!(prepared_claude.commands[1][2].contains("%2Fwt%2Ffix%2Dlogin"));
    }
}
