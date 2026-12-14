//! `POST /v1/tasks/{key}/launch`: the daemon starts a task's Claude Code session on this
//! computer, as `vett task launch` does from a terminal: in a terminal window on the desktop,
//! or in the background (`claude -p`, followed through `/v1/sessions`). Paired phones reach
//! it with the `launch` scope; the device that asked is recorded and announced.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::{Extension, Path as UrlPath, State};
use serde_json::json;
use vett_api::{
    LaunchHow, SessionDto, SessionLogDto, SessionLogParams, TaskLaunchReq, TaskQuery, TaskStartReq,
    TaskStartedDto,
};
use vett_core::event::{EventKind, NewEvent};
use vett_core::services::tasks::Launch;
use vett_core::task::Task;
use vett_launch::{Attached, Mode, Request, refs};

use super::builds::{decode_chunk, read_from};
use super::tasks::{plan_for, project_filter};
use crate::devices::DeviceOrigin;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::sessions::SessionSpec;
use crate::state::AppState;

const DEFAULT_CHUNK: u32 = 64 * 1024;

pub async fn launch(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    device: Option<Extension<DeviceOrigin>>,
    ApiJson(req): ApiJson<TaskStartReq>,
) -> Result<Json<TaskStartedDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let origin = device.map_or_else(
        || "local".to_string(),
        |Extension(d)| format!("device:{}", d.name),
    );
    let plan = plan_for(
        &s,
        &task,
        TaskLaunchReq {
            mentions: refs::extract(&req.prompt),
            selection: vett_api::SelectionRequestDto::default(),
        },
    )
    .await?;
    let mode = Mode::parse(&plan.mode)
        .ok_or_else(|| ApiError::invalid(format!("unknown permission mode {}", plan.mode)))?;
    if mode.is_bypass() && origin != "local" {
        return Err(ApiError::invalid(
            "this task's sessions run in bypassPermissions mode, which can run any command; \
             launch it from this computer (`vett task launch`) instead of a phone",
        ));
    }
    let mut warnings = plan.warnings.clone();
    let attached = attach(&task.worktree, &plan.context, &mut warnings);
    let request = Request {
        task: task.slug.clone(),
        worktree: task.worktree.clone(),
        prompt: with_issue(plan.issue.as_deref(), req.prompt.clone()),
        attached,
        mode,
        effort: plan.effort.clone(),
        model: plan.model.clone(),
        persona: plan.persona.clone(),
        claude: claude_bin(&s),
    };
    let started = match req.how {
        LaunchHow::Window => window(&s, &task, &request, &warnings).await?,
        LaunchHow::Background => background(&s, &task, &request, &origin, &warnings).await?,
    };
    let terminal = match req.how {
        LaunchHow::Window => started.terminal.clone().unwrap_or_default(),
        LaunchHow::Background => "background".to_string(),
    };
    let terminal = if origin == "local" {
        terminal
    } else {
        format!("{terminal} (from {})", origin.trim_start_matches("device:"))
    };
    if let Err(e) = s
        .tasks
        .record_launch(
            task.id,
            Launch {
                mode: mode.as_str().to_string(),
                effort: plan.effort.clone(),
                terminal,
                launcher: Some("claude".into()),
            },
        )
        .await
    {
        tracing::warn!("recording the launch of {}: {e}", task.slug);
    }
    if req.how == LaunchHow::Window {
        // A background session announces itself; a window is announced here.
        let _ = s
            .events
            .emit(NewEvent {
                kind: EventKind::SessionStarted,
                project: Some(task.project),
                payload: json!({"task": task.slug, "task_id": task.id.to_string(), "how": "window", "origin": origin}),
            })
            .await;
    }
    Ok(Json(started))
}

async fn window(
    s: &AppState,
    task: &Task,
    request: &Request,
    warnings: &[String],
) -> Result<TaskStartedDto, ApiError> {
    if !has_desktop() {
        return Err(ApiError::invalid(
            "the daemon has no desktop session to open a window on (no DISPLAY or \
             WAYLAND_DISPLAY); launch it in the background instead",
        ));
    }
    let terminal = terminal(s, task).await?;
    let plan =
        vett_launch::plan(request, &terminal).map_err(|e| ApiError::invalid(e.to_string()))?;
    tokio::task::spawn_blocking(move || vett_launch::spawn(&plan))
        .await
        .map_err(|e| ApiError::internal(format!("opening the window: {e}")))?
        .map_err(|e| {
            ApiError::invalid(format!("cannot start {}: {e}", terminal.program.display()))
        })?;
    Ok(TaskStartedDto {
        how: LaunchHow::Window,
        terminal: Some(terminal.program.file_name().map_or_else(
            || terminal.program.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )),
        session: None,
        warnings: warnings.to_vec(),
    })
}

async fn background(
    s: &AppState,
    task: &Task,
    request: &Request,
    origin: &str,
    warnings: &[String],
) -> Result<TaskStartedDto, ApiError> {
    if request.full_prompt().trim().is_empty() {
        return Err(ApiError::usage(
            "a background session needs a prompt: there is no one to type into it",
        ));
    }
    let size = request.full_prompt().len();
    if size > vett_launch::MAX_PROMPT_BYTES {
        return Err(ApiError::invalid(
            vett_launch::PromptTooLong { size }.to_string(),
        ));
    }
    let project_name = s
        .projects
        .find(&task.project.to_string())
        .await
        .map(|p| p.name)
        .unwrap_or_default();
    let session = s
        .sessions
        .start(SessionSpec {
            task_id: task.id.to_string(),
            task: task.slug.clone(),
            project: task.project,
            project_name,
            worktree: task.worktree.clone(),
            argv: background_argv(request),
            origin: origin.to_string(),
        })
        .await?;
    Ok(TaskStartedDto {
        how: LaunchHow::Background,
        terminal: None,
        session: Some(session),
        warnings: warnings.to_vec(),
    })
}

/// The interactive command with `-p` after the program: Claude Code prints its answer and
/// exits instead of waiting at a prompt.
pub(crate) fn background_argv(request: &Request) -> Vec<OsString> {
    let mut argv = vett_launch::claude_argv(request);
    argv.insert(1, "-p".into());
    argv
}

fn with_issue(issue: Option<&str>, prompt: String) -> String {
    match issue.map(str::trim) {
        Some(issue) if !issue.is_empty() && prompt.is_empty() => issue.to_string(),
        Some(issue) if !issue.is_empty() => format!("{issue}\n\n{prompt}"),
        _ => prompt,
    }
}

/// The plan's context files that exist in the worktree, as `@` references.
fn attach(worktree: &Path, context: &[String], warnings: &mut Vec<String>) -> Vec<Attached> {
    let mut files: Vec<Attached> = Vec::new();
    for file in context {
        if worktree.join(file).exists() {
            let a = refs::attach(worktree, worktree, Path::new(file));
            if !files.contains(&a) {
                files.push(a);
            }
        } else {
            warnings.push(format!(
                "context file {file} does not exist in the worktree; not attached"
            ));
        }
    }
    files
}

/// A window can be opened: always on macOS; on Linux, when the daemon has a display.
fn has_desktop() -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty()))
}

fn claude_bin(s: &AppState) -> PathBuf {
    s.config
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .agents
        .claude
        .clone()
        .unwrap_or_else(|| PathBuf::from("claude"))
}

/// `apps.terminal`, else `[terminal] command`, else `$TERMINAL` or the first one found.
async fn terminal(s: &AppState, task: &Task) -> Result<vett_launch::Terminal, ApiError> {
    let setting = s
        .settings
        .value(Some(task.project), "apps.terminal")
        .await
        .ok()
        .and_then(|r| r.value.as_str().map(str::to_string))
        .filter(|t| !t.trim().is_empty());
    let setting = match setting {
        Some(t) => Some(t),
        None => s
            .config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .terminal
            .command
            .clone(),
    };
    let program = vett_launch::apps::terminal_program(setting.as_deref());
    vett_launch::terminal::choose_here(program.as_deref())
        .map_err(|e| ApiError::invalid(format!("{e}; {}", e.hint())))
}

pub async fn list(State(s): State<AppState>) -> Json<Vec<SessionDto>> {
    Json(s.sessions.list())
}

pub async fn show(
    State(s): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<SessionDto>, ApiError> {
    s.sessions.get(&id).map(Json)
}

pub async fn log(
    State(s): State<AppState>,
    UrlPath(id): UrlPath<String>,
    ApiQuery(q): ApiQuery<SessionLogParams>,
) -> Result<Json<SessionLogDto>, ApiError> {
    // The state before the file, as for builds: a finished session's log is complete.
    let session = s.sessions.get(&id)?;
    let max = q.max.unwrap_or(DEFAULT_CHUNK).clamp(4, 1024 * 1024);
    let bytes = read_from(&s.sessions.log_path(&id), q.offset, max).await?;
    let finished = session.is_finished();
    let eof = finished && bytes.len() < max as usize;
    let (data, used) = decode_chunk(&bytes, eof);
    Ok(Json(SessionLogDto {
        offset: q.offset,
        next_offset: q.offset + used as u64,
        data,
        finished,
        state: session.state,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(prompt: &str) -> Request {
        Request {
            task: "fix-it".into(),
            worktree: "/wt/fix-it".into(),
            prompt: prompt.into(),
            attached: Vec::new(),
            mode: Mode::AcceptEdits,
            effort: None,
            model: Some("opus".into()),
            persona: None,
            claude: "claude".into(),
        }
    }

    #[test]
    fn background_sessions_print_and_exit() {
        let argv = background_argv(&request("-rf everything"));
        let argv: Vec<&str> = argv.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(argv[..2], ["claude", "-p"]);
        // The prompt still comes after `--`, so one starting with `-` is no option.
        assert_eq!(argv[argv.len() - 2..], ["--", "-rf everything"]);
    }

    #[test]
    fn the_issue_goes_first() {
        assert_eq!(with_issue(Some("#4 Bug"), "fix".into()), "#4 Bug\n\nfix");
        assert_eq!(with_issue(Some(" "), "fix".into()), "fix");
        assert_eq!(with_issue(Some("#4"), String::new()), "#4");
    }
}
