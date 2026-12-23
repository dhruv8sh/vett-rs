use std::time::Duration;

use serde::Serialize;

use tokio::signal::unix::{Signal, SignalKind, signal};
use vett_api::{
    BuildDto, BuildListParams, BuildLogDto, BuildLogParams, CancelBuildReq, ErrorBody, ErrorCode,
    FetchBuildDto, FetchBuildReq, SubmitBuildReq, routes,
};
use vett_client::ClientError;

use super::{CmdResult, cwd};
use crate::cli::{BuildCommand, BuildRunArgs};
use crate::ctx::Ctx;
use crate::output;

const POLL: Duration = Duration::from_millis(200);
/// After Ctrl-C, how long to wait for the daemon to record the cancellation.
const CANCEL_WAIT: Duration = Duration::from_secs(10);

pub async fn run(ctx: &Ctx, command: BuildCommand) -> CmdResult {
    match command {
        BuildCommand::Run(args) => run_build(ctx, args).await,
        BuildCommand::List { all, project } => {
            // Resolved here: a path like `.` works, and an older daemon that ignores the
            // filter is filtered after it.
            let project = match project {
                Some(selector) => Some(super::review::find_project(ctx, &selector).await?),
                None => None,
            };
            let mut builds: Vec<BuildDto> = ctx
                .client
                .get_query(
                    routes::BUILDS,
                    &BuildListParams {
                        all,
                        project: project.as_ref().map(|p| p.id.clone()),
                        ..Default::default()
                    },
                )
                .await?;
            if let Some(p) = &project {
                builds.retain(|b| b.project.as_deref() == Some(p.name.as_str()));
            }
            output::builds(ctx.json, &builds);
            Ok(())
        }
        BuildCommand::Log { build, follow } => log(ctx, &build, follow).await,
        BuildCommand::Rerun { build, detach } => rerun(ctx, &build, detach).await,
        BuildCommand::Wait { build } => wait(ctx, &build).await,
        BuildCommand::Fetch {
            build,
            destination,
            paths,
        } => fetch(ctx, &build, &destination, paths).await,
        BuildCommand::Cancel { build } => {
            let job: BuildDto = ctx
                .client
                .post(
                    &routes::build_cancel(&build),
                    &CancelBuildReq {
                        reason: Some("cancelled from the command line".to_string()),
                    },
                )
                .await?;
            if ctx.json {
                output::print_json(&job);
            } else {
                out!("Cancelling build {} ({})", job.short_id, job.command);
            }
            Ok(())
        }
    }
}

async fn fetch(
    ctx: &Ctx,
    build: &str,
    destination: &std::path::Path,
    paths: Vec<String>,
) -> CmdResult {
    let destination = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        cwd()?.join(destination)
    };
    let done: FetchBuildDto = ctx
        .client
        .post(
            &routes::build_fetch(build),
            &FetchBuildReq {
                destination: destination.display().to_string(),
                paths,
            },
        )
        .await?;
    if ctx.json {
        output::print_json(&done);
    } else {
        out!(
            "Fetched {} from build {} into {}",
            done.paths.join(", "),
            done.build.short_id,
            done.destination
        );
    }
    Ok(())
}

/// Says on stderr why a remote build ran locally.
fn warn_fallback(job: &BuildDto) {
    if let Some(why) = &job.fallback {
        eprintln!("vett: warning: build {}: {why}", job.short_id);
    }
}

/// `vett build log --json`: the whole output as one document.
#[derive(Serialize)]
struct LogDoc {
    build: BuildDto,
    data: String,
    next_offset: u64,
}

/// Prints the output so far; with `follow`, keeps printing until the build ends. With
/// `--json`, collects it and prints one [`LogDoc`] at the end.
async fn log(ctx: &Ctx, build: &str, follow: bool) -> CmdResult {
    let job: BuildDto = ctx.client.get(&routes::build(build)).await?;
    let mut offset = 0;
    let mut collected = String::new();
    loop {
        let chunk = next_chunk(ctx, &job.id, offset).await?;
        offset = chunk.next_offset;
        if ctx.json {
            collected.push_str(&chunk.data);
        } else {
            output::emit_raw(&chunk.data);
        }
        if chunk.data.is_empty() {
            if !follow || chunk.finished {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
    }
    if ctx.json {
        // After --follow the build has ended: report its final state.
        let build = if follow {
            ctx.client.get(&routes::build(&job.id)).await?
        } else {
            job
        };
        output::print_json(&LogDoc {
            build,
            data: collected,
            next_offset: offset,
        });
    }
    Ok(())
}

async fn run_build(ctx: &Ctx, args: BuildRunArgs) -> CmdResult {
    let session = session();
    let priority = args
        .priority
        .map_or_else(|| default_priority(session.as_deref()), |p| p.as_str());
    let req = SubmitBuildReq {
        command: shell_join(&args.command),
        argv: Vec::new(),
        cwd: cwd()?.display().to_string(),
        priority: Some(priority.to_string()),
        task: None,
        requested_by: session.map(|s| format!("agent:{s}")),
        remote: args.remote,
        local: args.local,
    };
    submit(ctx, req, args.detach).await
}

/// `vett build rerun`: the same command, directory, task, priority and target as `build`.
async fn rerun(ctx: &Ctx, build: &str, detach: bool) -> CmdResult {
    let old: BuildDto = ctx.client.get(&routes::build(build)).await?;
    let req = SubmitBuildReq::again(&old, session().map(|s| format!("agent:{s}")));
    submit(ctx, req, detach).await
}

fn session() -> Option<String> {
    std::env::var("VETT_SESSION_ID")
        .ok()
        .filter(|s| !s.is_empty())
}

fn default_priority(session: Option<&str>) -> &'static str {
    if session.is_some() {
        "workflow"
    } else {
        "interactive"
    }
}

/// Queues `req`, then (unless `detach`) streams it until it ends.
async fn submit(ctx: &Ctx, req: SubmitBuildReq, detach: bool) -> CmdResult {
    // Listening starts here, before the build exists: a SIGINT at any later point is queued
    // and handled, never left to the default handler that would kill `vett` and leave the
    // build running in the daemon. With --detach nothing waits, so the default applies.
    let mut sigint = if detach {
        None
    } else {
        Some(
            signal(SignalKind::interrupt())
                .map_err(|e| ErrorBody::internal(format!("cannot listen for Ctrl-C: {e}")))?,
        )
    };
    let job: BuildDto = ctx.client.post(routes::BUILDS, &req).await?;
    if detach {
        if ctx.json {
            output::print_json(&job);
        } else {
            out!(
                "Queued build {} ({}) on {}",
                job.short_id,
                job.command,
                job.target
            );
        }
        return Ok(());
    }
    match sigint.as_mut() {
        Some(sigint) => wait_for_build(ctx, &job, sigint, true).await,
        None => Ok(()),
    }
}

/// `vett build wait`: follows an existing build like `run` does; Ctrl-C stops waiting and
/// leaves the build alone.
async fn wait(ctx: &Ctx, build: &str) -> CmdResult {
    let mut sigint = signal(SignalKind::interrupt())
        .map_err(|e| ErrorBody::internal(format!("cannot listen for Ctrl-C: {e}")))?;
    let job: BuildDto = ctx.client.get(&routes::build(build)).await?;
    wait_for_build(ctx, &job, &mut sigint, false).await
}

/// Streams the build's output until it ends and reports the outcome. On Ctrl-C, cancels it
/// when `cancel`, else stops waiting at once.
async fn wait_for_build(ctx: &Ctx, job: &BuildDto, sigint: &mut Signal, cancel: bool) -> CmdResult {
    let mut offset = 0;
    let mut said_waiting: Option<String> = None;
    let mut interrupted_at: Option<tokio::time::Instant> = None;
    loop {
        // Ctrl-C is watched on every iteration, while fetching and while sleeping.
        let chunk = tokio::select! {
            chunk = next_chunk(ctx, &job.id, offset) => chunk?,
            _ = sigint.recv() => {
                on_ctrl_c(ctx, job, &mut interrupted_at, cancel).await?;
                continue;
            }
        };
        offset = chunk.next_offset;
        if !ctx.json {
            output::emit_raw(&chunk.data);
        }
        if chunk.finished && chunk.data.is_empty() {
            break;
        }
        if chunk.state == "queued" {
            let now: BuildDto = ctx.client.get(&routes::build(&job.id)).await?;
            if now.waiting.is_some() && now.waiting != said_waiting {
                eprintln!(
                    "vett: build {} is waiting: {}",
                    job.short_id,
                    now.waiting.as_deref().unwrap_or("")
                );
                said_waiting = now.waiting;
            }
        }
        if interrupted_at.is_some_and(|t| t.elapsed() > CANCEL_WAIT) {
            break;
        }
        if chunk.data.is_empty() {
            tokio::select! {
                () = tokio::time::sleep(POLL) => {}
                _ = sigint.recv() => {
                    on_ctrl_c(ctx, job, &mut interrupted_at, cancel).await?;
                }
            }
        }
    }

    let done: BuildDto = ctx.client.get(&routes::build(&job.id)).await?;
    warn_fallback(&done);
    match done.state.as_str() {
        "succeeded" => {
            if ctx.json {
                output::print_json(&done);
            }
            Ok(())
        }
        // Ctrl-C lost the race with a build that failed on its own: report what happened.
        state if interrupted_at.is_some() && state != "failed" => Err(ErrorBody::new(
            ErrorCode::Interrupted,
            format!("cancelled build {}", done.short_id),
        )),
        _ => {
            let what = match (done.exit_code, &done.reason) {
                (Some(code), _) => format!("failed with exit code {code}"),
                (None, Some(reason)) => format!("{}: {reason}", done.state),
                (None, None) => done.state.clone(),
            };
            Err(ErrorBody::new(
                ErrorCode::BuildFailed,
                format!("build {} {what}", done.short_id),
            )
            .with_hint(format!(
                "see the output with `vett build log {}`",
                done.short_id
            )))
        }
    }
}

/// First Ctrl-C cancels the build (when `cancel`); a second one, or the first without
/// `cancel`, stops waiting at once.
async fn on_ctrl_c(
    ctx: &Ctx,
    job: &BuildDto,
    interrupted_at: &mut Option<tokio::time::Instant>,
    cancel: bool,
) -> Result<(), ErrorBody> {
    if !cancel {
        return Err(ErrorBody::new(
            ErrorCode::Interrupted,
            format!(
                "stopped waiting for build {}; it keeps running",
                job.short_id
            ),
        )
        .with_hint(format!(
            "wait again with `vett build wait {}`",
            job.short_id
        )));
    }
    if interrupted_at.is_some() {
        return Err(ErrorBody::new(
            ErrorCode::Interrupted,
            format!("stopped waiting for build {}", job.short_id),
        ));
    }
    *interrupted_at = Some(cancel_after_ctrl_c(ctx, job).await?);
    Ok(())
}

/// Asks the daemon to cancel after Ctrl-C. A refusal means the build had already finished:
/// that is a race, not an error, and the caller reports the build's real final state.
async fn cancel_after_ctrl_c(ctx: &Ctx, job: &BuildDto) -> Result<tokio::time::Instant, ErrorBody> {
    let reply: Result<BuildDto, ClientError> = ctx
        .client
        .post(
            &routes::build_cancel(&job.id),
            &CancelBuildReq {
                reason: Some("interrupted".to_string()),
            },
        )
        .await;
    match reply {
        Ok(_) => {}
        Err(ClientError::Api(body))
            if matches!(
                body.code,
                ErrorCode::Conflict | ErrorCode::Refused | ErrorCode::Invalid
            ) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(tokio::time::Instant::now())
}

async fn next_chunk(ctx: &Ctx, id: &str, offset: u64) -> Result<BuildLogDto, ErrorBody> {
    Ok(ctx
        .client
        .get_query(
            &routes::build_log(id),
            &BuildLogParams { offset, max: None },
        )
        .await?)
}

/// One argument is a command line as typed; several are quoted for `sh` and joined.
pub fn shell_join(args: &[String]) -> String {
    if let [line] = args {
        return line.clone();
    }
    args.iter()
        .enumerate()
        .map(|(i, a)| {
            // A first word with `=` (`FOO=1`) would be an environment assignment to the shell.
            let safe = !a.is_empty()
                && a.chars().all(|c| {
                    c.is_ascii_alphanumeric() || "-_./:,+@%".contains(c) || (c == '=' && i > 0)
                });
            if safe {
                a.clone()
            } else {
                format!("'{}'", a.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::shell_join;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn one_argument_is_a_command_line() {
        assert_eq!(shell_join(&s(&["make && make test"])), "make && make test");
    }

    #[test]
    fn several_arguments_are_quoted() {
        assert_eq!(
            shell_join(&s(&[
                "cargo",
                "test",
                "--",
                "it's here",
                "a b",
                "x=1",
                "plain/path.rs"
            ])),
            "cargo test -- 'it'\\''s here' 'a b' x=1 plain/path.rs"
        );
        assert_eq!(shell_join(&s(&["echo", ""])), "echo ''");
        assert_eq!(shell_join(&s(&["FOO=1", "make"])), "'FOO=1' make");
    }
}
