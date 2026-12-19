//! Luau scripting over REST: what loaded, reloads, commands, declarations, the journal.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use vett_api::{
    EffectDto, JournalEntryDto, JournalParams, RunCommandDto, RunCommandReq, ScriptDiagnosticDto,
    ScriptPackageDto, ScriptsDto,
};
use vett_engine::{Effect, Initiator, Mode};
use vett_lua::{CallOpts, ExportKind, Layer};

use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::scripting::Scripting;
use crate::state::AppState;

/// The scripting routes.
pub fn routes() -> axum::Router<AppState> {
    use axum::routing::{get, post};
    use vett_api::routes;
    axum::Router::new()
        .route(routes::SCRIPTS, get(list))
        .route(routes::SCRIPTS_RELOAD, post(reload))
        .route(routes::SCRIPTS_RUN, post(run))
        .route(routes::SCRIPTS_STUBS, get(stubs))
        .route(routes::JOURNAL, get(journal))
}

fn scripting(s: &AppState) -> Result<Arc<Scripting>, ApiError> {
    s.scripting
        .get()
        .cloned()
        .ok_or_else(|| ApiError::unavailable("scripts are still loading"))
}

fn name<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(crate) fn scripts_dto(sc: &Scripting) -> ScriptsDto {
    let l = sc.loaded();
    let packages = l
        .host
        .packages()
        .into_iter()
        .map(|p| ScriptPackageDto {
            name: p.name,
            version: p.version.to_string(),
            layer: match p.layer {
                Layer::FirstParty => "first_party",
                Layer::UserGlobal => "user",
                Layer::Project => "project",
            }
            .to_owned(),
            location: p.location,
            declared: p.declared.names().map(str::to_owned).collect(),
            granted: p.granted.names().map(str::to_owned).collect(),
            tabs: p.tabs,
            commands: p.commands,
            views: p.views,
        })
        .collect();
    let diagnostics = sc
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
        packages,
        diagnostics,
    }
}

pub async fn list(State(s): State<AppState>) -> Result<Json<ScriptsDto>, ApiError> {
    let sc = scripting(&s)?;
    Ok(Json(scripts_dto(&sc)))
}

pub async fn reload(State(s): State<AppState>) -> Result<Json<ScriptsDto>, ApiError> {
    let sc = scripting(&s)?;
    sc.reload().await;
    Ok(Json(scripts_dto(&sc)))
}

pub async fn stubs(State(s): State<AppState>) -> Result<String, ApiError> {
    let _ = scripting(&s)?;
    let reg = crate::prims::registry().map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(vett_engine::stubs::luau_declarations(&reg))
}

fn effects(sc: &Scripting, trace: u64) -> Vec<EffectDto> {
    sc.journal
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
    let sc = scripting(&s)?;
    let host = sc.loaded().host.clone();
    let initiator = if req.unattended {
        Initiator::Unattended
    } else {
        Initiator::Person
    };
    let call = |mode: Mode, trace: u64| {
        let host = host.clone();
        let (cmd, args) = (req.command.clone(), req.args.clone());
        async move {
            host.call_export(
                ExportKind::Command,
                &cmd,
                "run",
                args,
                CallOpts {
                    initiator,
                    mode,
                    trace: Some(trace),
                },
            )
            .await
        }
    };
    let prim = |e: vett_engine::PrimError| ApiError::from_prim(&e);
    if req.dry_run || !(req.confirmed || req.unattended) {
        let trace = host.new_trace();
        let result = call(Mode::DryRun, trace).await.map_err(prim)?;
        let effects = effects(&sc, trace);
        let destructive = sc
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
    let trace = host.new_trace();
    let result = call(Mode::Live, trace).await.map_err(prim)?;
    Ok(Json(RunCommandDto {
        outcome: "done".into(),
        result,
        effects: effects(&sc, trace),
    }))
}

pub async fn journal(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<JournalParams>,
) -> Result<Json<Vec<JournalEntryDto>>, ApiError> {
    let sc = scripting(&s)?;
    let mut v: Vec<JournalEntryDto> = sc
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
