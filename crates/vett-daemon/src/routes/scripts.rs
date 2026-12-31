//! Packages over REST: what loaded, reloads, commands, the journal.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use vett_api::{
    EffectDto, JournalEntryDto, JournalParams, RunCommandDto, RunCommandReq, ScriptDiagnosticDto,
    ScriptsDto,
};
use vett_engine::{CallOpts, Effect, Initiator, Mode};

use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::packages::PackageRuntime;
use crate::state::AppState;

/// The package routes.
pub fn routes() -> axum::Router<AppState> {
    use axum::routing::{get, post};
    use vett_api::routes;
    axum::Router::new()
        .route(routes::SCRIPTS, get(list))
        .route(routes::SCRIPTS_RELOAD, post(reload))
        .route(routes::SCRIPTS_RUN, post(run))
        .route(routes::JOURNAL, get(journal))
}

fn runtime(s: &AppState) -> Result<Arc<PackageRuntime>, ApiError> {
    s.packages
        .get()
        .cloned()
        .ok_or_else(|| ApiError::unavailable("packages are still loading"))
}

fn name<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) fn scripts_dto(rt: &PackageRuntime) -> ScriptsDto {
    let l = rt.loaded();
    let diagnostics = rt
        .diagnostics()
        .into_iter()
        .map(|d| ScriptDiagnosticDto {
            source: d.source,
            package: d.package,
            file: d.file,
            line: d.line,
            message: d.message,
            severity: name(d.severity),
        })
        .collect();
    ScriptsDto {
        generation: l.generation,
        packages: l.packages.list(),
        diagnostics,
    }
}

pub async fn list(State(s): State<AppState>) -> Result<Json<ScriptsDto>, ApiError> {
    let rt = runtime(&s)?;
    Ok(Json(scripts_dto(&rt)))
}

pub async fn reload(State(s): State<AppState>) -> Result<Json<ScriptsDto>, ApiError> {
    let rt = runtime(&s)?;
    rt.reload().await;
    Ok(Json(scripts_dto(&rt)))
}

fn effects(rt: &PackageRuntime, trace: u64) -> Vec<EffectDto> {
    rt.journal
        .for_trace(trace)
        .into_iter()
        .filter(|e| e.effect.mutates())
        .map(|e| EffectDto {
            primitive: e.primitive,
            effect: name(e.effect),
            preview: e.preview,
        })
        .collect()
}

/// Runs a command: a preview when asked; otherwise a dry run first, and only when that is
/// not destructive (or the person confirmed) the live run.
pub async fn run(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<RunCommandReq>,
) -> Result<Json<RunCommandDto>, ApiError> {
    let rt = runtime(&s)?;
    let packages = rt.loaded().packages.clone();
    let initiator = if req.unattended {
        Initiator::Unattended
    } else {
        Initiator::Person
    };
    let call = |mode: Mode, trace: u64| {
        let packages = packages.clone();
        let (cmd, args) = (req.command.clone(), req.args.clone());
        async move {
            let opts = CallOpts {
                reach: vett_engine::Reach::Everything,
                initiator,
                mode,
                trace: Some(trace),
            };
            packages.run_command(&cmd, args, opts).await
        }
    };
    let prim = |e: vett_engine::PrimError| ApiError::from_prim(&e);
    if req.dry_run || !(req.confirmed || req.unattended) {
        let trace = rt.journal.new_trace();
        let result = call(Mode::DryRun, trace).await.map_err(prim)?;
        let effects = effects(&rt, trace);
        let destructive = rt
            .journal
            .for_trace(trace)
            .iter()
            .any(|e| e.effect == Effect::Destructive);
        if req.dry_run || destructive {
            return Ok(Json(RunCommandDto {
                outcome: if req.dry_run {
                    "preview"
                } else {
                    "needs_confirmation"
                }
                .into(),
                result,
                effects,
            }));
        }
    }
    let trace = rt.journal.new_trace();
    let result = call(Mode::Live, trace).await.map_err(prim)?;
    Ok(Json(RunCommandDto {
        outcome: "done".into(),
        result,
        effects: effects(&rt, trace),
    }))
}

pub async fn journal(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<JournalParams>,
) -> Result<Json<Vec<JournalEntryDto>>, ApiError> {
    let rt = runtime(&s)?;
    let mut v: Vec<JournalEntryDto> = rt
        .journal
        .since(p.after)
        .into_iter()
        .map(|e| JournalEntryDto {
            seq: e.seq,
            at: i64::try_from(e.at_ms)
                .ok()
                .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
                .map(|t| t.to_string())
                .unwrap_or_default(),
            trace: e.trace,
            primitive: e.primitive,
            package: e.package,
            effect: name(e.effect),
            mode: name(e.mode),
            initiator: name(e.initiator),
            preview: e.preview,
            error: e.error.map(name),
        })
        .collect();
    let limit = p.limit.unwrap_or(200).clamp(1, 10_000) as usize;
    if v.len() > limit {
        v.drain(..v.len() - limit);
    }
    Ok(Json(v))
}
