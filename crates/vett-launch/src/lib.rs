//! Launching an interactive agent session for a vett task in a new terminal window.
//!
//! This runs on the client side (the CLI or TUI process has the desktop session's
//! environment; the daemon may not). The daemon only records the launch.
//!
//! - [`mode`]: permission modes, effort levels and the confirmation rules.
//! - [`refs`]: `@path` references in prompts, attached files.
//! - [`files`]: a worktree's files for `@` autocompletion.
//! - [`terminal`]: choosing a terminal and its argv.
//! - [`launchers`]: each agent's command line, and editors.
//! - [`spawn`]: opening the window detached.

pub mod apps;
pub mod clipboard;
pub mod files;
pub mod launcher;
pub mod launchers;
pub mod mode;
pub mod refs;
pub mod terminal;

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub use mode::{BYPASS_FLAG, Confirmations, EFFORTS, Mode, confirmations, parse_effort};
pub use refs::Attached;
pub use terminal::{Kind, Terminal, TerminalError};

/// The longest prompt passed to an agent. The prompt is one argument of the command, and
/// Linux refuses an argument over 128 KiB (`MAX_ARG_STRLEN`); this leaves room for the rest.
pub const MAX_PROMPT_BYTES: usize = 120 * 1024;

/// The prompt (persona, text and `@` references) does not fit in one argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTooLong {
    pub size: usize,
}

impl std::fmt::Display for PromptTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the prompt with its persona is {} KiB; the limit for a launch is {} KiB \
             (use a shorter persona, a shorter prompt or fewer context files)",
            self.size.div_ceil(1024),
            MAX_PROMPT_BYTES / 1024
        )
    }
}

impl std::error::Error for PromptTooLong {}

/// The environment variable that names the task a launched session belongs to.
pub const TASK_VAR: &str = "VETT_TASK";

/// A command for a frontend's own terminal, instead of a window of another program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Embedded {
    pub title: String,
    pub cwd: PathBuf,
    /// The program and its arguments.
    pub argv: Vec<OsString>,
    /// An interactive shell, which has nothing to lose at its prompt.
    pub shell: bool,
}

impl Embedded {
    /// The shell `argv` in `dir`.
    pub fn shell(dir: PathBuf, argv: Vec<OsString>) -> Self {
        let name = dir.file_name().unwrap_or(dir.as_os_str());
        Self {
            title: name.to_string_lossy().into_owned(),
            argv,
            shell: true,
            cwd: dir,
        }
    }
}

/// Exactly what [`spawn`] runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub terminal: Terminal,
    /// The window's title.
    pub title: String,
    /// The terminal's arguments.
    pub args: Vec<OsString>,
    /// The terminal process's working directory (the worktree).
    pub cwd: PathBuf,
    /// The agent's command run in the window; empty for a shell.
    pub agent: Vec<OsString>,
    /// All that runs in the window: the agent's command with its environment, or the shell.
    pub command: Vec<OsString>,
    /// Text for the agent's input, not sent: whoever runs the agent pastes it.
    pub paste: Option<String>,
}

impl Plan {
    /// The same window, running `command` in place of the agent's own.
    #[must_use]
    pub fn showing(&self, command: &[OsString]) -> Self {
        let agent = self.agent.clone();
        build_plan(&self.cwd, &self.title, command, agent, &self.terminal)
    }

    /// The terminal's command line, to be read.
    pub fn window(&self) -> Vec<String> {
        let program = std::iter::once(self.terminal.program.as_os_str());
        let words = program.chain(self.args.iter().map(OsString::as_os_str));
        words.map(|a| a.to_string_lossy().into_owned()).collect()
    }
}

/// The terminal invocation opening `shell` (see [`apps::shell_here`]) in `dir`,
/// titled `vett: <title>`. `Plan::agent` is empty.
pub fn shell_plan(dir: &Path, title: &str, shell: &[OsString], terminal: &Terminal) -> Plan {
    build_plan(dir, &format!("vett: {title}"), shell, Vec::new(), terminal)
}

/// `command` in a window titled `title` in `dir`. Terminals that take no directory (xterm)
/// start in it anyway: [`spawn`] runs the terminal with `dir` as its working directory, and
/// the terminal execs `command` without changing it.
pub(crate) fn build_plan(
    dir: &Path,
    title: &str,
    command: &[OsString],
    agent: Vec<OsString>,
    terminal: &Terminal,
) -> Plan {
    Plan {
        args: terminal.kind.args(dir, title, command),
        title: title.to_owned(),
        terminal: terminal.clone(),
        cwd: dir.to_path_buf(),
        agent,
        command: command.to_vec(),
        paste: None,
    }
}

/// Opens the window: starts the terminal in `plan.cwd`, in its own process group with stdio on
/// `/dev/null`, so it outlives trd. Returns the terminal's pid. The child is reaped by a
/// background thread.
pub fn spawn(plan: &Plan) -> std::io::Result<u32> {
    let mut child = Command::new(&plan.terminal.program)
        .args(&plan.args)
        .current_dir(&plan.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::{LaunchEnv, LaunchInput};
    use crate::launchers::CLAUDE;

    fn command(input: &LaunchInput) -> Vec<String> {
        strs(&CLAUDE.command(input).argv)
    }

    fn plan(input: &LaunchInput, terminal: &Terminal) -> Result<Plan, PromptTooLong> {
        CLAUDE.plan(input, terminal).map(|(plan, _)| plan)
    }

    fn req() -> LaunchInput {
        LaunchInput {
            task: "fix-login".into(),
            worktree: PathBuf::from("/wt/fix login"),
            prompt: "-rf; fix @src/a.rs $(whoami) 'q'".into(),
            attached: vec![
                Attached {
                    mention: "@src/b.rs".into(),
                    add_dir: None,
                },
                Attached {
                    mention: "@/etc/x.conf".into(),
                    add_dir: Some(PathBuf::from("/etc")),
                },
                Attached {
                    mention: "@/etc/y.conf".into(),
                    add_dir: Some(PathBuf::from("/etc")),
                },
            ],
            mode: Mode::AcceptEdits,
            effort: Some("high".into()),
            ..LaunchInput::default()
        }
    }

    fn strs(v: &[OsString]) -> Vec<String> {
        v.iter().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn the_persona_comes_before_the_prompt() {
        let mut req = req();
        req.persona = Some("Be terse.".into());
        assert!(req.full_prompt().starts_with("## Persona\n\nBe terse.\n\n"));
        assert!(req.full_prompt().contains("-rf; fix @src/a.rs"));
        let argv = command(&req);
        assert_eq!(argv.last().unwrap(), &req.full_prompt());
        assert_eq!(
            argv[argv.len() - 2],
            "--prefill",
            "the persona is part of the prompt"
        );
        req.prompt.clear();
        req.attached.clear();
        assert_eq!(req.full_prompt(), "## Persona\n\nBe terse.\n\n");
    }

    #[test]
    fn a_prompt_too_long_for_one_argument_is_refused_before_spawning() {
        let t = Terminal {
            kind: Kind::Kitty,
            program: PathBuf::from("kitty"),
        };
        let mut r = req();
        r.persona = Some("p".repeat(MAX_PROMPT_BYTES));
        let e = plan(&r, &t).unwrap_err();
        assert!(e.size > MAX_PROMPT_BYTES);
        let text = e.to_string();
        assert!(
            text.contains("120 KiB") && text.contains("shorter persona"),
            "{text}"
        );
        r.persona = Some("p".repeat(MAX_PROMPT_BYTES / 2));
        assert!(plan(&r, &t).is_ok());
    }

    #[test]
    fn claude_is_interactive_with_its_flags_and_the_prompt_filled_in_last() {
        let argv = command(&req());
        assert_eq!(
            argv,
            [
                "claude",
                "--permission-mode",
                "acceptEdits",
                "--effort",
                "high",
                "--add-dir",
                "/etc",
                "--prefill",
                "-rf; fix @src/a.rs $(whoami) 'q'\n\n@src/b.rs @/etc/x.conf @/etc/y.conf",
            ]
        );
        assert!(!argv.contains(&"-p".to_string()));
        let mut with_model = req();
        with_model.model = Some("opus".into());
        let argv = command(&with_model);
        let at = argv.iter().position(|a| a == "--model").unwrap();
        assert_eq!(argv[at + 1], "opus");
        let mut bare = req();
        bare.prompt.clear();
        bare.attached.clear();
        bare.effort = None;
        bare.mode = Mode::Default;
        assert_eq!(command(&bare), ["claude"]);
        bare.note = Some("a vett task".into());
        assert_eq!(
            command(&bare),
            ["claude", "--append-system-prompt", "a vett task"]
        );
    }

    #[test]
    fn plan_passes_the_command_as_separate_arguments() {
        let t = Terminal {
            kind: Kind::Kitty,
            program: "kitty".into(),
        };
        let p = plan(&req(), &t).unwrap();
        let args = strs(&p.args);
        assert_eq!(
            &args[..5],
            [
                "--title",
                "vett: fix-login",
                "--directory",
                "/wt/fix login",
                "--"
            ]
        );
        let mut tagged = vec!["env".to_string(), "VETT_TASK=fix-login".to_string()];
        tagged.extend(strs(&p.agent));
        assert_eq!(args[5..], tagged[..]);
        assert_eq!(p.cwd, PathBuf::from("/wt/fix login"));
    }

    #[test]
    fn xterm_runs_the_command_directly_in_the_worktree() {
        use std::os::unix::ffi::OsStrExt;
        let t = Terminal {
            kind: Kind::Xterm,
            program: "xterm".into(),
        };
        let mut r = req();
        // Not UTF-8: must reach the terminal byte for byte, not lossily re-encoded.
        let program = PathBuf::from(std::ffi::OsStr::from_bytes(b"/opt/cl\xffaude"));
        r.env = LaunchEnv {
            programs: [("claude".to_owned(), program)].into(),
            ..LaunchEnv::default()
        };
        let p = plan(&r, &t).unwrap();
        assert_eq!(p.cwd, PathBuf::from("/wt/fix login"));
        assert_eq!(strs(&p.args[..3]), ["-T", "vett: fix-login", "-e"]);
        let mut tagged: Vec<OsString> = vec!["env".into(), "VETT_TASK=fix-login".into()];
        tagged.extend(p.agent.iter().cloned());
        assert_eq!(p.args[3..], tagged[..]);
        assert_eq!(p.args[5].as_bytes(), b"/opt/cl\xffaude");
    }

    #[test]
    fn shell_plan_opens_the_shell_in_the_directory() {
        let kitty = Terminal {
            kind: Kind::Kitty,
            program: "kitty".into(),
        };
        let p = shell_plan(Path::new("/wt/a"), "a", &["/bin/zsh".into()], &kitty);
        assert_eq!(p.agent, Vec::<OsString>::new());
        assert_eq!(p.cwd, PathBuf::from("/wt/a"));
        assert_eq!(
            strs(&p.args),
            [
                "--title",
                "vett: a",
                "--directory",
                "/wt/a",
                "--",
                "/bin/zsh"
            ]
        );
        let xterm = Terminal {
            kind: Kind::Xterm,
            program: "xterm".into(),
        };
        let p = shell_plan(Path::new("/wt/a"), "a", &["/bin/zsh".into()], &xterm);
        assert_eq!(p.cwd, PathBuf::from("/wt/a"));
        assert_eq!(strs(&p.args), ["-T", "vett: a", "-e", "/bin/zsh"]);
    }

    #[test]
    fn spawn_runs_the_program_detached_in_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("argv");
        let fake = dir.path().join("xterm");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$PWD\" \"$@\" > '{0}.part'\nmv '{0}.part' '{0}'\n",
                record.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let mut r = req();
        r.worktree = dir.path().to_path_buf();
        let t = Terminal {
            kind: Kind::Xterm,
            program: fake,
        };
        let p = plan(&r, &t).unwrap();
        // Another test thread forking while the fake was open for writing leaves its child
        // holding the file for a moment: exec then fails with ETXTBSY. Retry briefly.
        for attempt in 0.. {
            match spawn(&p) {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 50 => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                other => {
                    other.unwrap();
                    break;
                }
            }
        }
        for _ in 0..200 {
            // Whole once it is there: it is renamed into place.
            if record.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let lines = std::fs::read_to_string(&record).unwrap();
        let lines: Vec<&str> = lines.lines().collect();
        assert_eq!(lines[0], dir.path().to_string_lossy());
        assert_eq!(
            lines[1..6],
            ["-T", "vett: fix-login", "-e", "env", "VETT_TASK=fix-login"]
        );
    }
}
