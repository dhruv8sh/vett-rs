use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use vett_api::{
    BuildDto, BuildListParams, BuildLogDto, BuildLogParams, CancelBuildReq, FetchBuildDto,
    FetchBuildReq, SubmitBuildReq,
};
use vett_core::build::{BuildJob, BuildPriority, BuildState, BuildTarget};
use vett_core::ids::{ProjectId, TaskId};
use vett_core::project::Project;
use vett_core::services::builds::{NewBuild, StagePlan};
use vett_core::task::{Task, TaskStatus};

use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

pub(super) const DEFAULT_CHUNK: u32 = 64 * 1024;
pub(super) const MAX_CHUNK: u32 = 1024 * 1024;
/// The longest UTF-8 sequence: a smaller chunk could never return a multi-byte character.
pub(super) const MIN_CHUNK: u32 = 4;

pub async fn list(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<BuildListParams>,
) -> Result<Json<Vec<BuildDto>>, ApiError> {
    let states: &[BuildState] = if q.all {
        &[]
    } else {
        &[BuildState::Queued, BuildState::Running]
    };
    let limit = q.limit.clamp(1, 500);
    let jobs = match q.project.as_deref() {
        None => s.builds.list(states, limit).await?,
        Some(selector) => {
            let project = super::reviews::find_project(&s, selector).await?.id;
            let mut jobs = s.builds.list(states, 500).await?;
            jobs.retain(|j| j.project == Some(project));
            jobs.truncate(limit as usize);
            jobs
        }
    };
    dtos(&s, &jobs).await.map(Json)
}

pub async fn submit(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<SubmitBuildReq>,
) -> Result<Json<BuildDto>, ApiError> {
    let command = command_line(&req.command, &req.argv)?;
    let cwd = PathBuf::from(&req.cwd);
    if !cwd.is_absolute() {
        return Err(ApiError::invalid(format!(
            "cwd must be absolute, got `{}`",
            req.cwd
        )));
    }
    let priority = match req.priority.as_deref() {
        None => BuildPriority::Interactive,
        Some(p) => BuildPriority::parse(p).ok_or_else(|| {
            ApiError::invalid(format!(
                "unknown priority `{p}`; use interactive, workflow or background"
            ))
        })?,
    };
    if req.local && req.remote.is_some() {
        return Err(ApiError::usage("`local` and `remote` cannot both be set"));
    }
    let task = match req.task.as_deref() {
        None => task_owning(&s, &cwd).await?,
        Some(t) => {
            let id = t
                .parse::<TaskId>()
                .map_err(|_| ApiError::invalid(format!("`{t}` is not a task id")))?;
            Some(s.tasks.get(id).await?)
        }
    };
    // The task's project, else the registered project containing `cwd`. Never registers one:
    // a build outside any project is fine, it just has none.
    let projects = s.projects.list().await?;
    let project: Option<&Project> = match &task {
        Some(t) => projects.iter().find(|p| p.id == t.project),
        None => projects
            .iter()
            .filter(|p| cwd.starts_with(&p.root))
            .max_by_key(|p| p.root.components().count()),
    };
    let target = build_target(&s, &req, project)?;
    // A remote build copies the task's worktree, else the project's clone; never anything
    // outside a registered project.
    let (cwd, stage) = match (&target, project) {
        (BuildTarget::Remote { .. }, Some(p)) => {
            let root = task.as_ref().map_or(&p.root, |t| &t.worktree);
            let source_root = canonical(root).await;
            let cwd = canonical(&cwd).await;
            let plan = StagePlan {
                project: p.name.clone(),
                source_root,
            };
            (cwd, Some(plan))
        }
        _ => (cwd, None),
    };
    let project = project.map(|p| p.id);
    let requested_by = req.requested_by.unwrap_or_else(|| {
        s.config
            .read()
            .ok()
            .and_then(|c| c.user.login.clone())
            .unwrap_or_else(|| "unknown".to_string())
    });
    let job = s
        .builds
        .submit(NewBuild {
            project,
            task: task.map(|t| t.id),
            command,
            cwd,
            priority,
            requested_by,
            target,
            stage,
        })
        .await?;
    s.pump_builds();
    one(&s, &job).await.map(Json)
}

/// The `sh -c` text of a request: its `command`, or its `argv` with every word quoted.
fn command_line(command: &str, argv: &[String]) -> Result<String, ApiError> {
    let Some(program) = argv.first() else {
        return Ok(command.to_owned());
    };
    if !command.is_empty() {
        return Err(ApiError::usage("`command` and `argv` cannot both be set"));
    }
    if program.is_empty() {
        return Err(ApiError::invalid("`argv` must start with a program"));
    }
    if argv.iter().any(|a| a.contains('\0')) {
        return Err(ApiError::invalid("`argv` cannot hold a NUL character"));
    }
    let words: Vec<String> = argv
        .iter()
        .map(|a| vett_core::settings::quote_word(a))
        .collect();
    Ok(words.join(" "))
}

/// `local`, else `remote`, else the project's default remote, else local. A default applies
/// only inside a registered project: it names a remote for that project's builds.
fn build_target(
    s: &AppState,
    req: &SubmitBuildReq,
    project: Option<&Project>,
) -> Result<BuildTarget, ApiError> {
    if req.local {
        return Ok(BuildTarget::Local);
    }
    let name =
        match (&req.remote, project) {
            (Some(name), _) => Some(name.clone()),
            (None, Some(p)) => s.config.read().ok().and_then(|c| {
                c.default_remote(p.repo.as_ref().map(ToString::to_string).as_deref())
            }),
            (None, None) => None,
        };
    match name {
        None => Ok(BuildTarget::Local),
        Some(name) => BuildTarget::parse(&format!("remote:{name}"))
            .ok_or_else(|| ApiError::invalid(format!("`{name}` is not a valid remote name"))),
    }
}

/// The active (not abandoned) task whose worktree is `cwd` or contains it. Both sides are
/// compared canonicalized when they exist, so a symlinked data directory still matches.
async fn task_owning(s: &AppState, cwd: &Path) -> Result<Option<Task>, ApiError> {
    let cwd = canonical(cwd).await;
    let mut best: Option<(usize, Task)> = None;
    for task in s.tasks.list(None).await? {
        if task.status == TaskStatus::Abandoned {
            continue;
        }
        let worktree = canonical(&task.worktree).await;
        let depth = worktree.components().count();
        if cwd.starts_with(&worktree) && best.as_ref().is_none_or(|(d, _)| depth > *d) {
            best = Some((depth, task));
        }
    }
    Ok(best.map(|(_, t)| t))
}

async fn canonical(path: &Path) -> PathBuf {
    tokio::fs::canonicalize(path)
        .await
        .unwrap_or_else(|_| path.to_path_buf())
}

pub async fn show(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<BuildDto>, ApiError> {
    let job = s.builds.resolve(&key).await?;
    one(&s, &job).await.map(Json)
}

pub async fn cancel(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJson(req): ApiJson<CancelBuildReq>,
) -> Result<Json<BuildDto>, ApiError> {
    let job = s.builds.resolve(&key).await?;
    let reason = req.reason.unwrap_or_else(|| "cancelled".to_string());
    let job = s.builds.cancel(job.id, reason).await?;
    one(&s, &job).await.map(Json)
}

pub async fn fetch(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJson(req): ApiJson<FetchBuildReq>,
) -> Result<Json<FetchBuildDto>, ApiError> {
    let job = s.builds.resolve(&key).await?;
    let destination = PathBuf::from(&req.destination);
    let (job, paths) = s.builds.fetch(job.id, &destination, &req.paths).await?;
    Ok(Json(FetchBuildDto {
        build: one(&s, &job).await?,
        destination: req.destination,
        paths: paths.iter().map(|p| p.display().to_string()).collect(),
    }))
}

pub async fn log(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<BuildLogParams>,
) -> Result<Json<BuildLogDto>, ApiError> {
    // Read the state before the file: if the build had finished, everything is on disk.
    let job = s.builds.resolve(&key).await?;
    let max = q.max.unwrap_or(DEFAULT_CHUNK).clamp(MIN_CHUNK, MAX_CHUNK);
    let bytes = read_from(&job.log, q.offset, max).await?;
    let eof = job.state.is_finished() && bytes.len() < max as usize;
    let (data, used) = decode_chunk(&bytes, eof);
    Ok(Json(BuildLogDto {
        offset: q.offset,
        next_offset: q.offset + used as u64,
        data,
        finished: job.state.is_finished(),
        state: job.state.as_str().to_string(),
    }))
}

pub(super) async fn read_from(path: &Path, offset: u64, max: u32) -> Result<Vec<u8>, ApiError> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(f) => f,
        // Not started yet, or failed before writing anything.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ApiError::internal(format!(
                "cannot read {}: {e}",
                path.display()
            )));
        }
    };
    file.seek(SeekFrom::Start(offset))
        .await
        .map_err(|e| ApiError::internal(format!("cannot read {}: {e}", path.display())))?;
    let mut buf = Vec::with_capacity(max as usize);
    file.take(u64::from(max))
        .read_to_end(&mut buf)
        .await
        .map_err(|e| ApiError::internal(format!("cannot read {}: {e}", path.display())))?;
    Ok(buf)
}

/// Decodes `bytes` as UTF-8, replacing invalid bytes with U+FFFD; returns the text and how
/// many bytes it consumed. An incomplete sequence at the end is left unconsumed (it may
/// complete in the next chunk) unless `eof`.
pub(crate) fn decode_chunk(bytes: &[u8], eof: bool) -> (String, usize) {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    loop {
        match std::str::from_utf8(&bytes[i..]) {
            Ok(text) => {
                out.push_str(text);
                return (out, bytes.len());
            }
            Err(e) => {
                let good = e.valid_up_to();
                out.push_str(&String::from_utf8_lossy(&bytes[i..i + good]));
                i += good;
                match e.error_len() {
                    Some(bad) => {
                        out.push('\u{fffd}');
                        i += bad;
                    }
                    None if eof => {
                        out.push('\u{fffd}');
                        return (out, bytes.len());
                    }
                    None => return (out, i),
                }
            }
        }
    }
}

async fn one(s: &AppState, job: &BuildJob) -> Result<BuildDto, ApiError> {
    Ok(dtos(s, std::slice::from_ref(job)).await?.remove(0))
}

async fn dtos(s: &AppState, jobs: &[BuildJob]) -> Result<Vec<BuildDto>, ApiError> {
    let names: HashMap<ProjectId, String> = s
        .projects
        .list()
        .await?
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    let waiting = s.builds.wait_reason();
    Ok(jobs
        .iter()
        .map(|j| {
            let project = j.project.and_then(|p| names.get(&p)).map(String::as_str);
            convert::build(j, project, waiting.as_deref())
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{command_line, decode_chunk};

    #[test]
    fn an_argument_list_reaches_the_program_unchanged() {
        let argv = [
            "printf",
            "%s|",
            "a b",
            "$(id)",
            "it's; `x`",
            "say \"hi\" $HOME \\",
            "two\nlines",
            "",
            "A=1",
            "~",
            "binary_id(=a::b)",
        ]
        .map(str::to_owned);
        let line = command_line("", &argv).unwrap();
        let out = std::process::Command::new("sh")
            .args(["-c", &line])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "a b|$(id)|it's; `x`|say \"hi\" $HOME \\|two\nlines||A=1|~|binary_id(=a::b)|"
        );
        assert_eq!(command_line("make a; b", &[]).unwrap(), "make a; b");
        assert!(command_line("make", &argv).is_err());
        assert!(command_line("", &[String::new()]).is_err());
        assert!(command_line("", &["a\0b".to_owned()]).is_err());
    }

    #[test]
    fn log_chunks_end_on_char_boundaries() {
        let text = "héllo €".as_bytes();
        // Cut inside the 3-byte euro sign: the partial sequence is left for the next chunk.
        let cut = text.len() - 1;
        let (first, used) = decode_chunk(&text[..cut], false);
        assert_eq!(first, "héllo ");
        assert_eq!(used, cut - 2);
        let (rest, used2) = decode_chunk(&text[used..], false);
        assert_eq!(rest, "€");
        assert_eq!(used + used2, text.len());
    }

    #[test]
    fn invalid_bytes_are_replaced_and_consumed() {
        let (text, used) = decode_chunk(b"a\xffb", false);
        assert_eq!(text, "a\u{fffd}b");
        assert_eq!(used, 3);
    }

    #[test]
    fn a_truncated_sequence_at_eof_is_consumed() {
        let (text, used) = decode_chunk(b"ok\xe2\x82", true);
        assert_eq!(text, "ok\u{fffd}");
        assert_eq!(used, 4);
    }
}
