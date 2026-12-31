//! Runs a view's `launch` effect: a terminal window or the editor. Agent sessions are
//! [`vett_view::open_agent`]'s.
//!
//! Terminals open in a new terminal window ([`vett_launch::spawn`]). The
//! editor takes over this terminal: the TUI is suspended, the editor runs, the TUI comes
//! back. Nothing goes through a shell: every argument reaches the program as is.
//!
//! The process work goes through [`Spawner`] and the terminal hand-off through [`Screen`],
//! so tests run the whole path with fakes.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use vett_launch::terminal::Terminal;
use vett_view::Launch;

/// How sessions open (from the config file; `apps.*` settings take precedence).
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `[terminal] command`; `None`: `$TERMINAL`, else the first known terminal found.
    pub terminal: Option<String>,
    /// `[agents]`: programs by agent name.
    pub agents: BTreeMap<String, PathBuf>,
    /// Where a prompt goes that cannot be handed over in any other way.
    pub scratch: PathBuf,
}

impl Options {
    pub fn programs(&self) -> vett_view::Programs {
        vett_view::Programs {
            read: true,
            terminal: self.terminal.clone(),
            agents: self.agents.clone(),
        }
    }
}

/// The `apps.*` settings a launch reads, fetched from the daemon by the runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Apps {
    /// `apps.editor`; unset: `$VISUAL`, `$EDITOR`, `vi`.
    pub editor: Option<String>,
    /// `apps.terminal`; unset: [`Options::terminal`], `$TERMINAL`, detection.
    pub terminal: Option<String>,
    /// `apps.shell`; unset: `$SHELL`, else the account's.
    pub shell: Option<String>,
}

/// Starts processes. The real one is [`System`]; tests use a fake.
pub trait Spawner {
    /// The terminal to open windows with, from the configured command.
    fn terminal(&self, configured: Option<&str>) -> Result<Terminal, String>;
    /// Opens a terminal window (detached).
    fn window(&self, plan: &vett_launch::Plan) -> Result<(), String>;
    /// Runs `argv` on the real terminal and waits for it.
    fn interactive(&self, argv: &[OsString]) -> Result<(), String>;
}

/// Hands the terminal to a command and takes it back.
pub trait Screen {
    fn suspend(&mut self);
    fn resume(&mut self) -> std::io::Result<()>;
}

impl Screen for crate::terminal::TerminalGuard {
    fn suspend(&mut self) {
        crate::terminal::TerminalGuard::suspend(self);
    }
    fn resume(&mut self) -> std::io::Result<()> {
        crate::terminal::TerminalGuard::resume(self)
    }
}

/// The real processes.
pub struct System;

impl Spawner for System {
    fn terminal(&self, configured: Option<&str>) -> Result<Terminal, String> {
        vett_launch::terminal::choose_here(configured).map_err(|e| format!("{e}; {}", e.hint()))
    }

    fn window(&self, plan: &vett_launch::Plan) -> Result<(), String> {
        vett_launch::spawn(plan)
            .map(|_| ())
            .map_err(|e| format!("cannot start {}: {e}", plan.terminal.program.display()))
    }

    fn interactive(&self, argv: &[OsString]) -> Result<(), String> {
        let program = argv[0].to_string_lossy().into_owned();
        let status = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .status()
            .map_err(|e| format!("cannot run {program}: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{program} exited with {status}"))
        }
    }
}

fn dir_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// Runs `launch`. Returns the notice to show on success, or the error. The editor runs with
/// `screen` suspended; it is resumed even when the editor fails. An `Err` from resuming the
/// screen is the outer error (the TUI cannot go on).
pub fn run(
    launch: &Launch,
    apps: &Apps,
    options: &Options,
    spawner: &dyn Spawner,
    screen: &mut dyn Screen,
) -> std::io::Result<Result<String, String>> {
    let terminal = || {
        let configured = apps
            .terminal
            .as_deref()
            .and_then(|c| vett_launch::apps::terminal_program(Some(c)))
            .or_else(|| options.terminal.clone());
        spawner.terminal(configured.as_deref())
    };
    Ok(match launch {
        Launch::Editor { path } => {
            let editor = vett_launch::apps::editor_here(apps.editor.as_deref());
            match vett_launch::apps::editor_argv(&editor, Path::new(path)) {
                Err(e) => Err(e),
                Ok(argv) => {
                    screen.suspend();
                    let result = spawner.interactive(&argv);
                    screen.resume()?;
                    result.map(|()| format!("edited {}", dir_name(path)))
                }
            }
        }
        Launch::Terminal { path } => (|| {
            let t = terminal()?;
            let shell = vett_launch::apps::shell_here(apps.shell.as_deref())?;
            let plan = vett_launch::shell_plan(Path::new(path), &dir_name(path), &shell, &t);
            spawner.window(&plan)?;
            Ok(format!("opened {} in {}", t.kind.name(), dir_name(path)))
        })(),
        Launch::Agent(_) => Err("an agent session is not opened here".into()),
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use vett_launch::terminal::Kind;

    use super::*;

    /// Records what would run, in order, together with the screen's hand-offs.
    #[derive(Default)]
    struct Log(RefCell<Vec<String>>);

    struct FakeSpawner<'a> {
        log: &'a Log,
        fail: bool,
    }

    impl Spawner for FakeSpawner<'_> {
        fn terminal(&self, configured: Option<&str>) -> Result<Terminal, String> {
            self.log
                .0
                .borrow_mut()
                .push(format!("terminal {configured:?}"));
            Ok(Terminal {
                kind: Kind::Kitty,
                program: PathBuf::from("kitty"),
            })
        }
        fn window(&self, plan: &vett_launch::Plan) -> Result<(), String> {
            let args: Vec<String> = plan
                .args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            self.log
                .0
                .borrow_mut()
                .push(format!("window {}", args.join(" ")));
            if self.fail { Err("no".into()) } else { Ok(()) }
        }
        fn interactive(&self, argv: &[OsString]) -> Result<(), String> {
            let argv: Vec<String> = argv
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            self.log
                .0
                .borrow_mut()
                .push(format!("run {}", argv.join(" ")));
            if self.fail {
                Err("editor exited with 1".into())
            } else {
                Ok(())
            }
        }
    }

    struct FakeScreen<'a>(&'a Log);

    impl Screen for FakeScreen<'_> {
        fn suspend(&mut self) {
            self.0.0.borrow_mut().push("suspend".into());
        }
        fn resume(&mut self) -> std::io::Result<()> {
            self.0.0.borrow_mut().push("resume".into());
            Ok(())
        }
    }

    fn go(l: &Launch, apps: &Apps, fail: bool) -> (Result<String, String>, Vec<String>) {
        let log = Log::default();
        let r = run(
            l,
            apps,
            &Options {
                terminal: Some("alacritty".into()),
                ..Options::default()
            },
            &FakeSpawner { log: &log, fail },
            &mut FakeScreen(&log),
        )
        .unwrap();
        (r, log.0.into_inner())
    }

    #[test]
    fn editor_suspends_runs_and_resumes() {
        let apps = Apps {
            editor: Some("nvim -p".into()),
            ..Apps::default()
        };
        let (r, log) = go(
            &Launch::Editor {
                path: "/w/Cargo.toml".into(),
            },
            &apps,
            false,
        );
        assert_eq!(r.unwrap(), "edited Cargo.toml");
        assert_eq!(log, ["suspend", "run nvim -p /w/Cargo.toml", "resume"]);
    }

    #[test]
    fn a_failing_editor_still_resumes() {
        let apps = Apps {
            editor: Some("ed".into()),
            ..Apps::default()
        };
        let (r, log) = go(&Launch::Editor { path: "/f".into() }, &apps, true);
        assert!(r.unwrap_err().contains("exited"));
        assert_eq!(log, ["suspend", "run ed /f", "resume"]);
        // A badly quoted command never suspends.
        let apps = Apps {
            editor: Some("\"vi".into()),
            ..Apps::default()
        };
        let (r, log) = go(&Launch::Editor { path: "/f".into() }, &apps, false);
        assert!(r.unwrap_err().contains("badly quoted"));
        assert_eq!(log, Vec::<String>::new());
    }

    #[test]
    fn terminal_opens_a_window_with_the_setting_first() {
        let apps = Apps {
            editor: None,
            terminal: Some("foot --hold".into()),
            shell: Some("fish -l".into()),
        };
        let (r, log) = go(
            &Launch::Terminal {
                path: "/w/t".into(),
            },
            &apps,
            false,
        );
        assert_eq!(r.unwrap(), "opened kitty in t");
        assert_eq!(log[0], "terminal Some(\"foot\")");
        assert!(
            log[1].starts_with("window --title vett: t --directory /w/t"),
            "{log:?}"
        );
        assert!(log[1].ends_with("fish -l"), "{log:?}");
        // Unset: the config file's terminal.
        let (_, log) = go(
            &Launch::Terminal { path: "/w".into() },
            &Apps::default(),
            false,
        );
        assert_eq!(log[0], "terminal Some(\"alacritty\")");
    }
}
