//! Profiles, personas, defaults and the resolve preview.

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{
    ContextItemDto, DefaultDto, ProfileDto, ResolveRequestDto, ResolvedSelectionDto,
    SelectionCatalogDto, SelectionEntryDto, SetDefaultReq,
};
use vett_core::selection::{ContextItem, ContextOrigin, OnFail, Origin, ProfileName, WorkKind};
use vett_core::settings::Scope;

use super::reviews::find_project;
use crate::convert;
use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::state::AppState;

fn origin(o: Origin) -> String {
    match o {
        Origin::Project => "project",
        Origin::User => "user",
    }
    .to_string()
}

fn on_fail(o: OnFail) -> String {
    match o {
        OnFail::Explain => "explain",
        OnFail::Fix => "fix",
        OnFail::Off => "off",
    }
    .to_string()
}

fn kind(s: &str) -> Result<WorkKind, ApiError> {
    WorkKind::ALL
        .into_iter()
        .find(|k| k.as_str() == s)
        .ok_or_else(|| ApiError::usage(format!("kind `{s}`: expected one of task, review, build")))
}

fn profile_name(s: &str) -> Result<ProfileName, ApiError> {
    s.parse()
        .map_err(|e| ApiError::usage(format!("profile `{s}`: {e}")))
}

/// `GET /v1/projects/{selector}/selection`.
pub async fn catalog(
    State(s): State<AppState>,
    UrlPath(selector): UrlPath<String>,
) -> Result<Json<SelectionCatalogDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    let (profiles, personas) = s.selection.catalog(project.id).await?;
    let mut defaults = std::collections::BTreeMap::new();
    for key in [
        "profile.task",
        "profile.review",
        "profile.build",
        "persona.review",
    ] {
        let value = s.settings.get(Scope::Project(project.id), key).await?.value;
        if let Some(v) = value.as_str().filter(|v| !v.is_empty()) {
            defaults.insert(key.to_string(), v.to_string());
        }
    }
    Ok(Json(SelectionCatalogDto {
        profiles: profiles
            .into_iter()
            .map(|e| SelectionEntryDto {
                name: e.name.to_string(),
                origin: origin(e.origin),
                path: e.path.display().to_string(),
                shadowed: e.shadowed,
                error: e.error,
            })
            .collect(),
        personas: personas
            .into_iter()
            .map(|e| SelectionEntryDto {
                name: e.name,
                origin: origin(e.origin),
                path: e.path.display().to_string(),
                shadowed: e.shadowed,
                error: None,
            })
            .collect(),
        defaults,
    }))
}

/// `GET /v1/projects/{selector}/profiles/{name}`.
pub async fn profile(
    State(s): State<AppState>,
    UrlPath((selector, name)): UrlPath<(String, String)>,
) -> Result<Json<ProfileDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    let (p, path) = s
        .selection
        .profile(project.id, &profile_name(&name)?)
        .await?;
    Ok(Json(ProfileDto {
        name: p.name.to_string(),
        origin: origin(p.origin),
        persona: p.persona.map(|persona| persona.path),
        model: p.model,
        effort: p.effort,
        permission_mode: p.permission_mode,
        context: p.context,
        on_fail: p.build.on_fail.map(on_fail),
        rebuild_after_fix: p.build.rebuild_after_fix,
        path: path.display().to_string(),
    }))
}

async fn set_default(
    s: &AppState,
    scope: Scope,
    kind_name: &str,
    name: &str,
) -> Result<Json<DefaultDto>, ApiError> {
    let kind = kind(kind_name)?;
    let name = profile_name(name)?;
    let resolved = s
        .settings
        .set(
            scope,
            &format!("profile.{}", kind.as_str()),
            serde_json::Value::String(name.to_string()),
        )
        .await?;
    Ok(Json(DefaultDto {
        kind: kind.as_str().to_string(),
        profile: Some(name.to_string()),
        cleared: resolved.cleared.map(str::to_string),
    }))
}

async fn forget_default(
    s: &AppState,
    scope: Scope,
    kind_name: &str,
) -> Result<Json<DefaultDto>, ApiError> {
    let kind = kind(kind_name)?;
    s.settings
        .unset(scope, &format!("profile.{}", kind.as_str()))
        .await?;
    Ok(Json(DefaultDto {
        kind: kind.as_str().to_string(),
        profile: None,
        cleared: None,
    }))
}

/// `PUT /v1/projects/{selector}/defaults/{kind}`.
pub async fn set_project_default(
    State(s): State<AppState>,
    UrlPath((selector, kind)): UrlPath<(String, String)>,
    ApiJson(req): ApiJson<SetDefaultReq>,
) -> Result<Json<DefaultDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    set_default(&s, Scope::Project(project.id), &kind, &req.profile).await
}

/// `DELETE /v1/projects/{selector}/defaults/{kind}`.
pub async fn forget_project_default(
    State(s): State<AppState>,
    UrlPath((selector, kind)): UrlPath<(String, String)>,
) -> Result<Json<DefaultDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    forget_default(&s, Scope::Project(project.id), &kind).await
}

/// `PUT /v1/defaults/{kind}`.
pub async fn set_user_default(
    State(s): State<AppState>,
    UrlPath(kind): UrlPath<String>,
    ApiJson(req): ApiJson<SetDefaultReq>,
) -> Result<Json<DefaultDto>, ApiError> {
    set_default(&s, Scope::Global, &kind, &req.profile).await
}

/// `DELETE /v1/defaults/{kind}`.
pub async fn forget_user_default(
    State(s): State<AppState>,
    UrlPath(kind): UrlPath<String>,
) -> Result<Json<DefaultDto>, ApiError> {
    forget_default(&s, Scope::Global, &kind).await
}

/// `POST /v1/projects/{selector}/selection/resolve`: what the selection would run as. Reads
/// profiles and settings; stores nothing.
pub async fn resolve(
    State(s): State<AppState>,
    UrlPath(selector): UrlPath<String>,
    ApiJson(req): ApiJson<ResolveRequestDto>,
) -> Result<Json<ResolvedSelectionDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    let kind = kind(&req.kind)?;
    let request = convert::selection_request(req.selection)?;
    let r = s.selection.resolve(project.id, kind, &request).await?;
    Ok(Json(ResolvedSelectionDto {
        profile: r.profile.as_ref().map(|(n, _)| n.to_string()),
        profile_origin: r.profile.as_ref().map(|(_, o)| origin(*o)),
        persona: r.persona.map(|p| p.path),
        model: r.model,
        effort: r.effort,
        permission_mode: r.permission_mode,
        context: r
            .context
            .into_iter()
            .map(|item| match item {
                ContextItem::File { path, origin } => ContextItemDto {
                    path,
                    origin: match origin {
                        ContextOrigin::Mention => "mention".to_string(),
                        ContextOrigin::Flag => "flag".to_string(),
                        ContextOrigin::Profile(name) => format!("profile:{name}"),
                        ContextOrigin::Default => "default".to_string(),
                        ContextOrigin::Automatic => "automatic".to_string(),
                    },
                },
                ContextItem::Generated { label, .. } => ContextItemDto {
                    path: label,
                    origin: "generated".to_string(),
                },
            })
            .collect(),
        on_fail: on_fail(r.on_fail),
        rebuild_after_fix: r.rebuild_after_fix,
    }))
}
