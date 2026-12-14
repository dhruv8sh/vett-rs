//! Generic, plug-and-play interactive launcher trait and registry.
//!
//! Built-in launchers (`claude`, `codex`, `vscode-claude`, `vscode-codex`) and future
//! Lua launchers implement [`Launcher`] and register in [`LauncherRegistry`].

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde::Serialize;

use crate::apps;
use crate::clipboard;
use crate::mode::Mode;
use crate::refs::{self, Attached};
use crate::terminal::{Terminal, TerminalError};
use crate::{Plan, PromptTooLong, spawn};

/// How a launcher delivers the initial prompt to the agent or editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptDelivery {
    /// Passed directly as a CLI argument.
    CliArg,
    /// Encoded in a URI / deep link.
    DeepLink,
    /// Copied to the system clipboard (with a file fallback when headless).
    Clipboard,
    /// No prompt was given.
    None,
}

impl PromptDelivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CliArg => "cli_arg",
            Self::DeepLink => "deep_link",
            Self::Clipboard => "clipboard",
            Self::None => "none",
        }
    }
}

/// Where a launcher came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherSource {
    Builtin,
    Lua { layer: String, path: PathBuf },
}

/// What a launcher accepts and supports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct LauncherCapabilities {
    pub interactive: bool,
    pub headless: bool,
    pub prompt_delivery: PromptDelivery,
    pub supports_mode: bool,
    pub supports_effort: bool,
    pub supports_model: bool,
    pub supports_persona: bool,
    pub supports_add_dir: bool,
}

/// Machine environment and configured app paths supplied by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchEnv {
    /// Resolved terminal, when one is configured/found on `PATH`.
    pub terminal: Option<Terminal>,
    /// Why no terminal was resolved (surfaced only by terminal-based launchers).
    pub terminal_error: Option<TerminalError>,
    /// Directory for temporary launcher scripts and prompt fallback files.
    pub script_dir: PathBuf,
    /// Path or program name for `claude` (default `claude`).
    pub claude_bin: PathBuf,
    /// Path or program name for `codex` (default `codex`).
    pub codex_bin: PathBuf,
    /// VS Code CLI command from `apps.vscode` (default `code`).
    pub vscode_cmd: String,
    /// Browser / URL opener command from `apps.browser` (default OS opener).
    pub browser_cmd: Option<String>,
    /// Milliseconds to wait after opening a VS Code workspace window before triggering the
    /// extension URI so the window is focused and the extension host is active.
    pub uri_delay_ms: u64,
}

impl Default for LaunchEnv {
    fn default() -> Self {
        Self {
            terminal: None,
            terminal_error: None,
            script_dir: PathBuf::from("/tmp"),
            claude_bin: PathBuf::from("claude"),
            codex_bin: PathBuf::from("codex"),
            vscode_cmd: "code".to_string(),
            browser_cmd: None,
            uri_delay_ms: 1500,
        }
    }
}

/// Generic input to any [`Launcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchInput {
    pub task: String,
    pub worktree: PathBuf,
    /// Directory to open in the editor/IDE when different from `worktree` (e.g. the project's
    /// main checkout, while the prompt directs the agent to `worktree`).
    pub workspace: Option<PathBuf>,
    pub prompt: String,
    pub attached: Vec<Attached>,
    pub mode: Mode,
    pub effort: Option<String>,
    pub model: Option<String>,
    pub persona: Option<String>,
    pub env: LaunchEnv,
}

impl LaunchInput {
    /// Persona first (under `## Persona`), then the worktree note (when opened at a different
    /// workspace root), then the prompt with attached `@` references.
    pub fn full_prompt(&self) -> String {
        let body = refs::prompt_with(&self.prompt, &self.attached);
        let with_worktree = match &self.workspace {
            Some(root) if root != &self.worktree => {
                let note = format!(
                    "Work in the task worktree at `{}` (the workspace is opened at `{}`; do not modify files there).",
                    self.worktree.display(),
                    root.display(),
                );
                if body.is_empty() {
                    note
                } else {
                    format!("{note}\n\n{body}")
                }
            }
            _ => body,
        };
        match &self.persona {
            Some(persona) => format!("## Persona\n\n{persona}\n\n{with_worktree}"),
            None => with_worktree,
        }
    }

    pub fn title(&self) -> String {
        format!("vett: {}", self.task)
    }
}

/// One action executed by [`PreparedLaunch::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchStep {
    SpawnTerminal(Plan),
    RunDetached {
        program: PathBuf,
        args: Vec<OsString>,
        cwd: PathBuf,
        env: Vec<(String, String)>,
    },
    /// Runs a short-lived CLI wrapper (such as `code <worktree>`) and waits for it to hand
    /// off to the running GUI app.
    RunCommand {
        program: PathBuf,
        args: Vec<OsString>,
        cwd: PathBuf,
        env: Vec<(String, String)>,
    },
    /// Waits briefly so a newly opened GUI window can take focus before a URI fires.
    DelayMs(u64),
    OpenUrl {
        url: String,
        browser: Option<String>,
    },
    CopyClipboard {
        text: String,
        task: String,
        notice: String,
    },
}

/// A validated launch ready to confirm and execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedLaunch {
    pub launcher: String,
    pub target: String,
    pub prompt_delivery: PromptDelivery,
    /// Human-readable command lines for `--json` output and inspection.
    pub commands: Vec<Vec<String>>,
    pub warnings: Vec<String>,
    pub steps: Vec<LaunchStep>,
    /// Legacy CLI argv for terminal-based launchers (`--json` compatibility).
    pub agent_argv: Vec<String>,
}

/// What [`PreparedLaunch::execute`] produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaunchOutcome {
    pub launcher: String,
    pub target: String,
    pub pid: Option<u32>,
    pub commands: Vec<Vec<String>>,
    pub prompt_delivery: PromptDelivery,
    pub warnings: Vec<String>,
    pub agent_argv: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LaunchError {
    #[error("unknown launcher `{name}`")]
    UnknownLauncher {
        name: String,
        available: Vec<String>,
    },
    #[error("{0}")]
    PromptTooLong(#[from] PromptTooLong),
    #[error("{0}")]
    Terminal(#[from] TerminalError),
    #[error("{message}")]
    DependencyMissing {
        message: String,
        hint: Option<String>,
    },
    #[error("{message}")]
    Invalid {
        message: String,
        hint: Option<String>,
    },
    #[error("{message}")]
    Io {
        message: String,
        hint: Option<String>,
    },
}

impl LaunchError {
    pub fn hint(&self) -> Option<String> {
        match self {
            Self::UnknownLauncher { available, .. } => Some(format!(
                "available launchers: {}; list them with `vett launcher list`",
                available.join(", ")
            )),
            Self::Terminal(t) => Some(t.hint()),
            Self::DependencyMissing { hint, .. }
            | Self::Invalid { hint, .. }
            | Self::Io { hint, .. } => hint.clone(),
            Self::PromptTooLong(_) => None,
        }
    }
}

/// Plug-and-play launcher interface for terminal CLIs, IDE extensions, desktop apps, and
/// future Lua launchers.
pub trait Launcher: Send + Sync {
    fn id(&self) -> &str;
    fn description(&self) -> &str;
    fn source(&self) -> LauncherSource;
    fn capabilities(&self) -> &LauncherCapabilities;

    /// Reports whether this launcher's dependencies are available on the current machine.
    fn availability(&self, env: &LaunchEnv) -> Result<(), String>;

    /// Validates `input` and builds a [`PreparedLaunch`] without side effects.
    fn prepare(&self, input: &LaunchInput) -> Result<PreparedLaunch, LaunchError>;
}

/// Ordered registry of launchers; registering an existing id overrides the earlier one.
#[derive(Default)]
pub struct LauncherRegistry {
    launchers: Vec<Arc<dyn Launcher>>,
}

impl LauncherRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, launcher: Arc<dyn Launcher>) {
        if let Some(slot) = self
            .launchers
            .iter_mut()
            .find(|existing| existing.id() == launcher.id())
        {
            *slot = launcher;
        } else {
            self.launchers.push(launcher);
        }
    }

    pub fn get(&self, id: &str) -> Result<Arc<dyn Launcher>, LaunchError> {
        self.launchers
            .iter()
            .find(|l| l.id() == id)
            .cloned()
            .ok_or_else(|| LaunchError::UnknownLauncher {
                name: id.to_string(),
                available: self.launchers.iter().map(|l| l.id().to_string()).collect(),
            })
    }

    pub fn list(&self) -> &[Arc<dyn Launcher>] {
        &self.launchers
    }
}

impl PreparedLaunch {
    /// Executes every step in order, returning the first process pid (if any) and any
    /// runtime warnings (for example if clipboard copy fell back to a file).
    pub fn execute(&self, fallback_dir: &Path) -> Result<LaunchOutcome, LaunchError> {
        let mut pid = None;
        let mut warnings = self.warnings.clone();
        let mut prompt_delivery = self.prompt_delivery;

        for step in &self.steps {
            match step {
                LaunchStep::SpawnTerminal(plan) => {
                    let spawned = spawn(plan).map_err(|e| LaunchError::DependencyMissing {
                        message: format!("cannot start {}: {e}", plan.terminal.program.display()),
                        hint: Some(TerminalError::NoneFound.hint()),
                    })?;
                    pid.get_or_insert(spawned);
                }
                LaunchStep::RunDetached {
                    program,
                    args,
                    cwd,
                    env,
                } => {
                    let spawned = spawn_detached(program, args, cwd, env)?;
                    pid.get_or_insert(spawned);
                }
                LaunchStep::RunCommand {
                    program,
                    args,
                    cwd,
                    env,
                } => {
                    if let Some(warning) =
                        run_command_with_timeout(program, args, cwd, env, RUN_COMMAND_TIMEOUT)?
                    {
                        warnings.push(warning);
                    }
                }
                LaunchStep::DelayMs(ms) => {
                    if *ms > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(*ms));
                    }
                }
                LaunchStep::OpenUrl { url, browser } => {
                    let argv = apps::browser_argv(browser.as_deref(), url).map_err(|message| {
                        LaunchError::Invalid {
                            message,
                            hint: Some("check `apps.browser` setting".to_string()),
                        }
                    })?;
                    let (prog, rest) = argv.split_first().ok_or_else(|| LaunchError::Invalid {
                        message: "empty browser command".to_string(),
                        hint: None,
                    })?;
                    spawn_detached(Path::new(prog), rest, Path::new("/"), &[])?;
                }
                LaunchStep::CopyClipboard { text, task, notice } => match clipboard::copy(text) {
                    Ok(()) => {
                        warnings.push(notice.clone());
                    }
                    Err(e) => {
                        let path = clipboard::write_prompt_fallback(fallback_dir, task, text)
                                .map_err(|io_err| LaunchError::Io {
                                message: format!(
                                    "clipboard failed ({e}) and prompt fallback write failed: {io_err}"
                                ),
                                hint: None,
                            })?;
                        prompt_delivery = PromptDelivery::None;
                        warnings.push(format!(
                            "clipboard unavailable ({e}); wrote prompt to {}",
                            path.display()
                        ));
                    }
                },
            }
        }

        Ok(LaunchOutcome {
            launcher: self.launcher.clone(),
            target: self.target.clone(),
            pid,
            commands: self.commands.clone(),
            prompt_delivery,
            warnings,
            agent_argv: self.agent_argv.clone(),
        })
    }
}

fn spawn_detached(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    env: &[(String, String)],
) -> Result<u32, LaunchError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if cwd.is_dir() {
        cmd.current_dir(cwd);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = cmd.spawn().map_err(|e| LaunchError::DependencyMissing {
        message: format!("cannot start `{}`: {e}", program.display()),
        hint: None,
    })?;
    let pid = child.id();
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    Ok(pid)
}

const RUN_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn run_command_with_timeout(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    env: &[(String, String)],
    timeout: std::time::Duration,
) -> Result<Option<String>, LaunchError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if cwd.is_dir() {
        cmd.current_dir(cwd);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| LaunchError::DependencyMissing {
        message: format!("cannot start `{}`: {e}", program.display()),
        hint: None,
    })?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait().map_err(|e| LaunchError::Io {
            message: format!("cannot wait on `{}`: {e}", program.display()),
            hint: None,
        })? {
            Some(status) if status.success() => return Ok(None),
            Some(status) => {
                return Err(LaunchError::Io {
                    message: format!("`{}` exited with {status}", program.display()),
                    hint: None,
                });
            }
            None if std::time::Instant::now() >= deadline => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(Some(format!(
                    "`{}` did not exit within {}s; continuing launch",
                    program.display(),
                    timeout.as_secs()
                )));
            }
            None => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyLauncher(&'static str);

    impl Launcher for DummyLauncher {
        fn id(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            &self.0[..0]
        }
        fn source(&self) -> LauncherSource {
            LauncherSource::Builtin
        }
        fn capabilities(&self) -> &LauncherCapabilities {
            &LauncherCapabilities {
                interactive: true,
                headless: false,
                prompt_delivery: PromptDelivery::None,
                supports_mode: false,
                supports_effort: false,
                supports_model: false,
                supports_persona: false,
                supports_add_dir: false,
            }
        }
        fn availability(&self, _: &LaunchEnv) -> Result<(), String> {
            Ok(())
        }
        fn prepare(&self, _: &LaunchInput) -> Result<PreparedLaunch, LaunchError> {
            unreachable!()
        }
    }

    #[test]
    fn registry_supports_plug_and_play_override_and_unknown_hint() {
        let mut reg = LauncherRegistry::new();
        reg.register(Arc::new(DummyLauncher("alpha")));
        reg.register(Arc::new(DummyLauncher("beta")));
        reg.register(Arc::new(DummyLauncher("alpha")));
        assert_eq!(reg.list().len(), 2);
        assert_eq!(reg.get("alpha").unwrap().id(), "alpha");

        let err = reg.get("gamma").err().unwrap();
        let hint = err.hint().unwrap();
        assert!(hint.contains("alpha") && hint.contains("beta"), "{hint}");
    }

    #[test]
    fn run_command_times_out_with_warning_instead_of_hanging() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("slow.pid");
        let slow = dir.path().join("slow-code");
        std::fs::write(
            &slow,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nsleep 30\n",
                pidfile.display().to_string().replace('\'', "'\\''")
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();

        let start = std::time::Instant::now();
        let warning = run_command_with_timeout(
            &slow,
            &[],
            dir.path(),
            &[],
            std::time::Duration::from_millis(150),
        )
        .unwrap();
        let elapsed = start.elapsed();

        if let Ok(pid) = std::fs::read_to_string(&pidfile)
            && !pid.trim().is_empty()
        {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "hung for {elapsed:?}"
        );
        assert!(
            warning
                .as_deref()
                .is_some_and(|w| w.contains("did not exit")),
            "{warning:?}"
        );
    }
}
