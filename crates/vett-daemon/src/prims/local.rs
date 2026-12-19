//! Local primitives with no REST handler: files (`fs.*`), programs (`exec.run`) and desktop
//! notifications (`notify.send`).
//!
//! Every path resolves (symlinks followed) inside the root of a project registered with
//! vett, and a project's own packages reach only their project. The work is done by pure
//! functions over [`confine::Roots`] in the submodules; this file wires them to callers.

use std::path::Path;

use serde::{Deserialize, Serialize};
use vett_engine::{Cx, ErrKind, LuauType, PrimError, PrimitiveDef, Source, primitive};

use super::{Coverage, describe, state};
use crate::state::AppState;

mod confine;
mod exec;
mod fsops;
mod glob;

use confine::Roots;
pub use exec::{ExecDto, ExecPreviewDto, ExecReq};
pub use fsops::{FileDto, ListingDto, WritePreviewDto, WrittenDto};

pub const PRIMITIVES: &[PrimitiveDef] =
    &[FS_READ, FS_LIST, FS_GLOB, FS_WRITE, EXEC_RUN, NOTIFY_SEND];

/// No REST handler lives here.
pub const COVERAGE: &[(&str, Coverage)] = &[];

/// The roots `cx` may reach: every registered project for first-party, user and plugin
/// callers; for a project's own packages, only that project.
async fn roots(cx: &Cx, s: &AppState) -> Result<Roots, PrimError> {
    let projects = s
        .projects
        .list()
        .await
        .map_err(crate::error::ApiError::from)?;
    let all = Roots::new(projects.into_iter().map(|p| (p.name, p.root)));
    Ok(match &cx.caller().source {
        Source::Project { root } => own_root(&all, root),
        _ => all,
    })
}

/// The registered project containing `root`, alone; nothing when it is not registered.
fn own_root(all: &Roots, root: &Path) -> Roots {
    let Ok(real) = root.canonicalize() else {
        return Roots::default();
    };
    Roots::new(
        all.containing(&real)
            .map(|r| (r.name.clone(), r.path.clone())),
    )
}

async fn caller_roots(cx: &Cx) -> Result<Roots, PrimError> {
    roots(cx, &state(cx)?).await
}

// ---- fs -------------------------------------------------------------------------------

/// A file to read.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct ReadArgs {
    /// Absolute, or relative to the project root.
    pub path: String,
    /// Default 1 MiB, at most 8 MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// Reads a file inside a project.
#[primitive(ns = "fs", caps = fs_read, effect = read)]
async fn fs_read(cx: &Cx, args: ReadArgs) -> Result<FileDto, PrimError> {
    let roots = caller_roots(cx).await?;
    blocking(move || fsops::read(&roots, &args.path, args.max_bytes)).await
}

/// A directory to list.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct ListArgs {
    /// Absolute, or relative to the project root.
    pub path: String,
}

/// Lists a directory inside a project (symlinks are reported, not followed).
#[primitive(ns = "fs", caps = fs_read, effect = read)]
async fn fs_list(cx: &Cx, args: ListArgs) -> Result<ListingDto, PrimError> {
    let roots = caller_roots(cx).await?;
    blocking(move || fsops::list(&roots, &args.path)).await
}

/// A glob across projects.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct GlobArgs {
    /// Relative to each project root: `*`, `?`, `**`, `{a,b}`; `\` escapes.
    pub pattern: String,
    /// Project selectors (name, id, root or `owner/name`); default: every reachable project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<Vec<String>>,
    /// Default 1000, at most 10000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

/// One glob match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct GlobMatchDto {
    /// The project's name.
    pub project: String,
    pub path: String,
    /// Relative to the project root, `/`-separated.
    pub relative: String,
}

/// Glob matches, sorted per project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct GlobDto {
    pub matches: Vec<GlobMatchDto>,
    /// Whether the walk stopped at `max` matches or its own bounds.
    pub truncated: bool,
}

const GLOB_DEFAULT: u32 = 1000;
const GLOB_MAX: u32 = 10_000;

/// Finds files matching a pattern in projects, skipping `.git`, `target` and `node_modules`.
#[primitive(ns = "fs", caps = fs_read, effect = read)]
async fn fs_glob(cx: &Cx, args: GlobArgs) -> Result<GlobDto, PrimError> {
    let s = state(cx)?;
    let reachable = roots(cx, &s).await?;
    let chosen = match &args.projects {
        None => reachable,
        Some(sels) => {
            let mut picked = Vec::new();
            for sel in sels {
                let p = s
                    .projects
                    .find(sel)
                    .await
                    .map_err(crate::error::ApiError::from)?;
                let real = p.root.canonicalize().unwrap_or(p.root);
                match reachable.iter().find(|r| r.path == real) {
                    Some(r) => picked.push((r.name.clone(), r.path.clone())),
                    None => return Err(confine::outside(sel)),
                }
            }
            Roots::new(picked)
        }
    };
    let max = args.max.unwrap_or(GLOB_DEFAULT).min(GLOB_MAX) as usize;
    blocking(move || glob_in(&chosen, &args.pattern, max)).await
}

fn glob_in(roots: &Roots, pattern: &str, max: usize) -> Result<GlobDto, PrimError> {
    let g = glob::Glob::new(pattern).map_err(PrimError::invalid_args)?;
    let mut matches = Vec::new();
    let mut truncated = false;
    for r in roots.iter() {
        let mut hits = Vec::new();
        let w = glob::walk(&r.path, &g, max - matches.len(), &mut hits);
        matches.extend(hits.into_iter().map(|h| GlobMatchDto {
            project: r.name.clone(),
            path: h.path.display().to_string(),
            relative: h.relative,
        }));
        if w.truncated {
            truncated = true;
            break;
        }
    }
    Ok(GlobDto { matches, truncated })
}

/// A file to write.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct WriteArgs {
    /// Absolute, or relative to the project root.
    pub path: String,
    pub text: String,
    /// Create the file when it does not exist (its directory must). Default false.
    #[serde(default)]
    pub create: bool,
}

/// Replaces a file inside a project atomically (a temporary file renamed over it).
#[primitive(ns = "fs", caps = fs_write, effect = write, preview = fs_write_preview, boxed)]
async fn fs_write(cx: &Cx, args: WriteArgs) -> Result<WrittenDto, PrimError> {
    let roots = caller_roots(cx).await?;
    blocking(move || fsops::write(&roots, &args.path, &args.text, args.create)).await
}

async fn fs_write_preview(cx: &Cx, args: &WriteArgs) -> Result<WritePreviewDto, PrimError> {
    let roots = caller_roots(cx).await?;
    let args = args.clone();
    blocking(move || fsops::write_preview(&roots, &args.path, &args.text, args.create)).await
}

// ---- exec -----------------------------------------------------------------------------

/// The checked plan for `args`: the program allowed for this caller, cwd inside its
/// projects.
async fn exec_plan(cx: &Cx, args: &ExecReq) -> Result<exec::Plan, PrimError> {
    let program = args
        .argv
        .first()
        .ok_or_else(|| PrimError::invalid_args("`argv` is empty: name a program"))?;
    exec::check_allowed(cx, program)?;
    let roots = caller_roots(cx).await?;
    let plan = within_call_deadline(cx, exec::plan(&roots, args, std::env::vars_os())?);
    tracing::info!(
        package = %cx.caller().package,
        program = %plan.program.display(),
        cwd = %plan.cwd.display(),
        "vett.exec"
    );
    Ok(plan)
}

/// Runs a program (argv only, no shell) in a project, with a cleared environment.
#[primitive(ns = "exec", caps = exec, effect = external, preview = exec_preview, boxed)]
async fn exec_run(cx: &Cx, args: ExecReq) -> Result<ExecDto, PrimError> {
    let plan = exec_plan(cx, &args).await?;
    exec::run(plan).await
}

async fn exec_preview(cx: &Cx, args: &ExecReq) -> Result<ExecPreviewDto, PrimError> {
    Ok(exec_plan(cx, args).await?.preview(&args.argv))
}

// ---- notify ---------------------------------------------------------------------------

/// A desktop notification.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct NotifyArgs {
    pub title: String,
    pub body: String,
}

/// Whether the notification went out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub struct NotifySentDto {
    /// False when `notifications.enabled` is off.
    pub sent: bool,
}

/// The notifier the daemon's engine services carry, for `notify.send`.
pub struct Notifier(pub std::sync::Arc<dyn vett_core::ports::Notifier>);

const NOTIFY_TITLE_MAX: usize = 200;
const NOTIFY_BODY_MAX: usize = 2000;

/// Shows a desktop notification when `notifications.enabled` is on.
#[primitive(ns = "notify", caps = ui, effect = external, preview = notify_send_preview)]
async fn notify_send(cx: &Cx, args: NotifyArgs) -> Result<NotifySentDto, PrimError> {
    let s = state(cx)?;
    let notifier = cx.service::<Notifier>().map_err(|_| {
        PrimError::unavailable("the daemon was started without a notifier for scripts")
    })?;
    let enabled = s
        .settings
        .flag(None, vett_core::notify::ENABLED_KEY)
        .await
        .map_err(crate::error::ApiError::from)?;
    if !enabled {
        return Ok(NotifySentDto { sent: false });
    }
    let n = notification(cx, &args);
    notifier
        .0
        .notify(&n)
        .map_err(|e| PrimError::external(format!("notification failed: {e}")))?;
    Ok(NotifySentDto { sent: true })
}

fn notification(cx: &Cx, args: &NotifyArgs) -> vett_core::notify::Notification {
    let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    vett_core::notify::Notification::new(
        &format!("script.{}", cx.caller().package),
        cut(&args.title, NOTIFY_TITLE_MAX),
        cut(&args.body, NOTIFY_BODY_MAX),
        vett_core::notify::Urgency::Normal,
    )
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn notify_send_preview(_cx: &Cx, args: &NotifyArgs) -> Result<serde_json::Value, PrimError> {
    describe("notify.send", args)
}

/// Runs blocking file work off the async threads.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, PrimError> + Send + 'static,
) -> Result<T, PrimError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| PrimError::new(ErrKind::Internal, format!("file task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::confine::tests::setup;
    use super::*;

    #[test]
    fn a_project_caller_reaches_only_its_project() {
        let (t, _) = setup();
        std::fs::create_dir_all(t.path().join("other")).unwrap();
        let all = Roots::new([
            ("proj".to_string(), t.path().join("proj")),
            ("other".to_string(), t.path().join("other")),
        ]);
        let own = own_root(&all, &t.path().join("proj/src"));
        let names: Vec<_> = own.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["proj"]);
        assert!(
            own.existing(t.path().join("other").to_str().unwrap())
                .is_err()
        );
        assert!(own_root(&all, &t.path().join("outside")).is_empty());
        assert!(own_root(&all, Path::new("/no/such/dir")).is_empty());
    }

    #[test]
    fn glob_spans_projects_and_stops_at_max() {
        let (t, _) = setup();
        std::fs::create_dir_all(t.path().join("other/x")).unwrap();
        std::fs::write(t.path().join("proj/Cargo.toml"), "").unwrap();
        std::fs::write(t.path().join("other/x/Cargo.toml"), "").unwrap();
        let roots = Roots::new([
            ("proj".to_string(), t.path().join("proj")),
            ("other".to_string(), t.path().join("other")),
        ]);
        let g = glob_in(&roots, "**/Cargo.toml", 10).unwrap();
        let got: Vec<_> = g
            .matches
            .iter()
            .map(|m| (m.project.as_str(), m.relative.as_str()))
            .collect();
        assert_eq!(got, [("proj", "Cargo.toml"), ("other", "x/Cargo.toml")]);
        assert!(!g.truncated);
        let g = glob_in(&roots, "**/Cargo.toml", 1).unwrap();
        assert_eq!((g.matches.len(), g.truncated), (1, true));
        assert_eq!(
            glob_in(&roots, "../*", 1).unwrap_err().kind,
            ErrKind::InvalidArgs
        );
    }

    #[test]
    fn notifications_are_tagged_and_bounded() {
        let cx = Cx::new(
            std::sync::Arc::new(vett_engine::Services::new()),
            std::sync::Arc::new(vett_engine::Journal::new(1)),
            vett_engine::Caller::new("pkg", Source::UserGlobal),
            vett_engine::Caps::all(),
        );
        let n = notification(
            &cx,
            &NotifyArgs {
                title: "t".repeat(500),
                body: "b".into(),
            },
        );
        assert_eq!(n.tag, "script.pkg");
        assert_eq!(n.title.chars().count(), NOTIFY_TITLE_MAX);
    }
}

/// The program's timeout, shortened to end before the call's own deadline: when the engine's
/// timeout fires it drops the call, and only `exec.run`'s timeout kills the whole process
/// group, so it must fire first.
fn within_call_deadline(cx: &Cx, mut plan: exec::Plan) -> exec::Plan {
    if let Some(t) = cx.timeout() {
        let margin = std::time::Duration::from_millis(250);
        plan.timeout = plan.timeout.min(t.saturating_sub(margin).max(margin));
    }
    plan
}

#[cfg(test)]
mod deadline_tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn exec_timeout_ends_before_the_call_deadline() {
        let plan = |t| exec::Plan {
            program: "/bin/true".into(),
            args: vec![],
            cwd: "/".into(),
            env: vec![],
            timeout: t,
            max_output: 1,
        };
        let cx = |t: Option<Duration>| {
            Cx::new(
                std::sync::Arc::new(vett_engine::Services::new()),
                std::sync::Arc::new(vett_engine::Journal::new(1)),
                vett_engine::Caller::new("p", vett_engine::Source::FirstParty),
                vett_engine::Caps::all(),
            )
            .with_timeout(t)
        };
        let p = within_call_deadline(
            &cx(Some(Duration::from_secs(30))),
            plan(Duration::from_secs(60)),
        );
        assert_eq!(p.timeout, Duration::from_millis(29_750));
        let p = within_call_deadline(
            &cx(Some(Duration::from_secs(30))),
            plan(Duration::from_secs(5)),
        );
        assert_eq!(p.timeout, Duration::from_secs(5));
        let p = within_call_deadline(&cx(None), plan(Duration::from_secs(60)));
        assert_eq!(p.timeout, Duration::from_secs(60));
    }
}
