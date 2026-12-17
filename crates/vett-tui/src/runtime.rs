//! The async loop around the pure app: merges terminal input, a tick and the daemon event
//! stream into [`Msg`]s, runs [`Effect`]s on spawned tasks, and draws after each message that
//! may change the screen (see [`step`]).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream, KeyEventKind};
use futures::{FutureExt, StreamExt};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use vett_api::{
    BuildDto, BuildListParams, BuildLogDto, BuildLogParams, CancelBuildReq, CreateTaskReq,
    ErrorBody, ErrorCode, ForgeMetaParams, IssueRef, ListDto, ListParams, PullRequestDto,
    ReviewListParams, ReviewLogParams, ReviewRequestsParams, ScopeParam, StartReviewsRequest,
    StateParam, StatusDto, StreamFrameDto, SuggestBaseReq, TaskDto, TaskLaunchedReq, TaskQuery,
    routes,
};
use vett_client::{Client, ClientError, Since};

use crate::app::{App, FetchOptions, step};
use crate::effect::Effect;
use crate::msg::{Connection, Done, Loaded, Msg, Resource};
use crate::terminal::TerminalGuard;
use crate::ui;
use crate::views::author::{AuthorCall, AuthorReply};

const TICK: Duration = Duration::from_millis(250);
const SSE_FIRST_BACKOFF: Duration = Duration::from_secs(1);
const SSE_MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Open PRs / review runs fetched by default.
const BUILD_LIMIT: u32 = 50;

/// How the launch form opens agent/IDE sessions (from the config file).
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `[terminal] command`; `None`: `$TERMINAL`, else the first known terminal found.
    pub terminal: Option<String>,
    /// `[agents] claude`; `None`: `claude`.
    pub claude: Option<PathBuf>,
    /// `[agents] codex`; `None`: `codex`.
    pub codex: Option<PathBuf>,
    /// Where launcher scripts go (for terminals that take no working directory).
    pub launchers: PathBuf,
    /// Runs sessions in the host's own terminal instead of a terminal window (`vett-gui`);
    /// `None`: the TUI's behaviour, a new terminal window per session.
    pub embed: Option<Embed>,
    /// Custom tabs configuration (`tabs.json`).
    pub tabs_file: Option<PathBuf>,
    /// Directory where diagnostic bug bundles are saved.
    pub captures_dir: Option<PathBuf>,
    /// Initial deep link (`vett://...`), flow JSON file, or tab id.
    pub open: Option<String>,
    /// Declarative UI/flow test script JSON (`--script`).
    pub script: Option<PathBuf>,
}

/// A command for the host's own terminal: a launched agent session or a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Embedded {
    pub title: String,
    pub cwd: PathBuf,
    pub argv: Vec<std::ffi::OsString>,
}

/// Where [`Options::embed`] sends sessions.
#[derive(Clone)]
pub struct Embed(pub Arc<dyn Fn(Embedded) + Send + Sync>);

impl std::fmt::Debug for Embed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Embed(..)")
    }
}

/// Runs the TUI until the user quits. Takes over the terminal (raw mode, alternate screen)
/// and always gives it back, on errors and panics too.
pub async fn run(client: Client, options: Options) -> anyhow::Result<()> {
    let options = Arc::new(options);
    let mut signals = Signals::new()?;
    let mut guard = TerminalGuard::new()?;
    let (tx, mut rx) = unbounded_channel::<Msg>();
    let sse = tokio::spawn(sse_loop(client.clone(), tx.clone()));
    let result = event_loop(&mut guard, &mut signals, &client, &options, &tx, &mut rx).await;
    sse.abort();
    drop(guard);
    result
}

/// Signals that would otherwise kill vett without restoring the terminal. SIGTERM, SIGHUP and
/// SIGQUIT (and a SIGINT sent from outside; Ctrl-C itself is a key in raw mode) end the loop
/// normally, so the terminal guard restores the terminal. While an editor or other command
/// runs on the real terminal, a Ctrl-C there sends SIGINT to vett too: it is swallowed.
struct Signals {
    term: Signal,
    hup: Signal,
    quit: Signal,
    int: Signal,
}

impl Signals {
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            hup: signal(SignalKind::hangup())?,
            quit: signal(SignalKind::quit())?,
            int: signal(SignalKind::interrupt())?,
        })
    }

    /// Resolves when one of the signals arrives.
    async fn any(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.hup.recv() => {}
            _ = self.quit.recv() => {}
            _ = self.int.recv() => {}
        }
    }

    /// Forgets SIGINTs received while a command ran on the terminal (they were meant for it).
    fn drop_interrupts(&mut self) {
        while let Some(Some(())) = self.int.recv().now_or_never() {}
    }
}

/// Applies `options.tabs_file`, `options.captures_dir`, `client.trace()`, and `options.open`
/// onto `app`.
pub fn configure_app(app: &mut App, client: &Client, options: &Options) -> anyhow::Result<()> {
    app.tabs_path.clone_from(&options.tabs_file);
    app.workflows_dir = options
        .tabs_file
        .as_deref()
        .and_then(|p| p.parent())
        .map(|d| d.join("workflows"));
    app.active_workflow = app
        .workflows_dir
        .as_deref()
        .and_then(vett_client::flow::active_workflow);
    app.captures_dir.clone_from(&options.captures_dir);
    app.trace = client.trace().cloned();
    if let Some(path) = &options.tabs_file {
        // An unreadable tabs.json is moved aside (never silently dropped) and the app starts
        // with defaults, so one bad file cannot lock the user out of the UI.
        let (config, warning) = vett_client::flow::load_tab_config_or_quarantine(path);
        app.tab_config = config;
        if let Some(warning) = warning {
            app.error(warning);
        }
    }
    if let Some(open) = &options.open {
        apply_open_target(app, open).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    Ok(())
}

/// Applies a `--open` target (`vett://...`, path to a flow JSON file, or a tab/view name).
pub fn apply_open_target(app: &mut App, target: &str) -> Result<(), String> {
    if target.starts_with("vett://") {
        let link = vett_api::flow::DeepLink::parse(target)?;
        return crate::script::apply_deep_link(app, &link);
    }
    let path = Path::new(target);
    if path.is_file() {
        let spec = vett_client::flow::load_tab_spec(path)?;
        app.open_transient_tab(spec);
        return Ok(());
    }
    if app.select_tab_id(target) {
        return Ok(());
    }
    Err(format!(
        "cannot open '{target}': not a vett:// URI, flow file, or tab name"
    ))
}

/// Runs a `--script` headlessly against the live daemon without needing a TTY terminal.
pub async fn run_script(
    client: Client,
    options: Options,
    script_path: &Path,
) -> anyhow::Result<vett_api::flow::ScriptReport> {
    let mut runner =
        crate::script::ScriptRunner::load(script_path).map_err(|e| anyhow::anyhow!("{e}"))?;
    let options = Arc::new(options);
    let (tx, mut rx) = unbounded_channel::<Msg>();
    let sse = tokio::spawn(sse_loop(client.clone(), tx.clone()));
    let mut app = App::new(Instant::now(), jiff::Timestamp::now());
    configure_app(&mut app, &client, &options)?;
    let mut pending = app.init();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let report = loop {
        for effect in std::mem::take(&mut pending) {
            let fetch_opts = app.prepare_fetch_for(&effect);
            spawn_effect(
                client.clone(),
                options.clone(),
                fetch_opts,
                tx.clone(),
                effect,
            );
        }
        match runner.tick(&mut app, "tui-script", options.captures_dir.as_deref()) {
            crate::script::ScriptTick::Continue(fx) => {
                pending.extend(fx);
                continue;
            }
            crate::script::ScriptTick::Wait => {}
            crate::script::ScriptTick::Finished(report) => break report,
        }
        let msg = tokio::select! {
            _ = tick.tick() => Msg::Tick { now: Instant::now(), wall: jiff::Timestamp::now() },
            Some(msg) = rx.recv() => msg,
        };
        (pending, _) = step(&mut app, msg);
    };
    sse.abort();
    Ok(report)
}

async fn event_loop(
    guard: &mut TerminalGuard,
    signals: &mut Signals,
    client: &Client,
    options: &Arc<Options>,
    tx: &UnboundedSender<Msg>,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
) -> anyhow::Result<()> {
    let mut app = App::new(Instant::now(), jiff::Timestamp::now());
    configure_app(&mut app, client, options)?;
    let mut keys = EventStream::new();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pending = app.init();
    let mut redraw = true;
    loop {
        for effect in std::mem::take(&mut pending) {
            match effect {
                Effect::Suspend { program, args, tag } => {
                    // The key reader must not compete with the command for stdin.
                    drop(keys);
                    guard.suspend();
                    let result = run_interactive(&program, &args).await;
                    signals.drop_interrupts();
                    guard.resume()?;
                    keys = EventStream::new();
                    let _ = tx.send(Msg::Resumed { tag, result });
                }
                Effect::Edit {
                    initial,
                    suffix,
                    target,
                } => {
                    drop(keys);
                    guard.suspend();
                    let result = edit(client, &initial, &suffix).await;
                    signals.drop_interrupts();
                    guard.resume()?;
                    keys = EventStream::new();
                    let _ = tx.send(Msg::Edited { target, result });
                }
                other => {
                    let fetch_opts = app.prepare_fetch_for(&other);
                    spawn_effect(
                        client.clone(),
                        options.clone(),
                        fetch_opts,
                        tx.clone(),
                        other,
                    );
                }
            }
        }
        if redraw {
            guard.terminal.draw(|frame| ui::draw(&app, frame))?;
        }
        let msg = tokio::select! {
            input = keys.next() => match input {
                Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => Msg::Key(key),
                Some(Ok(Event::Mouse(event))) => Msg::Mouse { event, at: Instant::now() },
                Some(Ok(Event::FocusLost)) => Msg::FocusLost,
                Some(Ok(_)) => {
                    // Resize and the like: just redraw.
                    redraw = true;
                    continue;
                }
                Some(Err(e)) => return Err(anyhow::anyhow!("cannot read the terminal: {e}")),
                None => return Ok(()),
            },
            _ = tick.tick() => Msg::Tick { now: Instant::now(), wall: jiff::Timestamp::now() },
            Some(msg) = rx.recv() => msg,
            () = signals.any() => return Ok(()),
        };
        (pending, redraw) = step(&mut app, msg);
        if app.quit {
            return Ok(());
        }
    }
}

fn error_text(e: &ClientError) -> String {
    let body = e.body();
    match body.hint {
        Some(hint) => format!("{} ({hint})", body.message),
        None => body.message,
    }
}

/// Runs `effect` on its own task. A panic there (a bug) is reported in the status line
/// instead of taking the TUI down; the panic hook leaves the terminal alone for it.
pub fn spawn_effect(
    client: Client,
    options: Arc<Options>,
    fetch_opts: FetchOptions,
    tx: UnboundedSender<Msg>,
    effect: Effect,
) {
    let what = format!("internal error while running {}", effect_name(&effect));
    let bulk = matches!(effect, Effect::PostReviews { .. });
    let progress = tx.clone();
    let task =
        tokio::spawn(
            async move { execute(&client, &options, &fetch_opts, &progress, effect).await },
        );
    tokio::spawn(async move {
        let msg = match task.await {
            Ok(msg) => msg,
            Err(e) if e.is_panic() => {
                let error = ErrorBody::internal(panic_text(e.into_panic().as_ref()));
                // A bulk post that stopped must still end, or the next one waits forever.
                Some(if bulk {
                    Msg::BulkPostFinished { error: Some(error) }
                } else {
                    Msg::Failed { what, error }
                })
            }
            Err(_) => None,
        };
        if let Some(msg) = msg {
            let _ = tx.send(msg);
        }
    });
}

fn effect_name(effect: &Effect) -> &'static str {
    match effect {
        Effect::Fetch(_) => "a fetch",
        Effect::FetchBuildLog { .. } | Effect::FetchReviewLog { .. } => "a log read",
        Effect::CancelBuild { .. } => "a build cancel",
        Effect::RerunBuild { .. } => "a build rerun",
        Effect::StartReviews { .. } => "a review start",
        Effect::FetchReviewGuides { .. } => "a review guide lookup",
        Effect::RememberGuide { .. } => "a review guide change",
        Effect::CancelReview { .. } => "a review cancel",
        Effect::DeleteReviews { .. } => "a review delete",
        Effect::SaveDraft { .. } => "a draft save",
        Effect::PostReview { .. } => "a review post",
        Effect::PostReviews { .. } => "a bulk review post",
        Effect::OpenUrl(_) => "a browser open",
        Effect::FetchSettings { .. } | Effect::FetchProjects => "a settings fetch",
        Effect::SetSetting { .. } | Effect::UnsetSetting { .. } => "a settings change",
        Effect::ListFiles { .. } => "a file listing",
        Effect::Launch(_) | Effect::LaunchPlain { .. } => "a claude launch",
        Effect::OpenShell { .. } => "a terminal open",
        Effect::OpenVscode { .. } => "a VS Code open",
        Effect::PruneWorktrees { .. } => "a worktree prune",
        Effect::LaunchPlan { .. } => "a launch profile lookup",
        Effect::FetchSelection { .. } => "a profile list",
        Effect::ResolveSelection { .. } => "a selection preview",
        Effect::CreateTask { .. } => "a task creation",
        Effect::SetTaskPriority { .. } => "a task priority change",
        Effect::AbandonTask { .. } => "a task abandon",
        Effect::DeleteTask { .. } => "a task delete",
        Effect::SuggestBase { .. } => "a base suggestion",
        Effect::FetchMilestoneItems { .. } => "a milestone fetch",
        Effect::FetchViewItems { .. } => "a project view fetch",
        Effect::LoadMilestoneChoices { .. } | Effect::LoadLabelChoices { .. } => {
            "a milestone or label lookup"
        }
        Effect::SetMilestone { .. } | Effect::EditLabels { .. } => "a milestone or label change",
        Effect::SetParent { .. } => "a parent change",
        Effect::SetBlockedBy { .. } => "a dependency change",
        Effect::WriteFile { .. } => "an export",
        Effect::ClipboardCopy { .. } | Effect::ClipboardPaste => "a clipboard access",
        Effect::OpenPath { .. } => "a file open",
        Effect::LoadNextVersions { .. } | Effect::PlanRoll { .. } => "a milestone lookup",
        Effect::CreateMilestone { .. }
        | Effect::EditMilestone(_)
        | Effect::RollMilestone { .. }
        | Effect::CloseMilestone { .. } => "a milestone change",
        Effect::Suspend { .. } | Effect::Edit { .. } => "a terminal command",
        Effect::Author { .. } => "a pull request or issue call",
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".to_string())
}

/// Runs one non-terminal effect and returns the message answering it, if any.
#[allow(clippy::too_many_lines)]
async fn execute(
    client: &Client,
    options: &Options,
    fetch_opts: &FetchOptions,
    tx: &UnboundedSender<Msg>,
    effect: Effect,
) -> Option<Msg> {
    if matches!(effect, Effect::Fetch(Resource::MyPrs)) {
        return fetch_prs_stream(client, fetch_opts, tx).await;
    }
    if matches!(effect, Effect::Fetch(Resource::ReviewRequests)) {
        return fetch_requests_stream(client, fetch_opts, tx).await;
    }
    Some(match effect {
        Effect::Fetch(Resource::Milestones) => fetch_milestones(client, fetch_opts, tx).await,
        Effect::Fetch(resource) => match fetch(client, resource, fetch_opts).await {
            Ok(loaded) => Msg::Loaded(loaded),
            Err(e) => Msg::FetchFailed {
                resource,
                error: error_text(&e),
            },
        },
        Effect::FetchBuildLog { id, offset } => {
            let params = BuildLogParams { offset, max: None };
            match client
                .get_query::<_, BuildLogDto>(&routes::build_log(&id), &params)
                .await
            {
                Ok(chunk) => Msg::BuildLog { id, chunk },
                Err(e) => Msg::BuildLogFailed {
                    id,
                    error: error_text(&e),
                },
            }
        }
        build @ (Effect::CancelBuild { .. } | Effect::RerunBuild { .. }) => {
            execute_build(client, build).await
        }
        review @ (Effect::StartReviews { .. }
        | Effect::FetchReviewGuides { .. }
        | Effect::RememberGuide { .. }
        | Effect::CancelReview { .. }
        | Effect::FetchReviewLog { .. }
        | Effect::SaveDraft { .. }
        | Effect::PostReview { .. }) => execute_review(client, review).await,
        Effect::PostReviews { items, allow_stale } => {
            post_reviews(client, tx, items, allow_stale).await
        }
        Effect::DeleteReviews { ids } => delete_reviews(client, ids).await,
        forge @ (Effect::FetchMilestoneItems { .. }
        | Effect::FetchViewItems { .. }
        | Effect::LoadMilestoneChoices { .. }
        | Effect::LoadLabelChoices { .. }
        | Effect::SetMilestone { .. }
        | Effect::EditLabels { .. }) => execute_forge(client, forge).await,
        link @ (Effect::SetParent { .. } | Effect::SetBlockedBy { .. }) => {
            execute_link(client, link).await
        }
        milestone @ (Effect::LoadNextVersions { .. }
        | Effect::PlanRoll { .. }
        | Effect::CreateMilestone { .. }
        | Effect::EditMilestone(_)
        | Effect::RollMilestone { .. }
        | Effect::CloseMilestone { .. }) => execute_milestone(client, milestone).await,
        Effect::WriteFile { path, text } => match tokio::fs::write(&path, text).await {
            Ok(()) => Msg::Done(Done::Written(path)),
            Err(e) => Msg::Failed {
                what: format!("cannot write {path}"),
                error: ErrorBody::internal(e.to_string()),
            },
        },
        Effect::ClipboardCopy { text, what } => {
            let result = tokio::task::spawn_blocking(move || {
                vett_launch::clipboard::copy(&text).map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            Msg::ClipboardCopied { what, result }
        }
        Effect::OpenPath { path, reveal } => {
            let shown = path.clone();
            let result = tokio::task::spawn_blocking(move || {
                vett_client::trace::open_path(std::path::Path::new(&path), reveal)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match result {
                Ok(()) => return None,
                Err(e) => Msg::Failed {
                    what: format!("cannot open {shown}"),
                    error: ErrorBody::new(ErrorCode::Unavailable, e),
                },
            }
        }
        Effect::ClipboardPaste => {
            let result = tokio::task::spawn_blocking(|| {
                vett_launch::clipboard::paste().map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            Msg::ClipboardPasted(result)
        }
        Effect::ListFiles { worktree } => {
            let dir = PathBuf::from(&worktree);
            let entries = tokio::task::spawn_blocking(move || vett_launch::files::list(&dir))
                .await
                .unwrap_or_default();
            Msg::Files { worktree, entries }
        }
        worktree @ (Effect::Launch(_)
        | Effect::OpenShell { .. }
        | Effect::OpenVscode { .. }
        | Effect::LaunchPlain { .. }
        | Effect::PruneWorktrees { .. }) => execute_worktree(client, options, worktree).await,
        Effect::LaunchPlan {
            task_id,
            project,
            mentions,
            seq,
            selection,
        } => launch_plan(client, task_id, project, mentions, seq, selection).await,
        selection @ (Effect::FetchSelection { .. } | Effect::ResolveSelection { .. }) => {
            execute_selection(client, selection).await
        }
        create @ Effect::CreateTask { .. } => create_task(client, create).await,
        Effect::SetTaskPriority { id, priority } => {
            match client
                .put::<_, TaskDto>(
                    &routes::task_priority(&id),
                    &vett_api::SetPriorityReq { priority },
                )
                .await
            {
                Ok(task) => Msg::Done(Done::TaskUpdated(Box::new(task))),
                Err(e) => Msg::Failed {
                    what: "cannot change the task's priority".to_string(),
                    error: e.body(),
                },
            }
        }
        Effect::AbandonTask {
            id,
            slug,
            remove_worktree,
            force,
        } => match client
            .post::<_, TaskDto>(
                &routes::task_abandon(&id),
                &vett_api::AbandonTaskReq {
                    remove_worktree,
                    force,
                },
            )
            .await
        {
            Ok(_) => Msg::Done(Done::TaskAbandoned {
                slug,
                worktree_removed: remove_worktree,
            }),
            Err(e) => Msg::Failed {
                what: format!("cannot abandon {slug}"),
                error: e.body(),
            },
        },
        Effect::DeleteTask {
            id,
            slug,
            remove_worktree,
            force,
            delete_branch,
        } => match client
            .delete_query::<_, vett_api::DeletedTaskDto>(
                &routes::task(&id),
                &vett_api::DeleteTaskQuery {
                    project: None,
                    remove_worktree,
                    force,
                    delete_branch,
                },
            )
            .await
        {
            Ok(deleted) => Msg::Done(Done::TaskDeleted {
                slug,
                worktree_removed: remove_worktree,
                branch_deleted: deleted.branch_deleted,
                branch_error: deleted.branch_error,
            }),
            Err(e) => Msg::TaskDeleteFailed {
                id,
                slug,
                delete_branch,
                error: e.body(),
            },
        },
        Effect::SuggestBase { project, issue } => suggest_base(client, project, issue).await,
        settings @ (Effect::FetchSettings { .. }
        | Effect::SetSetting { .. }
        | Effect::UnsetSetting { .. }
        | Effect::FetchProjects) => execute_settings(client, settings).await,
        Effect::OpenUrl(url) => match open_url(client, &url).await {
            Ok(()) => return None,
            Err(error) => Msg::Failed {
                what: format!("cannot open {url}"),
                error: ErrorBody::new(ErrorCode::Unavailable, error),
            },
        },
        Effect::Author { session, call } => Msg::Author {
            session,
            reply: author(client, call).await,
        },
        terminal @ (Effect::Suspend { .. } | Effect::Edit { .. }) => Msg::Failed {
            what: format!("internal: {terminal:?}"),
            error: ErrorBody::internal("terminal effects run on the main loop"),
        },
    })
}

/// The terminal-opening effects of [`execute`]: launches, shells, and the worktree prune.
async fn execute_worktree(client: &Client, options: &Options, effect: Effect) -> Msg {
    match effect {
        Effect::Launch(spec) => launch(client, options, spec).await,
        Effect::OpenShell { path, project } => open_shell(client, options, path, project).await,
        Effect::OpenVscode { path, project } => open_vscode(client, path, project).await,
        Effect::LaunchPlain { path, project } => launch_plain(client, options, path, project).await,
        Effect::PruneWorktrees {
            dry_run,
            force,
            suggested,
            delete_branch,
            only,
        } => {
            let req = vett_api::PruneReq {
                dry_run,
                force,
                suggested,
                delete_branch,
                only,
                ..vett_api::PruneReq::default()
            };
            Msg::WorktreesPruned {
                dry_run,
                suggested,
                result: client.worktree_prune(&req).await.map_err(|e| e.body()),
            }
        }
        other => Msg::Failed {
            what: format!("internal: {other:?}"),
            error: ErrorBody::internal("not a worktree effect"),
        },
    }
}

/// The settings effects of [`execute`].
async fn execute_settings(client: &Client, effect: Effect) -> Msg {
    match effect {
        Effect::FetchSettings { project } => Msg::Settings {
            result: client
                .settings(project.as_deref())
                .await
                .map_err(|e| e.body()),
            project,
        },
        Effect::SetSetting {
            project,
            key,
            value,
        } => Msg::SettingSaved {
            result: client
                .set_setting(&key, project.as_deref(), value)
                .await
                .map_err(|e| e.body()),
            project,
            reset: false,
        },
        Effect::UnsetSetting { project, key } => Msg::SettingSaved {
            result: client
                .unset_setting(&key, project.as_deref())
                .await
                .map_err(|e| e.body()),
            project,
            reset: true,
        },
        Effect::FetchProjects => Msg::Projects(
            client
                .get::<Vec<vett_api::ProjectDto>>(routes::PROJECTS)
                .await
                .map_err(|e| e.body()),
        ),
        other => Msg::Failed {
            what: format!("internal: {other:?}"),
            error: ErrorBody::internal("not a settings effect"),
        },
    }
}

/// Asks the daemon for a base suggestion ([`Effect::SuggestBase`]).
async fn suggest_base(
    client: &Client,
    project: Option<String>,
    issue: Option<(String, u64)>,
) -> Msg {
    let cwd = match project {
        Some(_) => None,
        None => std::env::current_dir()
            .ok()
            .map(|d| d.display().to_string()),
    };
    let req = SuggestBaseReq {
        project: project.clone(),
        cwd,
        issue: issue.map(|(repo, number)| IssueRef { repo, number }),
        ..SuggestBaseReq::default()
    };
    Msg::BaseSuggested {
        project,
        result: client.suggest_base(&req).await.map_err(|e| e.body()),
    }
}

/// Creates the task of an [`Effect::CreateTask`].
async fn create_task(client: &Client, effect: Effect) -> Msg {
    let Effect::CreateTask {
        name,
        project,
        base,
        priority,
        launch,
        prompt,
        issue,
        pr,
    } = effect
    else {
        return Msg::Failed {
            what: "internal".to_string(),
            error: ErrorBody::internal("not a task creation"),
        };
    };
    let cwd = match project {
        Some(_) => None,
        None => std::env::current_dir()
            .ok()
            .map(|d| d.display().to_string()),
    };
    let req = CreateTaskReq {
        name,
        project,
        cwd,
        kind: None,
        base,
        owned_paths: Vec::new(),
        priority: Some(priority),
        issue,
        pr,
        adopt_pr: None,
    };
    let untrusted = req.pr.is_some();
    match client.post::<_, TaskDto>(routes::TASKS, &req).await {
        Ok(task) => Msg::Done(Done::TaskCreated {
            task: Box::new(task),
            launch,
            prompt,
            untrusted,
        }),
        Err(e) => Msg::Failed {
            what: "cannot create the task".to_string(),
            error: e.body(),
        },
    }
}

/// The start dialogs' catalog and preview effects of [`execute`].
async fn execute_selection(client: &Client, effect: Effect) -> Msg {
    match effect {
        Effect::FetchSelection { project } => {
            let result = client.selection(&project).await.map_err(|e| e.body());
            Msg::Selection { project, result }
        }
        Effect::ResolveSelection {
            seq,
            project,
            kind,
            selection,
        } => {
            let request = vett_api::ResolveRequestDto { kind, selection };
            let result = client
                .resolve_selection(&project, &request)
                .await
                .map_err(|e| e.body());
            Msg::SelectionResolved { seq, result }
        }
        other => unreachable!("not a selection effect: {other:?}"),
    }
}

/// Resolves the profile, persona and context of a task's session.
async fn launch_plan(
    client: &Client,
    task_id: String,
    project: String,
    mentions: Vec<String>,
    seq: u64,
    selection: vett_api::SelectionRequestDto,
) -> Msg {
    let result = client
        .post_query::<_, _, vett_api::TaskLaunchPlanDto>(
            &routes::task_launch_plan(&task_id),
            &TaskQuery {
                project: Some(project),
            },
            &vett_api::TaskLaunchReq {
                mentions,
                selection,
            },
        )
        .await;
    Msg::LaunchPlan {
        task_id,
        seq,
        result: result.map_err(|e| e.body()),
    }
}

/// `apps.terminal` of the project (the config file's `[terminal] command` is its global
/// layer), else what the TUI was started with.
async fn choose_terminal(
    client: &Client,
    options: &Options,
    project: &str,
) -> Result<vett_launch::terminal::Terminal, ErrorBody> {
    let setting = app_setting(client, Some(project), "apps.terminal")
        .await
        .and_then(|c| vett_launch::apps::terminal_program(Some(&c)))
        .or_else(|| options.terminal.clone());
    vett_launch::terminal::choose_here(setting.as_deref()).map_err(|e| {
        ErrorBody::new(ErrorCode::DependencyMissing, e.to_string()).with_hint(e.hint())
    })
}

fn spawn_failed(terminal: &vett_launch::terminal::Terminal, e: &std::io::Error) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::DependencyMissing,
        format!("cannot start {}: {e}", terminal.program.display()),
    )
}

fn dir_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Opens a terminal with `$SHELL` in the worktree.
async fn open_shell(client: &Client, options: &Options, path: String, project: String) -> Msg {
    let failed = |error: ErrorBody| Msg::Failed {
        what: format!("cannot open a terminal in {path}"),
        error,
    };
    let shell = std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .map_or_else(|| PathBuf::from("/bin/sh"), PathBuf::from);
    if let Some(embed) = &options.embed {
        (embed.0)(Embedded {
            title: dir_name(&path),
            cwd: PathBuf::from(&path),
            argv: vec![shell.into_os_string()],
        });
        return Msg::Done(Done::ShellOpened {
            terminal: "vett".to_string(),
            path,
        });
    }
    let terminal = match choose_terminal(client, options, &project).await {
        Ok(t) => t,
        Err(e) => return failed(e),
    };
    let plan = vett_launch::shell_plan(Path::new(&path), &dir_name(&path), &shell, &terminal);
    if let Err(e) = vett_launch::spawn(&plan) {
        return failed(spawn_failed(&terminal, &e));
    }
    Msg::Done(Done::ShellOpened {
        terminal: terminal.kind.name().to_string(),
        path,
    })
}

/// Opens `apps.vscode` (default `code`) at `path`.
async fn open_vscode(client: &Client, path: String, project: String) -> Msg {
    let failed = |message: String| Msg::Failed {
        what: format!("cannot open VS Code in {path}"),
        error: ErrorBody::new(ErrorCode::DependencyMissing, message),
    };
    let cmd = app_setting(client, Some(&project), "apps.vscode")
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "code".to_string());
    let argv = match vett_launch::apps::editor_argv(&cmd, Path::new(&path)) {
        Ok(a) => a,
        Err(e) => return failed(e),
    };
    let program = argv[0].to_string_lossy().into_owned();
    let mut child = match tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return failed(format!("cannot run {program}: {e}")),
    };
    match child.wait().await {
        Ok(status) if status.success() => Msg::Done(Done::VscodeOpened { path }),
        Ok(status) => failed(format!("{program} exited with {status}")),
        Err(e) => failed(format!("{program}: {e}")),
    }
}

async fn launch_env(
    client: &Client,
    options: &Options,
    project: &str,
) -> vett_launch::launcher::LaunchEnv {
    let (terminal, terminal_error) = if let Ok(t) = choose_terminal(client, options, project).await
    {
        (Some(t), None)
    } else {
        let setting = app_setting(client, Some(project), "apps.terminal")
            .await
            .and_then(|c| vett_launch::apps::terminal_program(Some(&c)))
            .or_else(|| options.terminal.clone());
        (
            None,
            vett_launch::terminal::choose_here(setting.as_deref()).err(),
        )
    };
    let vscode_cmd = app_setting(client, Some(project), "apps.vscode")
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "code".to_string());
    let browser_cmd = app_setting(client, Some(project), "apps.browser")
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    // Embedded sessions never open a terminal window: any terminal will do for planning.
    let (terminal, terminal_error) = if options.embed.is_some() {
        (
            Some(terminal.unwrap_or(vett_launch::terminal::Terminal {
                kind: vett_launch::terminal::Kind::Kitty,
                program: PathBuf::from("vett-gui"),
            })),
            None,
        )
    } else {
        (terminal, terminal_error)
    };
    vett_launch::launcher::LaunchEnv {
        terminal,
        terminal_error,
        script_dir: options.launchers.clone(),
        claude_bin: options
            .claude
            .clone()
            .unwrap_or_else(|| PathBuf::from("claude")),
        codex_bin: options
            .codex
            .clone()
            .unwrap_or_else(|| PathBuf::from("codex")),
        vscode_cmd,
        browser_cmd,
        ..vett_launch::launcher::LaunchEnv::default()
    }
}

fn launch_error_body(err: &vett_launch::launcher::LaunchError) -> ErrorBody {
    let hint = err.hint();
    let code = match err {
        vett_launch::launcher::LaunchError::Terminal(_)
        | vett_launch::launcher::LaunchError::DependencyMissing { .. } => {
            ErrorCode::DependencyMissing
        }
        vett_launch::launcher::LaunchError::UnknownLauncher { .. } => ErrorCode::Usage,
        vett_launch::launcher::LaunchError::PromptTooLong(_)
        | vett_launch::launcher::LaunchError::Invalid { .. }
        | vett_launch::launcher::LaunchError::Io { .. } => ErrorCode::Invalid,
    };
    let body = ErrorBody::new(code, err.to_string());
    match hint {
        Some(h) => body.with_hint(h),
        None => body,
    }
}

/// Runs blocking launcher steps (CLI waits, focus delay, clipboard) off the Tokio worker pool.
async fn execute_prepared(
    mut prepared: vett_launch::launcher::PreparedLaunch,
    dir: PathBuf,
    embed: Option<&Embed>,
) -> Result<vett_launch::launcher::LaunchOutcome, ErrorBody> {
    if let Some(embed) = embed {
        // Terminal windows become sessions in the host; the other steps run as usual.
        let title = prepared.target.clone();
        prepared.steps.retain(|step| match step {
            vett_launch::launcher::LaunchStep::SpawnTerminal(plan) => {
                (embed.0)(Embedded {
                    title: title.clone(),
                    cwd: plan.cwd.clone(),
                    argv: plan.claude.clone(),
                });
                false
            }
            _ => true,
        });
        prepared.target = "vett".to_string();
    }
    tokio::task::spawn_blocking(move || prepared.execute(&dir))
        .await
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, format!("launcher task failed: {e}")))?
        .map_err(|e| launch_error_body(&e))
}

/// Opens the configured default launcher without a prompt in the worktree.
async fn launch_plain(client: &Client, options: &Options, path: String, project: String) -> Msg {
    let name = dir_name(&path);
    let failed = |error: ErrorBody| Msg::Failed {
        what: format!("cannot launch session in {path}"),
        error,
    };
    if !Path::new(&path).is_dir() {
        return failed(ErrorBody::new(
            ErrorCode::NotFound,
            format!("worktree is missing on disk: {path}"),
        ));
    }
    let launcher_id = app_setting(client, Some(&project), "agent.launch.launcher")
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "claude".to_string());
    let registry = vett_launch::launchers::default_registry();
    let launcher = match registry.get(&launcher_id) {
        Ok(l) => l,
        Err(e) => return failed(launch_error_body(&e)),
    };
    let env = launch_env(client, options, &project).await;
    let input = vett_launch::launcher::LaunchInput {
        task: name.clone(),
        worktree: PathBuf::from(&path),
        workspace: None,
        prompt: String::new(),
        attached: Vec::new(),
        mode: vett_launch::Mode::Default,
        effort: None,
        model: None,
        persona: None,
        env,
    };
    let prepared = match launcher.prepare(&input) {
        Ok(p) => p,
        Err(e) => return failed(launch_error_body(&e)),
    };
    let outcome =
        match execute_prepared(prepared, options.launchers.clone(), options.embed.as_ref()).await {
            Ok(o) => o,
            Err(e) => return failed(e),
        };
    Msg::Done(Done::Launched {
        slug: name,
        terminal: outcome.target,
        warning: (!outcome.warnings.is_empty()).then(|| outcome.warnings.join("; ")),
    })
}

/// Opens the selected launcher for `spec` and records the launch with the daemon.
async fn launch(client: &Client, options: &Options, spec: crate::effect::LaunchSpec) -> Msg {
    let failed = |error: ErrorBody| Msg::Failed {
        what: format!("cannot launch {} for {}", spec.launcher, spec.slug),
        error,
    };
    if !Path::new(&spec.worktree).is_dir() {
        return failed(
            ErrorBody::new(
                ErrorCode::NotFound,
                format!(
                    "the worktree of {} is missing: {}",
                    spec.slug, spec.worktree
                ),
            )
            .with_hint("delete or abandon the task in 5 Tasks (press x)"),
        );
    }
    let registry = vett_launch::launchers::default_registry();
    let launcher = match registry.get(&spec.launcher) {
        Ok(l) => l,
        Err(e) => return failed(launch_error_body(&e)),
    };
    let effective_mode = if launcher.capabilities().supports_mode {
        spec.mode
    } else {
        vett_launch::Mode::Default
    };
    let env = launch_env(client, options, &spec.project).await;
    let input = vett_launch::launcher::LaunchInput {
        task: spec.slug.clone(),
        worktree: PathBuf::from(&spec.worktree),
        workspace: spec.workspace.map(PathBuf::from),
        prompt: spec.prompt.clone(),
        attached: spec
            .files
            .iter()
            .map(|f| vett_launch::Attached {
                mention: vett_launch::refs::mention(f),
                add_dir: None,
            })
            .collect(),
        mode: spec.mode,
        effort: spec.effort.clone(),
        model: spec.model.clone(),
        persona: spec.persona.clone(),
        env,
    };
    let prepared = match launcher.prepare(&input) {
        Ok(p) => p,
        Err(e) => return failed(launch_error_body(&e)),
    };
    let outcome =
        match execute_prepared(prepared, options.launchers.clone(), options.embed.as_ref()).await {
            Ok(o) => o,
            Err(e) => return failed(e),
        };
    let recorded = client
        .post_query::<_, _, TaskDto>(
            &routes::task_launched(&spec.task_id),
            &TaskQuery {
                project: Some(spec.project.clone()),
            },
            &TaskLaunchedReq {
                mode: effective_mode.as_str().to_string(),
                effort: spec.effort.clone(),
                terminal: outcome.target.clone(),
                launcher: Some(outcome.launcher.clone()),
            },
        )
        .await;
    let mut warnings = outcome.warnings;
    if let Err(e) = &recorded {
        warnings.push(format!("daemon did not record it: {}", error_text(e)));
    }
    Msg::Done(Done::Launched {
        slug: spec.slug,
        terminal: outcome.target,
        warning: (!warnings.is_empty()).then(|| warnings.join("; ")),
    })
}

/// Posts `items` one after another (never concurrently, never retried), sending each outcome
/// as it ends.
async fn post_reviews(
    client: &Client,
    tx: &UnboundedSender<Msg>,
    items: Vec<crate::effect::BulkPostItem>,
    allow_stale: bool,
) -> Msg {
    for (index, item) in items.into_iter().enumerate() {
        let result = client
            .post_review_expecting(&item.id, allow_stale, Some(&item.expected))
            .await
            .map(Box::new)
            .map_err(|e| e.body());
        let _ = tx.send(Msg::BulkPostProgress {
            index,
            id: item.id,
            result,
        });
    }
    Msg::BulkPostFinished { error: None }
}

/// Milestones and the GitHub Projects views at once: sends the views (a failure as a board
/// warning) and answers with the milestones.
async fn fetch_milestones(
    client: &Client,
    fetch_opts: &FetchOptions,
    tx: &UnboundedSender<Msg>,
) -> Msg {
    let all = ForgeMetaParams::default();
    let (milestones, views) = futures::join!(
        fetch(client, Resource::Milestones, fetch_opts),
        client.project_views(&all)
    );
    let views = views.unwrap_or_else(|e| ListDto {
        items: Vec::new(),
        warnings: vec![vett_api::WarningDto {
            repo: String::new(),
            code: e.body().code,
            message: format!("project views unavailable: {}", error_text(&e)),
            hint: None,
            board: true,
        }],
    });
    let _ = tx.send(Msg::Loaded(Loaded::ProjectViews(views)));
    match milestones {
        Ok(loaded) => Msg::Loaded(loaded),
        Err(e) => Msg::FetchFailed {
            resource: Resource::Milestones,
            error: error_text(&e),
        },
    }
}

/// The milestone and label effects of [`execute`].
async fn execute_forge(client: &Client, effect: Effect) -> Msg {
    let only = |item: &crate::effect::ItemRef| ForgeMetaParams {
        repo: Some(item.repo.clone()),
        ..ForgeMetaParams::default()
    };
    match effect {
        Effect::FetchMilestoneItems { repo, number } => {
            let result = client
                .milestone_items(&repo, number)
                .await
                .map_err(|e| error_text(&e));
            Msg::MilestoneItems {
                repo,
                number,
                result,
            }
        }
        Effect::FetchViewItems {
            repo,
            board,
            view,
            refresh,
        } => {
            let params = vett_api::ViewItemsParams {
                repo: repo.clone(),
                board,
                view,
                refresh,
            };
            let result = client
                .project_view_items(&params)
                .await
                .map_err(|e| error_text(&e));
            Msg::ViewItems {
                repo,
                board,
                view,
                result,
            }
        }
        Effect::LoadMilestoneChoices { item } => {
            let result = client
                .milestones(&only(&item))
                .await
                .map(|l| l.items)
                .map_err(|e| e.body());
            Msg::MilestoneChoices { item, result }
        }
        Effect::LoadLabelChoices { item } => {
            let result = client
                .labels(&only(&item))
                .await
                .map(|l| l.items)
                .map_err(|e| e.body());
            Msg::LabelChoices { item, result }
        }
        Effect::SetMilestone { item, milestone } => match client
            .set_milestone(&item.repo, item.kind, item.number, milestone.as_deref())
            .await
        {
            Ok(update) => Msg::Done(Done::ItemUpdated(Box::new(update))),
            Err(e) => Msg::Failed {
                what: format!("cannot set the milestone of {}", item.label()),
                error: e.body(),
            },
        },
        Effect::EditLabels { item, add, remove } => match client
            .edit_labels(&item.repo, item.kind, item.number, &add, &remove)
            .await
        {
            Ok(update) => Msg::Done(Done::ItemUpdated(Box::new(update))),
            Err(e) => Msg::Failed {
                what: format!("cannot change the labels of {}", item.label()),
                error: e.body(),
            },
        },
        other => Msg::Failed {
            what: format!("internal: {other:?}"),
            error: ErrorBody::internal("not a forge effect"),
        },
    }
}

/// An issue's parent or blocker change.
async fn execute_link(client: &Client, effect: Effect) -> Msg {
    let (item, result, what) = match effect {
        Effect::SetParent { item, parent } => {
            let result = client.set_parent(&item.repo, item.number, parent).await;
            (item, result, "set the parent of")
        }
        Effect::SetBlockedBy { item, by, blocked } => {
            let result = client
                .set_blocked_by(&item.repo, item.number, by, blocked)
                .await;
            (item, result, "change the blockers of")
        }
        other => {
            return Msg::Failed {
                what: format!("internal: {other:?}"),
                error: ErrorBody::internal("not a link effect"),
            };
        }
    };
    match result {
        Ok(update) => Msg::Done(Done::ItemUpdated(Box::new(update))),
        Err(e) => Msg::Failed {
            what: format!("cannot {what} {}", item.label()),
            error: e.body(),
        },
    }
}

/// The next patch, minor and major versions of `repo`'s milestones.
async fn next_versions(client: &Client, repo: String) -> Msg {
    use vett_api::{BumpDto, NextMilestoneParams};
    let mut versions = Vec::new();
    for (name, bump) in [
        ("patch", BumpDto::Patch),
        ("minor", BumpDto::Minor),
        ("major", BumpDto::Major),
    ] {
        let params = NextMilestoneParams {
            repo: repo.clone(),
            bump,
        };
        match client.next_milestone(&params).await {
            Ok(next) => versions.push((name, next.version)),
            Err(e) => {
                return Msg::NextVersions {
                    repo,
                    result: Err(e.body()),
                };
            }
        }
    }
    Msg::NextVersions {
        repo,
        result: Ok(versions),
    }
}

/// Closes `milestone`, first rolling the listed items into `roll.0` when given; refused if
/// items appeared meanwhile, as in the CLI.
async fn close_milestone(
    client: &Client,
    repo: String,
    milestone: String,
    roll: Option<(String, Vec<u64>)>,
    force: bool,
) -> Msg {
    use vett_api::{CloseMilestoneReq, RollMilestoneReq};
    let mut rolled = String::new();
    if let Some((to, only)) = roll {
        let req = RollMilestoneReq {
            repo: repo.clone(),
            from: milestone.clone(),
            to: to.clone(),
            only: Some(only),
            dry_run: false,
        };
        match client.roll_milestone(&req).await {
            Ok(r) => rolled = format!(" (moved {} to {to})", items_text(r.items.len())),
            Err(e) => {
                return Msg::Failed {
                    what: format!("cannot roll {milestone} into {to}"),
                    error: e.body(),
                };
            }
        }
    }
    let req = CloseMilestoneReq {
        repo,
        milestone: milestone.clone(),
        roll_to: None,
        force,
    };
    match client.close_milestone(&req).await {
        Ok(c) => Msg::Done(Done::MilestoneChanged(format!(
            "closed {}{rolled}",
            c.milestone.title
        ))),
        Err(e) => Msg::Failed {
            what: format!("cannot close {milestone}{rolled}"),
            error: e.body(),
        },
    }
}

fn items_text(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

async fn edit_milestone(client: &Client, req: &vett_api::EditMilestoneReq) -> Msg {
    match client.edit_milestone(req).await {
        Ok(m) => Msg::Done(Done::MilestoneChanged(format!(
            "updated {} in {}",
            m.title, m.repo
        ))),
        Err(e) => Msg::Failed {
            what: format!("cannot edit {} in {}", req.milestone, req.repo),
            error: e.body(),
        },
    }
}

/// The milestone management effects of [`execute`].
async fn execute_milestone(client: &Client, effect: Effect) -> Msg {
    use vett_api::{CreateMilestoneReq, RollMilestoneReq};
    match effect {
        Effect::LoadNextVersions { repo } => next_versions(client, repo).await,
        Effect::PlanRoll {
            repo,
            from,
            to,
            close,
        } => {
            let req = RollMilestoneReq {
                repo: repo.clone(),
                from: from.clone(),
                to: to.clone(),
                only: None,
                dry_run: true,
            };
            let result = client
                .roll_milestone(&req)
                .await
                .map(Box::new)
                .map_err(|e| e.body());
            Msg::RollPlan {
                repo,
                from,
                to,
                close,
                result,
            }
        }
        Effect::EditMilestone(req) => edit_milestone(client, &req).await,
        Effect::CreateMilestone {
            repo,
            title,
            description,
            due_on,
        } => {
            let req = CreateMilestoneReq {
                repo: repo.clone(),
                title: title.clone(),
                description,
                due_on,
            };
            match client.create_milestone(&req).await {
                Ok(m) => Msg::Done(Done::MilestoneChanged(format!(
                    "created {} in {}",
                    m.title, m.repo
                ))),
                Err(e) => Msg::Failed {
                    what: format!("cannot create {title} in {repo}"),
                    error: e.body(),
                },
            }
        }
        Effect::RollMilestone {
            repo,
            from,
            to,
            only,
        } => {
            let req = RollMilestoneReq {
                repo,
                from: from.clone(),
                to: to.clone(),
                only: Some(only),
                dry_run: false,
            };
            match client.roll_milestone(&req).await {
                Ok(r) => Msg::Done(Done::MilestoneChanged(format!(
                    "moved {} from {} to {}",
                    items_text(r.items.len()),
                    r.from.title,
                    r.to.title
                ))),
                Err(e) => Msg::Failed {
                    what: format!("cannot roll {from} into {to}"),
                    error: e.body(),
                },
            }
        }
        Effect::CloseMilestone {
            repo,
            milestone,
            roll,
            force,
        } => close_milestone(client, repo, milestone, roll, force).await,
        other => Msg::Failed {
            what: format!("internal: {other:?}"),
            error: ErrorBody::internal("not a milestone effect"),
        },
    }
}

/// The review effects of [`execute`].
/// Deletes review runs one after another; a failure skips only that one.
async fn delete_reviews(client: &Client, ids: Vec<String>) -> Msg {
    let mut deleted = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        match client.delete_review(&id).await {
            Ok(run) => deleted.push(run),
            Err(e) => failed.push((id, e.body())),
        }
    }
    Msg::Done(Done::ReviewsDeleted { deleted, failed })
}

async fn execute_review(client: &Client, effect: Effect) -> Msg {
    match effect {
        Effect::StartReviews {
            prs,
            effort,
            model,
            priority,
            guides,
            force_over_cap,
            selection,
            agents,
        } => {
            let requested_at = jiff::Timestamp::now();
            let request = StartReviewsRequest {
                prs,
                effort,
                model,
                priority,
                guides,
                force_over_cap,
                selection,
                agents,
                ..StartReviewsRequest::default()
            };
            match client.start_reviews(&request).await {
                Ok(runs) => Msg::Done(Done::ReviewsStarted { runs, requested_at }),
                Err(e) => Msg::ReviewsStartFailed { error: e.body() },
            }
        }
        Effect::FetchReviewGuides { projects } => {
            let mut results = Vec::with_capacity(projects.len());
            for project in projects {
                let result = client.review_guides(&project).await.map_err(|e| e.body());
                results.push((project, result));
            }
            Msg::ReviewGuides { results }
        }
        Effect::RememberGuide { project, choice } => {
            match client.set_review_guide(&project, &choice).await {
                Ok(info) => Msg::Done(Done::GuideRemembered(Box::new(info))),
                Err(e) => Msg::Failed {
                    what: "cannot remember the review guide".to_string(),
                    error: e.body(),
                },
            }
        }
        Effect::CancelReview { id } => {
            match client
                .cancel_review(&id, Some("cancelled from the TUI"))
                .await
            {
                Ok(run) => Msg::Done(Done::ReviewCancelled(Box::new(run))),
                Err(e) => Msg::Failed {
                    what: "cannot cancel the review".to_string(),
                    error: e.body(),
                },
            }
        }
        Effect::FetchReviewLog { id, offset } => {
            let params = ReviewLogParams { offset, max: None };
            match client.review_log(&id, &params).await {
                Ok(chunk) => Msg::ReviewLog { id, chunk },
                Err(e) => Msg::ReviewLogFailed {
                    id,
                    error: error_text(&e),
                },
            }
        }
        Effect::SaveDraft { id, draft } => match client.edit_review_draft(&id, &draft).await {
            Ok(run) => Msg::Done(Done::DraftSaved(Box::new(run))),
            Err(e) => Msg::DraftSaveFailed {
                id,
                error: e.body(),
            },
        },
        Effect::PostReview {
            id,
            allow_stale,
            expected,
        } => match client
            .post_review_expecting(&id, allow_stale, Some(&expected))
            .await
        {
            Ok(run) => Msg::Done(Done::ReviewPosted(Box::new(run))),
            Err(e) => Msg::ReviewPostFailed {
                id,
                allow_stale,
                expected,
                error: e.body(),
            },
        },
        other => Msg::Failed {
            what: format!("internal: {other:?}"),
            error: ErrorBody::internal("not a review effect"),
        },
    }
}

async fn forward_stream<T, S, M>(mut stream: S, tx: &UnboundedSender<Msg>, mut make_msg: M)
where
    S: futures::Stream<Item = Result<StreamFrameDto<T>, ClientError>> + Unpin,
    M: FnMut(Result<StreamFrameDto<T>, String>) -> Msg,
{
    let mut saw_done = false;
    while let Some(item) = stream.next().await {
        match item {
            Ok(frame @ StreamFrameDto::Done { .. }) => {
                saw_done = true;
                let _ = tx.send(make_msg(Ok(frame)));
            }
            Ok(frame) => {
                let _ = tx.send(make_msg(Ok(frame)));
            }
            Err(e) => {
                saw_done = true;
                let _ = tx.send(make_msg(Err(error_text(&e))));
                break;
            }
        }
    }
    if !saw_done {
        let _ = tx.send(make_msg(Ok(StreamFrameDto::Done { has_more: false })));
    }
}

async fn fetch_prs_stream(
    client: &Client,
    fetch_opts: &FetchOptions,
    tx: &UnboundedSender<Msg>,
) -> Option<Msg> {
    let params = ListParams {
        scope: ScopeParam::All,
        cwd: None,
        state: StateParam::Open,
        mine: true,
        limit: fetch_opts.prs_limit,
        offset: 0,
        projects: fetch_opts.projects_csv(),
    };
    match client.prs_stream(&params).await {
        Ok(stream) => {
            let seq = fetch_opts.prs_seq;
            forward_stream(stream, tx, |result| Msg::PrsStream { seq, result }).await;
            None
        }
        Err(e) if e.body().code == ErrorCode::NotFound => Some(
            match client
                .get_query::<_, ListDto<PullRequestDto>>(routes::FORGE_PRS, &params)
                .await
            {
                Ok(list) => Msg::Loaded(Loaded::MyPrs(list)),
                Err(err) => Msg::FetchFailed {
                    resource: Resource::MyPrs,
                    error: error_text(&err),
                },
            },
        ),
        Err(e) => Some(Msg::FetchFailed {
            resource: Resource::MyPrs,
            error: error_text(&e),
        }),
    }
}

async fn fetch_requests_stream(
    client: &Client,
    fetch_opts: &FetchOptions,
    tx: &UnboundedSender<Msg>,
) -> Option<Msg> {
    let params = ReviewRequestsParams {
        project: None,
        projects: fetch_opts.projects_csv(),
        limit: Some(fetch_opts.requests_limit),
        offset: 0,
    };
    match client.review_requests_stream(&params).await {
        Ok(stream) => {
            let seq = fetch_opts.requests_seq;
            forward_stream(stream, tx, |result| Msg::RequestsStream { seq, result }).await;
            None
        }
        Err(e) if e.body().code == ErrorCode::NotFound => {
            Some(match client.review_requests_query(&params).await {
                Ok(list) => Msg::Loaded(Loaded::ReviewRequests(list)),
                Err(err) => Msg::FetchFailed {
                    resource: Resource::ReviewRequests,
                    error: error_text(&err),
                },
            })
        }
        Err(e) => Some(Msg::FetchFailed {
            resource: Resource::ReviewRequests,
            error: error_text(&e),
        }),
    }
}

async fn fetch(
    client: &Client,
    resource: Resource,
    fetch_opts: &FetchOptions,
) -> Result<Loaded, ClientError> {
    let single_project = (fetch_opts.projects.len() == 1).then(|| fetch_opts.projects[0].as_str());
    Ok(match resource {
        Resource::Status => Loaded::Status(client.get::<StatusDto>(routes::STATUS).await?),
        Resource::Projects => Loaded::Projects(
            client
                .get::<Vec<vett_api::ProjectDto>>(routes::PROJECTS)
                .await?,
        ),
        Resource::Builds => {
            let params = BuildListParams {
                all: true,
                limit: BUILD_LIMIT,
                project: single_project.map(str::to_string),
            };
            Loaded::Builds(client.get_query(routes::BUILDS, &params).await?)
        }
        Resource::Reviews => {
            let params = ReviewListParams {
                state: None,
                limit: fetch_opts.reviews_limit,
                offset: 0,
                project: None,
                projects: fetch_opts.projects_csv(),
            };
            Loaded::Reviews(client.reviews(&params).await?)
        }
        Resource::Tasks => Loaded::Tasks(
            client
                .get_query::<_, Vec<TaskDto>>(
                    routes::TASKS,
                    &TaskQuery {
                        project: single_project.map(str::to_string),
                    },
                )
                .await?,
        ),
        Resource::MyPrs => {
            let params = ListParams {
                scope: ScopeParam::All,
                cwd: None,
                state: StateParam::Open,
                mine: true,
                limit: fetch_opts.prs_limit,
                offset: 0,
                projects: fetch_opts.projects_csv(),
            };
            Loaded::MyPrs(
                client
                    .get_query::<_, ListDto<PullRequestDto>>(routes::FORGE_PRS, &params)
                    .await?,
            )
        }
        Resource::ReviewRequests => {
            let params = ReviewRequestsParams {
                project: None,
                projects: fetch_opts.projects_csv(),
                limit: Some(fetch_opts.requests_limit),
                offset: 0,
            };
            Loaded::ReviewRequests(client.review_requests_query(&params).await?)
        }
        Resource::Milestones => {
            Loaded::Milestones(client.milestones(&ForgeMetaParams::default()).await?)
        }
        Resource::Costs => Loaded::Costs(
            client
                .get_query(
                    routes::COSTS_SUMMARY,
                    &vett_api::CostSummaryParams {
                        project: None,
                        projects: fetch_opts.projects_csv(),
                    },
                )
                .await?,
        ),
        Resource::Worktrees => Loaded::Worktrees(
            client
                .worktree_map_quick(&vett_api::ScopeParams::default())
                .await?,
        ),
        Resource::WorktreeStates => Loaded::WorktreeStates(
            client
                .worktree_map(&vett_api::ScopeParams::default())
                .await?,
        ),
        Resource::IssueGraph => {
            let mut params = fetch_opts.graph.clone();
            if params.projects.is_none() {
                params.projects = fetch_opts.projects_csv();
            }
            Loaded::IssueGraph(client.issue_graph(&params).await?)
        }
        Resource::WorktreeSizes => Loaded::WorktreeSizes(
            client
                .worktree_du(&vett_api::ScopeParams::default())
                .await?,
        ),
    })
}

/// Opens `url` in the desktop's browser, detached from the terminal. Waits only for the
/// opener (which hands off to the browser and exits).
/// A text `apps.*` setting for `project` (global when `None`); `None` when unset or the
/// daemon cannot say (then the system default applies).
async fn app_setting(client: &Client, project: Option<&str>, key: &str) -> Option<String> {
    let settings = client.settings(project).await.ok()?;
    settings.get(key)?.as_text().map(str::to_string)
}

/// Opens `url` with `apps.browser` (else `xdg-open`/`open`), split into words, no shell.
async fn open_url(client: &Client, url: &str) -> Result<(), String> {
    let browser = app_setting(client, None, "apps.browser").await;
    let argv = vett_launch::apps::browser_argv(browser.as_deref(), url)?;
    let program = argv[0].to_string_lossy().into_owned();
    let mut child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    match child.wait().await {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{program} exited with {status}")),
        Err(e) => Err(format!("{program}: {e}")),
    }
}

/// Runs a command on the real terminal (the TUI is suspended).
pub async fn run_interactive(program: &str, args: &[String]) -> Result<(), String> {
    let status = tokio::process::Command::new(program)
        .args(args)
        .status()
        .await
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}

/// Edits `initial` in the user's editor (`apps.editor`, else `$VISUAL`, `$EDITOR`, `vi`)
/// with the TUI suspended, and returns the result. The command is split into words, never
/// run by a shell.
pub async fn edit(client: &Client, initial: &str, suffix: &str) -> Result<String, String> {
    let file = tempfile::Builder::new()
        .prefix("vett-")
        .suffix(suffix)
        .tempfile()
        .map_err(|e| format!("cannot create a temporary file: {e}"))?;
    std::fs::write(file.path(), initial)
        .map_err(|e| format!("cannot write {}: {e}", file.path().display()))?;
    let setting = app_setting(client, None, "apps.editor").await;
    let editor = vett_launch::apps::editor_here(setting.as_deref());
    let path: &Path = file.path();
    let argv = vett_launch::apps::editor_argv(&editor, path)?;
    let status = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .await
        .map_err(|e| format!("editor `{editor}`: cannot run it: {e}"))?;
    if !status.success() {
        return Err(format!("editor `{editor}`: exited with {status}"));
    }
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Follows the daemon's event stream, reconnecting with backoff whenever it ends, and
/// reports the connection state. Ends when the app is gone.
pub async fn sse_loop(client: Client, tx: UnboundedSender<Msg>) {
    let mut backoff = SSE_FIRST_BACKOFF;
    loop {
        let reason = match client.events(Since::Now).await {
            Ok(mut stream) => {
                if tx.send(Msg::Connection(Connection::Connected)).is_err() {
                    return;
                }
                backoff = SSE_FIRST_BACKOFF;
                let mut last_error = None;
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(event) => {
                            if tx.send(Msg::Event(event)).is_err() {
                                return;
                            }
                        }
                        Err(e) => last_error = Some(error_text(&e)),
                    }
                }
                last_error.unwrap_or_else(|| "the daemon stopped".to_string())
            }
            Err(e) => error_text(&e),
        };
        if tx
            .send(Msg::Connection(Connection::Disconnected { reason }))
            .is_err()
        {
            return;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(SSE_MAX_BACKOFF);
    }
}

/// Runs an [`Effect::Author`] call.
async fn author(client: &Client, call: AuthorCall) -> AuthorReply {
    let body = |e: ClientError| e.body();
    match call {
        AuthorCall::DraftPr { task, project, req } => AuthorReply::PrDrafted(
            client
                .pr_draft(&task, Some(&project), &req)
                .await
                .map(Box::new)
                .map_err(body),
        ),
        AuthorCall::CreatePr { task, project, req } => AuthorReply::PrCreated(
            client
                .create_pr(&task, Some(&project), &req)
                .await
                .map(Box::new)
                .map_err(body),
        ),
        AuthorCall::DraftIssue(req) => {
            AuthorReply::IssueDrafted(client.issue_draft(&req).await.map(Box::new).map_err(body))
        }
        AuthorCall::CreateIssue(req) => {
            AuthorReply::IssueCreated(client.create_issue(&req).await.map(Box::new).map_err(body))
        }
        AuthorCall::Choices { repo } => {
            let params = ForgeMetaParams {
                repo: Some(repo.clone()),
                ..ForgeMetaParams::default()
            };
            let (milestones, labels, board) = tokio::join!(
                client.milestones(&params),
                client.labels(&params),
                client.board(&repo),
            );
            AuthorReply::Choices {
                milestones: milestones.map(|l| l.items).map_err(body),
                labels: labels.map(|l| l.items).map_err(body),
                board: board.map_err(body),
            }
        }
    }
}

/// Build effects (cancel, rerun).
async fn execute_build(client: &Client, effect: Effect) -> Msg {
    match effect {
        Effect::CancelBuild { id } => {
            let req = CancelBuildReq {
                reason: Some("cancelled from the TUI".to_string()),
            };
            match client
                .post::<_, BuildDto>(&routes::build_cancel(&id), &req)
                .await
            {
                Ok(build) => Msg::Done(Done::BuildCancelled(Box::new(build))),
                Err(e) => Msg::Failed {
                    what: "cannot cancel the build".to_string(),
                    error: e.body(),
                },
            }
        }
        Effect::RerunBuild { id } => match rerun_build(client, &id).await {
            Ok(build) => Msg::Done(Done::BuildQueued(Box::new(build))),
            Err(e) => Msg::Failed {
                what: "cannot queue the build again".to_string(),
                error: e.body(),
            },
        },
        other => unreachable!("not a build effect: {other:?}"),
    }
}

/// The build's request again: same command, directory, task, priority and target.
async fn rerun_build(client: &Client, id: &str) -> Result<BuildDto, ClientError> {
    let old: BuildDto = client.get(&routes::build(id)).await?;
    let req = vett_api::SubmitBuildReq::again(&old, None);
    client.post(routes::BUILDS, &req).await
}
