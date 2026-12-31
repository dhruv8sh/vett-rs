//! The API frontends use for packages: listing, rows, drawing, commands, input, actions,
//! notices, and the key bindings and theme.
//!
//! These handlers are not primitives: a package reaches others with `Call` and `Open`.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use serde_json::Value;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use vett_api::{
    ErrorBody, ErrorCode, PackageActReq, PackageActionReq, PackageActionResultReq,
    PackageCommandReq, PackageEffectDto, PackageNotice, PackageOutcomeDto, PackageSourceReq,
    PackagesDto, UiDto, routes,
};
use vett_engine::{ErrKind, Reach};
use vett_host::files::{RootConfig, theme};
use vett_host::{Context, Error, Host};
use vett_sdk::protocol::{FrameRequest, ViewContext};

use crate::devices::Asker;
use crate::error::ApiError;
use crate::executables::ExecutableHost;
use crate::extract::ApiJson;
use crate::state::AppState;

pub fn routes() -> axum::Router<AppState> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route(routes::PACKAGES, get(list))
        .route(routes::PACKAGES_RELOAD, post(reload))
        .route(routes::PACKAGES_SOURCE, post(source))
        .route(routes::PACKAGES_RENDER, post(render))
        .route(routes::PACKAGES_FRAME, post(frame))
        .route(routes::PACKAGES_COMMAND, post(command))
        .route(routes::PACKAGES_ACTION, post(action))
        .route(routes::PACKAGES_ACT, post(act))
        .route(routes::PACKAGES_ACTION_RESULT, post(action_result))
        .route(routes::PACKAGES_EVENTS, get(events))
        .route(routes::UI, get(ui))
        // A view's model carries its rows, which may well pass axum's 2 MB.
        .layer(DefaultBodyLimit::max(
            usize::try_from(vett_sdk::protocol::MAX_MESSAGE).unwrap_or(usize::MAX),
        ))
}

fn executables(s: &AppState) -> Result<Arc<ExecutableHost>, ApiError> {
    s.executables
        .get()
        .cloned()
        .ok_or_else(|| ApiError::unavailable("this daemon runs no package executables"))
}

fn host(s: &AppState) -> Result<Host, ApiError> {
    executables(s)?
        .host()
        .ok_or_else(|| ApiError::unavailable("packages are still loading"))
}

fn api_error(e: Error) -> ApiError {
    let code = match e.code.as_str() {
        "not_found" | "unknown_method" => ErrorCode::NotFound,
        "denied" | "out_of_scope" | "needs_confirmation" => ErrorCode::Refused,
        // `no_view`: a component's page has to be sent again.
        "conflict" | "no_view" => ErrorCode::Conflict,
        "unavailable" | "timeout" | "closed" | "busy" | "budget" | "external" => {
            ErrorCode::Unavailable
        }
        "panic" | "internal" => ErrorCode::Internal,
        _ => ErrorCode::Invalid,
    };
    ApiError(ErrorBody::new(code, e.message))
}

fn name<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The answer to an effectful request: what the journal says it did, or that it needs the
/// person's confirmation.
fn outcome(
    s: &AppState,
    context: &Context,
    confirmed: bool,
    result: Result<Value, Error>,
) -> Result<Json<PackageOutcomeDto>, ApiError> {
    let journal = s
        .packages
        .get()
        .map(|p| p.journal.for_trace(context.trace()))
        .unwrap_or_default();
    let effect = |e: vett_engine::JournalEntry| PackageEffectDto {
        primitive: e.primitive,
        effect: name(e.effect),
        preview: e.preview,
    };
    let refused: Vec<PackageEffectDto> = journal
        .iter()
        .filter(|e| e.error == Some(ErrKind::NeedsConfirmation))
        .cloned()
        .map(effect)
        .collect();
    if !confirmed && !refused.is_empty() {
        return Ok(Json(PackageOutcomeDto::NeedsConfirmation {
            params: Value::Null,
            effects: refused,
        }));
    }
    Ok(Json(PackageOutcomeDto::Done {
        result: result.map_err(api_error)?,
        effects: journal
            .into_iter()
            .filter(|e| e.effect.mutates() && e.error.is_none())
            .map(effect)
            .collect(),
    }))
}

async fn list(State(s): State<AppState>) -> Result<Json<PackagesDto>, ApiError> {
    Ok(Json(host(&s)?.status()))
}

async fn reload(State(s): State<AppState>) -> Result<Json<PackagesDto>, ApiError> {
    let host = host(&s)?;
    // A whole new generation, so tabs and method plugins follow; it reloads the packages.
    if let Some(runtime) = s.packages.get() {
        runtime.reload().await;
    }
    host.settle(Duration::from_secs(5)).await;
    Ok(Json(host.status()))
}

async fn source(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<PackageSourceReq>,
) -> Result<Json<Value>, ApiError> {
    let host = host(&s)?;
    let rows = host.source(&req.tab, Context::hook()).await;
    let rows = rows.map_err(api_error)?;
    Ok(Json(executables(&s)?.scoped_rows(&req.tab, rows).await))
}

async fn render(
    State(s): State<AppState>,
    Asker(reach): Asker,
    ApiJson(view): ApiJson<ViewContext>,
) -> Result<Json<Value>, ApiError> {
    let host = host(&s)?;
    let tree = host.render(view, Context::hook().with_reach(reach)).await;
    tree.map(Json).map_err(api_error)
}

async fn frame(
    State(s): State<AppState>,
    Asker(reach): Asker,
    ApiJson(req): ApiJson<FrameRequest>,
) -> Result<Json<Value>, ApiError> {
    let host = host(&s)?;
    let reply = host.frame(req, Context::hook().with_reach(reach)).await;
    reply.map(Json).map_err(api_error)
}

async fn command(
    State(s): State<AppState>,
    Asker(reach): Asker,
    ApiJson(req): ApiJson<PackageCommandReq>,
) -> Result<Json<PackageOutcomeDto>, ApiError> {
    let host = host(&s)?;
    let context = Context::person()
        .with_reach(reach)
        .with_confirmed(req.confirmed);
    let result = host
        .command(req.command, req.args, req.view, context.clone())
        .await;
    outcome(&s, &context, req.confirmed, result)
}

async fn action_result(
    State(s): State<AppState>,
    Asker(reach): Asker,
    ApiJson(req): ApiJson<PackageActionResultReq>,
) -> Result<Json<PackageOutcomeDto>, ApiError> {
    let host = host(&s)?;
    let context = Context::person()
        .with_reach(reach)
        .with_confirmed(req.confirmed);
    let result = host
        .action_result(req.view, req.result, context.clone())
        .await;
    outcome(&s, &context, req.confirmed, result)
}

async fn action(
    State(s): State<AppState>,
    Asker(reach): Asker,
    ApiJson(req): ApiJson<PackageActionReq>,
) -> Result<Json<PackageOutcomeDto>, ApiError> {
    let host = host(&s)?;
    let context = Context::person()
        .with_reach(reach)
        .with_confirmed(req.confirmed)
        .with_dry_run(req.dry_run);
    let result = host
        .action(req.tab, req.action, req.rows, req.args, context.clone())
        .await;
    outcome(&s, &context, req.confirmed || req.dry_run, result)
}

/// A bound key: the answer says what the parameters came to, for the confirmation.
async fn act(
    State(s): State<AppState>,
    Asker(reach): Asker,
    ApiJson(req): ApiJson<PackageActReq>,
) -> Result<Json<PackageOutcomeDto>, ApiError> {
    let host = host(&s)?;
    let context = Context::person()
        .with_reach(reach)
        .with_confirmed(req.confirmed);
    let done = host
        .act(
            &req.action,
            &req.context,
            &req.params,
            req.view,
            context.clone(),
        )
        .await;
    let (result, params) = match done {
        Ok((result, params)) => (Ok(result), params),
        Err(e) => (Err(e), req.params),
    };
    let mut out = outcome(&s, &context, req.confirmed, result)?;
    if let PackageOutcomeDto::NeedsConfirmation { params: shown, .. } = &mut out.0 {
        *shown = params;
    }
    Ok(out)
}

async fn events(
    State(s): State<AppState>,
    Asker(reach): Asker,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let host = host(&s)?;
    let notices = BroadcastStream::new(executables(&s)?.notices()).map(move |n| {
        // A lagged subscriber missed invalidations: have it fetch everything again.
        let n = n.unwrap_or_else(|_| PackageNotice::Changed {
            generation: host.status().generation,
        });
        // Pages a package opens open at the computer, once.
        if reach != Reach::Everything && matches!(n, PackageNotice::Open { .. }) {
            return None;
        }
        Event::default().json_data(&n).ok()
    });
    let stopping = s.shutdown_requested();
    let stream = futures::StreamExt::take_until(notices, stopping);
    let stream = futures::StreamExt::filter_map(stream, |e| std::future::ready(e.map(Ok)));
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn ui(State(s): State<AppState>) -> Result<Json<UiDto>, ApiError> {
    let read = || {
        let root = RootConfig::load(&s.paths)?;
        // With packages running, their actions are known; before that only vett's own.
        let keys = match executables(&s)
            .ok()
            .as_deref()
            .and_then(ExecutableHost::host)
        {
            Some(host) => host.keys(),
            None => vett_host::bindings::Catalog::default()
                .resolve(&vett_host::files::keymaps(&root.keymaps_path(&s.paths))?),
        };
        let theme = theme(&root.theme_path(&s.paths))?;
        Ok::<_, vett_host::files::FileError>(UiDto {
            builtins: keys.builtins,
            global: keys.global,
            theme,
        })
    };
    read()
        .map(Json)
        .map_err(|e| ApiError::invalid(e.to_string()))
}
