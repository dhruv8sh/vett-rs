//! [`Effect::Launch`](vett_view::Effect::Launch): a terminal, the editor or an agent session,
//! opened with `vett-launch` and spawned without a shell, detached from the window.
//!
//! The shell sees a [`Launcher`]; the real one ([`SystemLauncher`]) reads the `apps.*`
//! settings from the daemon, resolves the rest from the environment ([`Resolved`]) and hands
//! each finished argv to a [`Spawn`], which tests replace.

use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use vett_client::Client;
use vett_launch::terminal::Terminal;
use vett_launch::{Mode, Request};
use vett_view::Launch;

/// Opens what a view's `launch` effect asks for: `Ok` is a message for a toast, `Err` why it
/// failed.
pub trait Launcher: Send + Sync {
    fn launch(
        &self,
        l: Launch,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>>;
}

/// One process to start: `program args...` in `cwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spawned {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
}

/// Starts a process, detached.
pub trait Spawn: Send + Sync {
    fn spawn(&self, p: &Spawned) -> std::io::Result<()>;
}

/// The real [`Spawn`]: its own process group, stdio on `/dev/null`, reaped by a thread.
pub struct Detached;

impl Spawn for Detached {
    fn spawn(&self, p: &Spawned) -> std::io::Result<()> {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new(&p.program)
            .args(&p.args)
            .current_dir(&p.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// What a launch needs from settings and the environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    /// `apps.editor`.
    pub editor: Option<String>,
    /// `$VISUAL` and `$EDITOR`.
    pub visual: Option<String>,
    pub env_editor: Option<String>,
    /// The terminal to open, or why there is none.
    pub terminal: Option<Result<Terminal, String>>,
    /// `$SHELL`, else `/bin/sh`.
    pub shell: PathBuf,
    /// The Claude Code program.
    pub claude: PathBuf,
}

pub struct SystemLauncher {
    client: Option<Client>,
    spawner: Arc<dyn Spawn>,
}

impl SystemLauncher {
    pub fn new(client: Option<Client>) -> Self {
        SystemLauncher {
            client,
            spawner: Arc::new(Detached),
        }
    }

    pub fn with_spawner(client: Option<Client>, spawner: Arc<dyn Spawn>) -> Self {
        SystemLauncher { client, spawner }
    }

    async fn setting(&self, key: &str) -> Option<String> {
        let settings = self.client.as_ref()?.settings(None).await.ok()?;
        settings.get(key)?.as_text().map(str::to_owned)
    }

    async fn resolve(&self, l: &Launch) -> Resolved {
        let needs_terminal = !matches!(l, Launch::Editor { .. });
        let terminal = if needs_terminal {
            let setting = self
                .setting("apps.terminal")
                .await
                .and_then(|c| vett_launch::apps::terminal_program(Some(&c)));
            Some(
                vett_launch::terminal::choose_here(setting.as_deref())
                    .map_err(|e| format!("{e}; {}", e.hint())),
            )
        } else {
            None
        };
        let editor = if needs_terminal {
            None
        } else {
            self.setting("apps.editor").await
        };
        Resolved {
            editor,
            visual: std::env::var("VISUAL").ok(),
            env_editor: std::env::var("EDITOR").ok(),
            terminal,
            shell: std::env::var_os("SHELL")
                .filter(|s| !s.is_empty())
                .map_or_else(|| PathBuf::from("/bin/sh"), PathBuf::from),
            claude: PathBuf::from("claude"),
        }
    }

    /// Builds and spawns `l` with what [`Self::resolve`] found.
    pub fn run(&self, l: Launch, r: Resolved) -> Result<String, String> {
        let (spawned, done) = plan(l, r)?;
        let program = PathBuf::from(&spawned.program);
        self.spawner
            .spawn(&spawned)
            .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        Ok(done)
    }
}

impl Launcher for SystemLauncher {
    fn launch(
        &self,
        l: Launch,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        Box::pin(async move {
            let r = self.resolve(&l).await;
            self.run(l, r)
        })
    }
}

fn dir_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The launch modes a view names: the launcher's `plan`, `edit` and `auto`, or any Claude
/// Code mode by its own name. Absent: plan first.
fn mode(m: Option<&str>) -> Result<Mode, String> {
    match m {
        None | Some("plan") => Ok(Mode::Plan),
        Some("edit") => Ok(Mode::AcceptEdits),
        Some("auto") => Ok(Mode::Auto),
        Some(other) => Mode::parse(other)
            .ok_or_else(|| format!("unknown launch mode `{other}`; use plan, edit or auto")),
    }
}

fn terminal(r: Option<Result<Terminal, String>>) -> Result<Terminal, String> {
    r.unwrap_or_else(|| Err("no terminal".into()))
}

fn from_plan(p: &vett_launch::Plan) -> Spawned {
    Spawned {
        program: p.terminal.program.clone().into_os_string(),
        args: p.args.clone(),
        cwd: p.cwd.clone(),
    }
}

/// The process for `l`, and the toast for when it started.
pub fn plan(l: Launch, r: Resolved) -> Result<(Spawned, String), String> {
    match l {
        Launch::Terminal { path } => {
            let dir = PathBuf::from(&path);
            let term = terminal(r.terminal)?;
            let shell = vett_launch::shell_plan(&dir, &dir_name(&dir), &r.shell, &term);
            Ok((
                from_plan(&shell),
                format!("opened {} in {path}", term.kind.name()),
            ))
        }
        Launch::Editor { path } => {
            let file = PathBuf::from(&path);
            let command = vett_launch::apps::editor_command(
                r.editor.as_deref(),
                r.visual.as_deref(),
                r.env_editor.as_deref(),
            );
            let argv = vett_launch::apps::editor_argv(&command, &file)?;
            let cwd = if file.is_dir() {
                file.clone()
            } else {
                file.parent()
                    .filter(|p| p.is_dir())
                    .map_or_else(|| PathBuf::from("/"), Path::to_path_buf)
            };
            let mut argv = argv.into_iter();
            let program = argv.next().ok_or("the editor command is empty")?;
            Ok((
                Spawned {
                    program,
                    args: argv.collect(),
                    cwd,
                },
                format!("opened {path} in the editor"),
            ))
        }
        Launch::Agent {
            path,
            task,
            prompt,
            mode: m,
            effort,
            model,
        } => {
            let worktree = PathBuf::from(&path);
            if !worktree.is_dir() {
                return Err(format!("the worktree is missing: {path}"));
            }
            let effort = match effort.as_deref() {
                None => None,
                Some(level) => Some(
                    vett_launch::parse_effort(level)
                        .ok_or_else(|| {
                            format!(
                                "unknown effort `{level}`; use one of {}",
                                vett_launch::EFFORTS.join(", ")
                            )
                        })?
                        .to_owned(),
                ),
            };
            let task = task.unwrap_or_else(|| dir_name(&worktree));
            let req = Request {
                task: task.clone(),
                worktree,
                prompt: prompt.unwrap_or_default(),
                attached: Vec::new(),
                mode: mode(m.as_deref())?,
                effort,
                model,
                persona: None,
                claude: r.claude.clone(),
            };
            let term = terminal(r.terminal)?;
            let session = vett_launch::plan(&req, &term).map_err(|e| e.to_string())?;
            Ok((
                from_plan(&session),
                format!("launched {task} in {}", term.kind.name()),
            ))
        }
    }
}
