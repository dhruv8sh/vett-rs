//! Launching an interactive Claude Code session for a vett task in a new terminal window.
//!
//! This runs on the client side (the CLI or TUI process has the desktop session's
//! environment; the daemon may not). The daemon only records the launch.
//!
//! - [`mode`]: permission modes, effort levels and the confirmation rules.
//! - [`refs`]: `@path` references in prompts, attached files.
//! - [`files`]: a worktree's files for `@` autocompletion.
//! - [`terminal`]: choosing a terminal and its argv.
//! - [`plan`] and [`spawn`]: the command, and opening the window detached.

pub mod apps;
pub mod clipboard;
pub mod files;
pub mod launcher;
pub mod launchers;
pub mod mode;
pub mod refs;
pub mod terminal;

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub use mode::{BYPASS_FLAG, Confirmations, EFFORTS, Mode, confirmations, parse_effort};
pub use refs::Attached;
pub use terminal::{Kind, Terminal, TerminalError};

/// The longest prompt passed to Claude Code. The prompt is one argument of the command, and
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

/// What to launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The task's slug (for the window title).
    pub task: String,
    /// Where the session runs.
    pub worktree: PathBuf,
    /// The user's prompt; may contain `@path` references already.
    pub prompt: String,
    /// Files attached besides the prompt's own references.
    pub attached: Vec<Attached>,
    pub mode: Mode,
    pub effort: Option<String>,
    /// The model (`--model`); `None`: claude's default.
    pub model: Option<String>,
    /// The persona's text: goes first in the prompt, under `## Persona`.
    pub persona: Option<String>,
    /// The Claude Code program (default `claude`).
    pub claude: PathBuf,
}

impl Request {
    /// The prompt Claude Code receives: the persona first, if any, then the prompt with the
    /// attached files appended as `@` references.
    pub fn full_prompt(&self) -> String {
        let body = refs::prompt_with(&self.prompt, &self.attached);
        match &self.persona {
            Some(persona) => format!("## Persona\n\n{persona}\n\n{body}"),
            None => body,
        }
    }

    /// The window title.
    pub fn title(&self) -> String {
        format!("vett: {}", self.task)
    }
}

/// `claude [mode flags] [--effort E] [--model M] [--add-dir D]... -- PROMPT`: an interactive session
/// (never `-p`). The prompt goes after `--` so `--add-dir` (which takes several values) cannot
/// swallow it and a prompt starting with `-` is not an option.
pub fn claude_argv(req: &Request) -> Vec<OsString> {
    let mut argv: Vec<OsString> = vec![req.claude.clone().into_os_string()];
    argv.extend(req.mode.claude_args().into_iter().map(OsString::from));
    if let Some(effort) = &req.effort {
        argv.push("--effort".into());
        argv.push(effort.into());
    }
    if let Some(model) = &req.model {
        argv.push("--model".into());
        argv.push(model.into());
    }
    let mut dirs: Vec<&Path> = Vec::new();
    for dir in req.attached.iter().filter_map(|a| a.add_dir.as_deref()) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for dir in dirs {
        argv.push("--add-dir".into());
        argv.push(dir.as_os_str().to_owned());
    }
    let prompt = req.full_prompt();
    if !prompt.is_empty() {
        argv.push("--".into());
        argv.push(prompt.into());
    }
    argv
}

/// Exactly what [`spawn`] runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub terminal: Terminal,
    /// The terminal's arguments.
    pub args: Vec<OsString>,
    /// The terminal process's working directory (the worktree).
    pub cwd: PathBuf,
    /// The claude command run in the window.
    pub claude: Vec<OsString>,
    /// A launcher script to write first (mode 0700), for terminals that take no directory.
    pub script: Option<Script>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub path: PathBuf,
    pub text: String,
}

/// The terminal invocation for `req`, or why there is none: a prompt over
/// [`MAX_PROMPT_BYTES`]. Launcher scripts go in `script_dir`, named uniquely; a script deletes
/// itself when it runs.
pub fn plan(req: &Request, terminal: &Terminal, script_dir: &Path) -> Result<Plan, PromptTooLong> {
    let size = req.full_prompt().len();
    if size > MAX_PROMPT_BYTES {
        return Err(PromptTooLong { size });
    }
    let claude = claude_argv(req);
    // `env` sets VETT_TASK so the daemon can tell which task a running session belongs to.
    let mut tagged: Vec<OsString> = vec!["env".into(), format!("{TASK_VAR}={}", req.task).into()];
    tagged.extend(claude.iter().cloned());
    Ok(build_plan(
        &req.worktree,
        &req.title(),
        tagged,
        claude,
        terminal,
        script_dir,
    ))
}

/// The terminal invocation opening `shell` (the user's `$SHELL`, else `/bin/sh`) in `dir`,
/// titled `vett: <title>`. Built like [`plan`]; `Plan::claude` is empty.
pub fn shell_plan(
    dir: &Path,
    title: &str,
    shell: &Path,
    terminal: &Terminal,
    script_dir: &Path,
) -> Plan {
    build_plan(
        dir,
        &format!("vett: {title}"),
        vec![shell.as_os_str().to_owned()],
        Vec::new(),
        terminal,
        script_dir,
    )
}

/// `command` in a window titled `title` in `dir`: directly, or through a launcher script for
/// terminals that take no directory.
pub(crate) fn build_plan(
    dir: &Path,
    title: &str,
    command: Vec<OsString>,
    claude: Vec<OsString>,
    terminal: &Terminal,
    script_dir: &Path,
) -> Plan {
    let (cmd, script) = if terminal.kind.needs_script() {
        let path = script_dir.join(format!(
            "launch-{}-{}.sh",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let text = script_text(dir, &command);
        (
            vec![OsString::from("/bin/sh"), path.clone().into_os_string()],
            Some(Script { path, text }),
        )
    } else {
        (command, None)
    };
    Plan {
        args: terminal.kind.args(dir, title, &cmd),
        terminal: terminal.clone(),
        cwd: dir.to_path_buf(),
        claude,
        script,
    }
}

/// A POSIX shell script that removes itself, changes into `dir` and execs `argv`, every
/// word single-quoted.
pub fn script_text(dir: &Path, argv: &[OsString]) -> String {
    let words: Vec<String> = argv
        .iter()
        .map(|a| terminal::sh_quote(&a.to_string_lossy()))
        .collect();
    format!(
        "#!/bin/sh\nrm -f -- \"$0\"\ncd -- {} || exit 1\nexec {}\n",
        terminal::sh_quote(&dir.to_string_lossy()),
        words.join(" ")
    )
}

/// Opens the window: writes the launcher script if any, then starts the terminal in its own
/// process group with stdio on `/dev/null`, so it outlives trd. Returns the terminal's pid.
/// The child is reaped by a background thread.
pub fn spawn(plan: &Plan) -> std::io::Result<u32> {
    if let Some(script) = &plan.script {
        if let Some(dir) = script.path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&script.path)?;
        f.write_all(script.text.as_bytes())?;
    }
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

    fn req() -> Request {
        Request {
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
            model: None,
            persona: None,
            claude: PathBuf::from("claude"),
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
        let argv = strs(&claude_argv(&req));
        assert_eq!(argv.last().unwrap(), &req.full_prompt());
        assert_eq!(
            argv[argv.len() - 2],
            "--",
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
        let e = plan(&r, &t, Path::new("/data/launchers")).unwrap_err();
        assert!(e.size > MAX_PROMPT_BYTES);
        let text = e.to_string();
        assert!(
            text.contains("120 KiB") && text.contains("shorter persona"),
            "{text}"
        );
        r.persona = Some("p".repeat(MAX_PROMPT_BYTES / 2));
        assert!(plan(&r, &t, Path::new("/data/launchers")).is_ok());
    }

    #[test]
    fn claude_command_is_interactive_with_flags_dirs_and_prompt_last() {
        let argv = strs(&claude_argv(&req()));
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
                "--",
                "-rf; fix @src/a.rs $(whoami) 'q'\n\n@src/b.rs @/etc/x.conf @/etc/y.conf",
            ]
        );
        assert!(!argv.contains(&"-p".to_string()));
        let mut with_model = req();
        with_model.model = Some("opus".into());
        let argv = strs(&claude_argv(&with_model));
        let at = argv.iter().position(|a| a == "--model").unwrap();
        assert_eq!(argv[at + 1], "opus");
        assert!(at < argv.iter().position(|a| a == "--").unwrap());
        let mut bare = req();
        bare.prompt.clear();
        bare.attached.clear();
        bare.effort = None;
        bare.mode = Mode::Default;
        assert_eq!(strs(&claude_argv(&bare)), ["claude"]);
    }

    #[test]
    fn plan_passes_the_command_as_separate_arguments() {
        let t = Terminal {
            kind: Kind::Kitty,
            program: "kitty".into(),
        };
        let p = plan(&req(), &t, Path::new("/data/launchers")).unwrap();
        assert!(p.script.is_none());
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
        tagged.extend(strs(&p.claude));
        assert_eq!(args[5..], tagged[..]);
        assert_eq!(p.cwd, PathBuf::from("/wt/fix login"));
    }

    #[test]
    fn xterm_goes_through_a_quoted_launcher_script() {
        let t = Terminal {
            kind: Kind::Xterm,
            program: "xterm".into(),
        };
        let p = plan(&req(), &t, Path::new("/data/launchers")).unwrap();
        let script = p.script.clone().unwrap();
        assert!(script.path.starts_with("/data/launchers"));
        let args = strs(&p.args);
        assert_eq!(args[..3], ["-T", "vett: fix-login", "-e"]);
        assert_eq!(args[3], "/bin/sh");
        assert_eq!(args[4], script.path.to_string_lossy());
        assert!(script.text.contains("cd -- '/wt/fix login' || exit 1\n"));
        assert!(
            script
                .text
                .contains("exec 'env' 'VETT_TASK=fix-login' 'claude' "),
            "{}",
            script.text
        );
        assert!(
            script
                .text
                .contains(r"'-rf; fix @src/a.rs $(whoami) '\''q'\''")
        );
    }

    #[test]
    fn shell_plan_opens_the_shell_in_the_directory() {
        let kitty = Terminal {
            kind: Kind::Kitty,
            program: "kitty".into(),
        };
        let p = shell_plan(
            Path::new("/wt/a"),
            "a",
            Path::new("/bin/zsh"),
            &kitty,
            Path::new("/data/launchers"),
        );
        assert!(p.script.is_none() && p.claude.is_empty());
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
        let p = shell_plan(
            Path::new("/wt/a"),
            "a",
            Path::new("/bin/zsh"),
            &xterm,
            Path::new("/data/launchers"),
        );
        let script = p.script.unwrap();
        assert!(
            script
                .text
                .contains("cd -- '/wt/a' || exit 1\nexec '/bin/zsh'\n")
        );
        assert_eq!(strs(&p.args)[..2], ["-T", "vett: a"]);
    }

    #[test]
    fn script_round_trips_hostile_arguments_through_sh() {
        let dir = tempfile::tempdir().unwrap();
        let hostile = "a'b \"c\" $(echo pwned) `x` \\ \n; rm";
        let argv: Vec<OsString> = vec!["printf".into(), "%s|".into(), hostile.into()];
        let text = script_text(dir.path(), &argv).replace("exec ", "");
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(text.lines().skip(2).collect::<Vec<_>>().join("\n"))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{hostile}|"));
    }

    #[test]
    fn spawn_runs_the_program_detached_and_writes_the_script() {
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("argv");
        let fake = dir.path().join("xterm");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$PWD\" \"$@\" > {}\n",
                terminal::sh_quote(&record.to_string_lossy())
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
        let p = plan(&r, &t, &dir.path().join("launchers")).unwrap();
        // Another test thread forking while the fake was open for writing leaves its child
        // holding the file for a moment: exec then fails with ETXTBSY. Retry briefly. The failed
        // attempt already wrote the launcher script, which spawn creates exclusively, so remove it.
        for attempt in 0.. {
            match spawn(&p) {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 50 => {
                    if let Some(s) = &p.script {
                        let _ = std::fs::remove_file(&s.path);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                other => {
                    other.unwrap();
                    break;
                }
            }
        }
        let script = p.script.unwrap();
        let mode = std::fs::metadata(&script.path).unwrap().permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o700
        );
        for _ in 0..200 {
            if record.exists() && std::fs::read_to_string(&record).unwrap().ends_with('\n') {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let lines = std::fs::read_to_string(&record).unwrap();
        let lines: Vec<&str> = lines.lines().collect();
        assert_eq!(lines[0], dir.path().to_string_lossy());
        assert_eq!(lines[1..4], ["-T", "vett: fix-login", "-e"]);
    }
}
