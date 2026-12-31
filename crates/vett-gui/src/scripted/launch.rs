//! [`Effect::Launch`](vett_view::Effect::Launch): a terminal, the editor or an agent session,
//! opened with `vett-launch` ([`vett_view::open_agent`] for sessions) and spawned without a shell, detached from the window.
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
use vett_launch::Embedded;
use vett_launch::terminal::Terminal;
use vett_view::{Embed, Embedding, Launch, NotLaunched, Programs};

/// Opens what a view's `launch` effect asks for: `Ok` is a message for a toast (empty: none), `Err` why it
/// failed, or that the person must agree first.
pub trait Launcher: Send + Sync {
    fn launch(
        &self,
        l: Launch,
    ) -> Pin<Box<dyn Future<Output = Result<String, NotLaunched>> + Send + '_>>;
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// `apps.editor`.
    pub editor: Option<String>,
    /// `$VISUAL` and `$EDITOR`.
    pub visual: Option<String>,
    pub env_editor: Option<String>,
    /// The terminal to open, or why there is none.
    pub terminal: Option<Result<Terminal, String>>,
    /// The shell and its arguments, or why there is none.
    pub shell: Result<Vec<OsString>, String>,
}

impl Default for Resolved {
    fn default() -> Self {
        Self {
            editor: None,
            visual: None,
            env_editor: None,
            terminal: None,
            shell: Ok(vec!["/bin/sh".into()]),
        }
    }
}

pub struct SystemLauncher {
    client: Option<Client>,
    spawner: Arc<dyn Spawn>,
    /// Where a prompt goes that cannot be handed over in any other way.
    scratch: PathBuf,
    /// The window's own terminal: shells and agents run there.
    embed: Option<Box<Embed>>,
}

impl SystemLauncher {
    pub fn new(client: Option<Client>, scratch: PathBuf) -> Self {
        SystemLauncher {
            client,
            scratch,
            spawner: Arc::new(Detached),
            embed: None,
        }
    }

    /// Shows shells and agents with `embed`, not in windows of another terminal.
    #[must_use]
    pub fn embedding(mut self, embed: Box<Embed>) -> Self {
        self.embed = Some(embed);
        self
    }

    pub fn with_spawner(client: Option<Client>, spawner: Arc<dyn Spawn>) -> Self {
        SystemLauncher {
            client,
            spawner,
            scratch: std::env::temp_dir(),
            embed: None,
        }
    }

    async fn setting(&self, key: &str) -> Option<String> {
        let settings = self.client.as_ref()?.settings(None).await.ok()?;
        settings.get(key)?.as_text().map(str::to_owned)
    }

    async fn shell(&self) -> Result<Vec<OsString>, String> {
        vett_launch::apps::shell_here(self.setting("apps.shell").await.as_deref())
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
            shell: self.shell().await,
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
    ) -> Pin<Box<dyn Future<Output = Result<String, NotLaunched>> + Send + '_>> {
        Box::pin(async move {
            if let Launch::Agent(l) = l {
                let client = self
                    .client
                    .as_ref()
                    .ok_or("not connected to the daemon".to_owned())?;
                let (programs, embed) = (Programs::default(), self.embed.as_deref());
                return vett_view::open_agent_in(client, l, &programs, &self.scratch, embed).await;
            }
            if let (Launch::Terminal { path }, Some(embed)) = (&l, &self.embed) {
                let shell = Embedded::shell(PathBuf::from(path), self.shell().await?);
                embed(Embedding::Shell(shell));
                // It is there to be seen.
                return Ok(String::new());
            }
            let r = self.resolve(&l).await;
            Ok(self.run(l, r)?)
        })
    }
}

fn dir_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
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
            let shell = vett_launch::shell_plan(&dir, &dir_name(&dir), &r.shell?, &term);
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
        Launch::Agent(_) => Err("an agent session is not one process".into()),
    }
}
