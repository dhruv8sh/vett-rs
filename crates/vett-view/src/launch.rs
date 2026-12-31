//! Opening the agent session a page asks for, the same way `vett task launch` does: the
//! daemon plans it (the issue, persona, context files and the project's settings), the
//! launcher of `agent.launch.launcher` opens it here, and only a session that opened is
//! recorded. The CLI shares what does not need its flags.
//!
//! The agent itself runs in the daemon ([`hosted`]); what opens is a terminal that shows it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use vett_api::{
    SelectionRequestDto, SettingsDto, StatusDto, TaskDto, TaskLaunchPlanDto, TaskLaunchReq,
    TaskLaunchedReq, TaskQuery, routes,
};
use vett_client::Client;
use vett_launch::launcher::{LaunchEnv, LaunchError, LaunchInput, LaunchOutcome, PreparedLaunch};
use vett_launch::{Attached, Embedded, Mode, apps, launchers, refs, terminal};
use vett_session::{Info, Start};

/// An interactive agent session in a worktree, as a page asks for it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentLaunch {
    /// The worktree.
    pub path: String,
    /// The task's slug: its session starts with its issue, persona and context, and is
    /// recorded. Without one the agent just starts in `path`.
    #[serde(default)]
    pub task: Option<String>,
    /// The task's project, as slugs repeat across projects.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    /// Files to put in context, relative to the worktree or absolute.
    #[serde(default)]
    pub files: Vec<String>,
    /// `plan`, `edit`, `auto` or one of Claude Code's own; unset: the project's setting.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// The terminal to open; unset or `default`: `apps.terminal`.
    #[serde(default)]
    pub terminal: Option<String>,
    /// The person agreed to run it without any permission checks. Never read from a page.
    #[serde(skip)]
    pub understood: bool,
}

/// Why no session opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotLaunched {
    /// It would run any command without asking: ask the person, then launch this.
    AskBypass(Box<AgentLaunch>),
    Failed(String),
}

impl From<String> for NotLaunched {
    fn from(why: String) -> Self {
        NotLaunched::Failed(why)
    }
}

/// What to tell the person before a session that skips every permission check.
pub const BYPASS_WARNING: &str = "bypassPermissions lets the agent run any command without \
     asking, including deleting files and pushing code.";

/// The programs of the config file. What is unset comes from the daemon, then the defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Programs {
    /// Whether the config file was read here: what is unset is then not in it, whatever the
    /// daemon read when it started.
    pub read: bool,
    /// `terminal.command`.
    pub terminal: Option<String>,
    /// `agents`: programs by agent name.
    pub agents: BTreeMap<String, PathBuf>,
}

fn text(settings: Option<&SettingsDto>, key: &str) -> Option<String> {
    let text = settings?.get(key)?.as_text()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn given(v: Option<&String>) -> Option<String> {
    v.map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// What launchers find on this machine. `terminal` is this launch's own choice.
pub fn environment(
    settings: Option<&SettingsDto>,
    programs: &Programs,
    terminal: Option<&str>,
) -> LaunchEnv {
    // A value the daemon took from the config file is read fresh from the file, if we have it.
    let configured = || match settings.and_then(|s| s.get("apps.terminal")) {
        Some(t) if !(programs.read && t.from_config && t.source == "global") => {
            apps::terminal_program(t.as_text())
        }
        _ => programs.terminal.clone(),
    };
    let program = terminal.map(str::to_owned).or_else(configured);
    let (terminal, terminal_error) = match terminal::choose_here(program.as_deref()) {
        Ok(t) => (Some(t), None),
        Err(e) => (None, Some(e)),
    };
    let default = LaunchEnv::default();
    LaunchEnv {
        terminal,
        terminal_error,
        programs: programs.agents.clone(),
        vscode_cmd: text(settings, "apps.vscode").unwrap_or(default.vscode_cmd),
        uri_delay_ms: default.uri_delay_ms,
    }
}

/// The launch modes a page names: `edit`, or any Claude Code mode by its own name.
fn mode(name: Option<&str>) -> Result<Option<Mode>, String> {
    match name {
        None => Ok(None),
        Some("edit") => Ok(Some(Mode::AcceptEdits)),
        Some(m) => Mode::parse(m)
            .map(Some)
            .ok_or_else(|| format!("unknown launch mode `{m}`; use plan, edit or auto")),
    }
}

/// What the daemon plans for the session of the task `key`.
async fn planned(
    client: &Client,
    key: &str,
    l: &AgentLaunch,
    mode: Option<Mode>,
    prompt: &str,
) -> Result<TaskLaunchPlanDto, String> {
    let req = TaskLaunchReq {
        mentions: refs::extract(prompt),
        selection: SelectionRequestDto {
            model: given(l.model.as_ref()),
            effort: given(l.effort.as_ref()),
            permission_mode: mode.map(|m| m.as_str().to_owned()),
            ..SelectionRequestDto::default()
        },
    };
    let query = TaskQuery {
        project: l.project.clone(),
    };
    client
        .post_query(&routes::task_launch_plan(key), &query, &req)
        .await
        .map_err(|e| e.body().message)
}

/// What a session starts with.
struct Session {
    mode: Mode,
    effort: Option<String>,
    model: Option<String>,
    persona: Option<String>,
    note: Option<String>,
    prompt: String,
    attached: Vec<Attached>,
    /// The project's main checkout, to open an editor at.
    root: Option<PathBuf>,
    warnings: Vec<String>,
}

/// `l`'s session: as the daemon plans it for a task, else only what `l` says.
async fn session(client: &Client, l: &AgentLaunch) -> Result<Session, String> {
    let worktree = Path::new(&l.path);
    let asked = mode(given(l.mode.as_ref()).as_deref())?;
    let mut attached = Vec::new();
    for file in &l.files {
        if !worktree.join(file).exists() {
            return Err(format!("no such file in the worktree: {file}"));
        }
        attached.push(refs::attach(worktree, worktree, Path::new(file)));
    }
    let prompt = given(l.prompt.as_ref()).unwrap_or_default();
    if let Some(task) = given(l.task.as_ref()) {
        let plan = planned(client, &task, l, asked, &prompt).await?;
        let (attached, missing) = refs::with_context(worktree, &plan.context, attached);
        let mut warnings = plan.warnings;
        warnings.extend(missing);
        return Ok(Session {
            mode: Mode::parse(&plan.mode)
                .ok_or_else(|| format!("the daemon planned an unknown mode `{}`", plan.mode))?,
            effort: plan.effort,
            model: plan.model,
            persona: plan.persona,
            note: plan.note,
            prompt: refs::with_issue(plan.issue.as_deref(), prompt),
            attached,
            root: plan.project_root.map(PathBuf::from),
            warnings,
        });
    }
    let effort = given(l.effort.as_ref());
    if let Some(e) = &effort
        && vett_launch::parse_effort(e).is_none()
    {
        let known = vett_launch::EFFORTS.join(", ");
        return Err(format!("unknown effort `{e}`; use one of {known}"));
    }
    let (attached, _) = refs::with_context(worktree, &[], attached);
    Ok(Session {
        mode: asked.unwrap_or(Mode::Default),
        effort,
        model: given(l.model.as_ref()),
        persona: None,
        note: None,
        prompt,
        attached,
        root: None,
        warnings: Vec::new(),
    })
}

/// `programs`, with what the daemon's config file says for the unset ones.
async fn filled(client: &Client, programs: &Programs) -> Programs {
    let mut out = programs.clone();
    // An older daemon, or one that cannot say: the defaults.
    if let Ok(status) = client.get::<StatusDto>(routes::STATUS).await {
        for (agent, program) in status.programs {
            out.agents.entry(agent).or_insert_with(|| program.into());
        }
    }
    out
}

/// What a frontend shows in its own terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Embedding {
    /// A shell, which the frontend runs itself.
    Shell(Embedded),
    /// An agent's session in the daemon, to attach to.
    Agent(Info),
}

pub type Embed = dyn Fn(Embedding) + Send + Sync;

/// Where the agent of a launch runs and what shows it.
#[derive(Debug, Clone)]
pub struct Hosting {
    /// The daemon's sessions.
    pub sessions: vett_session::Client,
    pub title: String,
    pub task: Option<String>,
    pub project: Option<String>,
    /// Whether windows open to show the agents, else the caller attaches to them.
    pub windows: bool,
}

/// Runs `prepared` with its agents in the daemon, where they go on whatever becomes of the
/// terminals showing them. Blocks. See [`PreparedLaunch::execute`] for `scratch`.
pub fn hosted(
    mut prepared: PreparedLaunch,
    to: &Hosting,
    scratch: &Path,
) -> Result<(LaunchOutcome, Vec<Info>), LaunchError> {
    let mut started = Vec::new();
    let failed = |e: vett_session::SessionError| LaunchError::Io {
        message: format!("cannot start the agent's session: {e}"),
        hint: None,
    };
    let done = prepared
        .host_agents(|plan| {
            let (session, vett) = to.sessions.start(Start {
                title: to.title.clone(),
                task: to.task.clone(),
                project: to.project.clone(),
                cwd: plan.cwd.clone(),
                command: plan.command.clone(),
                env: vett_session::environment(),
                paste: plan.paste.clone(),
                at_once: false,
            })?;
            let vett = vett.unwrap_or_else(|| "vett".into()).into_os_string();
            let id = session.id.clone().into();
            started.push(session);
            let attach = vec![vett, "session".into(), "attach".into(), id];
            Ok(to.windows.then_some(attach))
        })
        .map_err(failed)
        .and_then(|()| prepared.execute(scratch));
    if done.is_err() {
        // Nobody would see them.
        for s in &started {
            let _ = to.sessions.stop(&s.id);
        }
    }
    done.map(|outcome| (outcome, started))
}

/// Opens the session `l` asks for: `Ok` says where, and what to know about it. The prompt
/// goes to `scratch` when it can be handed over in no other way.
pub async fn open_agent(
    client: &Client,
    l: AgentLaunch,
    programs: &Programs,
    scratch: &Path,
) -> Result<String, NotLaunched> {
    open_agent_in(client, l, programs, scratch, None).await
}

/// [`open_agent`], in the frontend's own terminal if it has one and `l` names no other.
pub async fn open_agent_in(
    client: &Client,
    l: AgentLaunch,
    programs: &Programs,
    scratch: &Path,
    embed: Option<&Embed>,
) -> Result<String, NotLaunched> {
    let worktree = PathBuf::from(&l.path);
    if !worktree.is_dir() {
        return Err(format!("the worktree is missing: {}", l.path).into());
    }
    let programs = filled(client, programs).await;
    let settings = client.settings(l.project.as_deref()).await.ok();
    let settings = settings.as_ref();
    let id =
        text(settings, "agent.launch.launcher").unwrap_or_else(|| launchers::DEFAULT.to_owned());
    let launcher = launchers::default_registry()
        .get(&id)
        .map_err(|e| said(&e))?;
    let s = session(client, &l).await?;
    let mode = if launcher.capabilities().supports_mode {
        s.mode
    } else {
        Mode::Default
    };
    if mode.is_bypass() && !l.understood {
        return Err(NotLaunched::AskBypass(Box::new(l)));
    }

    let at_root = settings
        .and_then(|s| s.get("agent.launch.vscode_at_root"))
        .and_then(vett_api::SettingDto::as_bool);
    let terminal = given(l.terminal.as_ref()).filter(|t| t != "default");
    let embed = embed.filter(|_| terminal.is_none());
    let mut env = environment(settings, &programs, terminal.as_deref());
    if embed.is_some() {
        // Launchers plan a window; which one does not matter, as none is opened.
        env.terminal = Some(terminal::Terminal {
            kind: terminal::Kind::Kitty,
            program: "vett".into(),
        });
        env.terminal_error = None;
    }
    let task = given(l.task.as_ref());
    let name = task.clone().unwrap_or_else(|| {
        let dir = worktree.file_name().map(|n| n.to_string_lossy().into());
        dir.unwrap_or_else(|| l.path.clone())
    });
    let prepared = launcher
        .prepare(&LaunchInput {
            task: name.clone(),
            worktree,
            workspace: s
                .root
                .filter(|_| id.starts_with("vscode") && at_root == Some(true)),
            prompt: s.prompt,
            attached: s.attached,
            mode: s.mode,
            effort: s.effort.clone(),
            model: s.model,
            persona: s.persona,
            note: s.note,
            env,
        })
        .map_err(|e| said(&e))?;
    let to = Hosting {
        sessions: client.sessions(),
        title: name.clone(),
        task: task.clone(),
        project: l.project.clone(),
        windows: embed.is_none(),
    };
    let scratch = scratch.to_owned();
    let (mut outcome, started) =
        tokio::task::spawn_blocking(move || hosted(prepared, &to, &scratch))
            .await
            .map_err(|e| format!("the launch failed: {e}"))?
            .map_err(|e| said(&e))?;
    if let Some(embed) = embed {
        if !started.is_empty() {
            "vett".clone_into(&mut outcome.target);
        }
        for session in started {
            embed(Embedding::Agent(session));
        }
    }

    let mut done = vec![format!(
        "launched {} for {name} in {}",
        outcome.launcher, outcome.target
    )];
    done.extend(s.warnings);
    done.extend(outcome.warnings);
    if let Some(task) = &task {
        let req = TaskLaunchedReq {
            mode: mode.as_str().to_owned(),
            effort: s.effort,
            terminal: outcome.target,
            launcher: Some(outcome.launcher),
        };
        let query = TaskQuery { project: l.project };
        let route = routes::task_launched(task);
        let recorded = client.post_query::<_, _, TaskDto>(&route, &query, &req);
        if let Err(e) = recorded.await {
            done.push(format!("not recorded: {}", e.body().message));
        }
    }
    Ok(done.join("; "))
}

/// A launcher's error with what to do about it.
fn said(e: &vett_launch::launcher::LaunchError) -> String {
    match e.hint() {
        Some(hint) => format!("{e}; {hint}"),
        None => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn modes_are_the_forms_words_or_claudes() {
        let of = |m: &str| mode(Some(m));
        assert_eq!(mode(None), Ok(None), "the project's setting");
        assert_eq!(of("plan"), Ok(Some(Mode::Plan)));
        assert_eq!(of("edit"), Ok(Some(Mode::AcceptEdits)));
        assert_eq!(of("auto"), Ok(Some(Mode::Auto)));
        assert!(of("yolo").unwrap_err().contains("unknown launch mode"));
    }

    #[test]
    fn a_page_cannot_agree_for_the_person() {
        let l = json!({ "path": "/w", "understood": true });
        assert!(serde_json::from_value::<AgentLaunch>(l).is_err());
    }

    #[test]
    fn the_config_files_programs_are_used() {
        let programs = Programs {
            read: true,
            terminal: Some("/opt/kitty".into()),
            agents: [("claude".to_owned(), "/opt/claude".into())].into(),
        };
        let env = environment(None, &programs, None);
        assert_eq!(
            env.terminal.as_ref().unwrap().program,
            Path::new("/opt/kitty")
        );
        assert_eq!(env.program("claude"), Path::new("/opt/claude"));
        assert_eq!(env.program("codex"), Path::new("codex"));
        let env = environment(None, &programs, Some("foot"));
        assert_eq!(env.terminal.unwrap().program, Path::new("foot"));
    }
}
