//! Projects, profile selection, settings, costs, the daemon's status and updates: each
//! primitive calls the REST handler, like `worktrees.rs`.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use vett_api::{
    CostParams, CostReportDto, CostSummaryDto, CostSummaryParams, DefaultDto, GhLimitsDto,
    IdentityDto, NotifyTestDto, ProfileDto, ProjectDto, RegisterProjectReq, ResolveRequestDto,
    ResolvedSelectionDto, SelectionCatalogDto, SelectionRequestDto, SetDefaultReq, SetSettingReq,
    SettingDto, SettingsDto, SettingsParams, StatusDto, UpdateCheckDto,
};
use vett_engine::{Caps, Cx, ErrKind, PrimError, PrimitiveDef, Reach, Source, primitive};

use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::{costs, projects, selection, settings, setup, system};

pub const PRIMITIVES: &[PrimitiveDef] = &[
    PROJECT_LIST,
    PROJECT_REGISTER,
    PROJECT_REMOVE,
    SELECTION_CATALOG,
    SELECTION_PROFILE,
    SELECTION_SET_DEFAULT,
    SELECTION_FORGET_DEFAULT,
    SELECTION_RESOLVE,
    SETTING_LIST,
    SETTING_SET,
    SETTING_UNSET,
    SYSTEM_IDENTITY,
    SYSTEM_STATUS,
    SYSTEM_GITHUB_LIMITS,
    UPDATE_CHECK,
    NOTIFY_TEST,
    COST_REPORT,
    COST_SUMMARY,
    EVENT_LIST,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("projects::list", Coverage::Primitive("project.list")),
    (
        "projects::register",
        Coverage::Primitive("project.register"),
    ),
    ("projects::remove", Coverage::Primitive("project.remove")),
    (
        "focus_groups::list",
        Coverage::No("a view is told which projects its window focuses"),
    ),
    (
        "focus_groups::put",
        Coverage::No("groups are the person's, chosen in the apps"),
    ),
    (
        "focus_groups::remove",
        Coverage::No("groups are the person's, chosen in the apps"),
    ),
    (
        "selection::catalog",
        Coverage::Primitive("selection.catalog"),
    ),
    (
        "selection::profile",
        Coverage::Primitive("selection.profile"),
    ),
    (
        "selection::set_project_default",
        Coverage::Primitive("selection.set_default"),
    ),
    (
        "selection::set_user_default",
        Coverage::Primitive("selection.set_default"),
    ),
    (
        "selection::forget_project_default",
        Coverage::Primitive("selection.forget_default"),
    ),
    (
        "selection::forget_user_default",
        Coverage::Primitive("selection.forget_default"),
    ),
    (
        "selection::resolve",
        Coverage::Primitive("selection.resolve"),
    ),
    ("settings::list", Coverage::Primitive("setting.list")),
    ("settings::set", Coverage::Primitive("setting.set")),
    ("settings::unset", Coverage::Primitive("setting.unset")),
    ("setup::identity", Coverage::Primitive("system.identity")),
    ("system::status", Coverage::Primitive("system.status")),
    (
        "system::github_limits",
        Coverage::Primitive("system.github_limits"),
    ),
    (
        "system::shutdown",
        Coverage::No("a script must not stop the daemon"),
    ),
    ("system::update_check", Coverage::Primitive("update.check")),
    (
        "system::update_installed",
        Coverage::No(
            "reported by the vett binary after it replaced itself; a script reporting an \
             install would restart the daemon",
        ),
    ),
    ("system::notify_test", Coverage::Primitive("notify.test")),
    ("costs::report", Coverage::Primitive("cost.report")),
    ("costs::summary", Coverage::Primitive("cost.summary")),
    (
        "events::stream",
        Coverage::No("events reach packages as hooks"),
    ),
    (
        "scripts::list",
        Coverage::No("packages see each other through their own manifests; the list is for people"),
    ),
    (
        "scripts::reload",
        Coverage::No("a package must not reload the host it runs in"),
    ),
    (
        "scripts::run",
        Coverage::No("commands are run by people, through `vett run`"),
    ),
    (
        "scripts::journal",
        Coverage::No("the journal audits packages; packages must not read or depend on it"),
    ),
];

// ---- projects -------------------------------------------------------------------------

/// A project: its name, id, root or `owner/name`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectArg {
    pub project: String,
}

/// The projects registered with vett.
#[primitive(ns = "project", caps = store_read, effect = read)]
async fn project_list(cx: &Cx) -> Result<Vec<ProjectDto>, PrimError> {
    let Json(out) = projects::list(State(state(cx)?)).await?;
    Ok(out)
}

/// Registers the repository containing `path` (absolute) with vett.
#[primitive(ns = "project", caps = store_write, effect = write, preview = register_preview)]
async fn project_register(cx: &Cx, args: RegisterProjectReq) -> Result<ProjectDto, PrimError> {
    let Json(out) = projects::register(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn register_preview(
    _cx: &Cx,
    args: &RegisterProjectReq,
) -> Result<serde_json::Value, PrimError> {
    describe("project.register", args)
}

/// Removes a project from vett (its repository and worktrees stay on disk).
#[primitive(ns = "project", caps = store_write, effect = write, preview = remove_preview)]
async fn project_remove(cx: &Cx, args: ProjectArg) -> Result<ProjectDto, PrimError> {
    let Json(out) = projects::remove(State(state(cx)?), Path(args.project)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn remove_preview(_cx: &Cx, args: &ProjectArg) -> Result<serde_json::Value, PrimError> {
    describe("project.remove", args)
}

// ---- selection ------------------------------------------------------------------------

/// A profile of a project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileArgs {
    pub project: String,
    pub name: String,
}

/// Sets the default profile for a kind of work, for a project or (without one) the user.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetDefaultArgs {
    /// `task`, `review` or `build`.
    pub kind: String,
    pub profile: String,
    /// The project scope; the user's own default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// Forgets the default profile for a kind of work, for a project or (without one) the user.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForgetDefaultArgs {
    /// `task`, `review` or `build`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// What to resolve: a project, a kind of work and the explicit choices.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveArgs {
    pub project: String,
    /// `task`, `review` or `build`.
    pub kind: String,
    #[serde(default)]
    pub selection: SelectionRequestDto,
}

/// A project's profiles, personas and defaults.
#[primitive(ns = "selection", caps = store_read | fs_read, effect = read, boxed)]
async fn selection_catalog(cx: &Cx, args: ProjectArg) -> Result<SelectionCatalogDto, PrimError> {
    let Json(out) = selection::catalog(State(state(cx)?), Path(args.project)).await?;
    Ok(out)
}

/// One profile of a project.
#[primitive(ns = "selection", caps = store_read | fs_read, effect = read, boxed)]
async fn selection_profile(cx: &Cx, args: ProfileArgs) -> Result<ProfileDto, PrimError> {
    let Json(out) = selection::profile(State(state(cx)?), Path((args.project, args.name))).await?;
    Ok(out)
}

/// Sets the default profile of a kind of work, for a project or the user.
#[primitive(ns = "selection", caps = store_write, effect = write, preview = set_default_preview)]
async fn selection_set_default(cx: &Cx, args: SetDefaultArgs) -> Result<DefaultDto, PrimError> {
    let s = state(cx)?;
    let req = ApiJson(SetDefaultReq {
        profile: args.profile,
    });
    let Json(out) = match args.project {
        Some(p) => selection::set_project_default(State(s), Path((p, args.kind)), req).await?,
        None => selection::set_user_default(State(s), Path(args.kind), req).await?,
    };
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn set_default_preview(
    _cx: &Cx,
    args: &SetDefaultArgs,
) -> Result<serde_json::Value, PrimError> {
    describe("selection.set_default", args)
}

/// Forgets the default profile of a kind of work, for a project or the user.
#[primitive(ns = "selection", caps = store_write, effect = write, preview = forget_default_preview)]
async fn selection_forget_default(
    cx: &Cx,
    args: ForgetDefaultArgs,
) -> Result<DefaultDto, PrimError> {
    let s = state(cx)?;
    let Json(out) = match args.project {
        Some(p) => selection::forget_project_default(State(s), Path((p, args.kind))).await?,
        None => selection::forget_user_default(State(s), Path(args.kind)).await?,
    };
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn forget_default_preview(
    _cx: &Cx,
    args: &ForgetDefaultArgs,
) -> Result<serde_json::Value, PrimError> {
    describe("selection.forget_default", args)
}

/// The profile, persona, model and context a kind of work would use in a project.
#[primitive(ns = "selection", caps = store_read | fs_read, effect = read, boxed)]
async fn selection_resolve(cx: &Cx, args: ResolveArgs) -> Result<ResolvedSelectionDto, PrimError> {
    let req = ResolveRequestDto {
        kind: args.kind,
        selection: args.selection,
    };
    let Json(out) = selection::resolve(State(state(cx)?), Path(args.project), ApiJson(req)).await?;
    Ok(out)
}

// ---- settings -------------------------------------------------------------------------

/// A setting to change, in a project or (without one) globally.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetSettingArgs {
    pub key: String,
    /// The value; a string is converted to the setting's type, as on the command line.
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// A setting to reset, in a project or (without one) globally.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnsetSettingArgs {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// Settings naming a program to run (`apps.browser`, ...) are a way to run code: only a
/// caller that may run any program (first-party or the person's own packages, holding `exec`)
/// may change them. What agents may do is changed only at the computer, never from a phone.
fn check_setting_key(cx: &Cx, key: &str) -> Result<(), PrimError> {
    let is_command =
        vett_core::settings::def(key).is_some_and(|d| d.kind == vett_core::settings::Kind::Command);
    let trusted_source = matches!(cx.caller().source, Source::FirstParty | Source::UserGlobal);
    if is_command && !(trusted_source && cx.grant().contains(Caps::EXEC)) {
        return Err(PrimError::new(
            ErrKind::Denied,
            format!(
                "setting `{key}` names a program to run; only your own packages holding \
                 `exec` may change it"
            ),
        ));
    }
    // It outlives the request: agents started later at the computer would run with it.
    if key == "agent.launch.permission_mode" && cx.reach() != Reach::Everything {
        return Err(PrimError::new(
            ErrKind::Denied,
            format!("setting `{key}` says what agents may do; change it on the computer"),
        ));
    }
    Ok(())
}

/// Every setting with its value and where the value comes from.
#[primitive(ns = "setting", caps = store_read, effect = read)]
async fn setting_list(cx: &Cx, args: SettingsParams) -> Result<SettingsDto, PrimError> {
    let Json(out) = settings::list(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Changes a setting, in a project or globally.
#[primitive(ns = "setting", caps = store_write, effect = write, preview = setting_set_preview)]
async fn setting_set(cx: &Cx, args: SetSettingArgs) -> Result<SettingDto, PrimError> {
    check_setting_key(cx, &args.key)?;
    let Json(out) = settings::set(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(SettingsParams {
            project: args.project,
        }),
        ApiJson(SetSettingReq { value: args.value }),
    )
    .await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn setting_set_preview(
    cx: &Cx,
    args: &SetSettingArgs,
) -> Result<serde_json::Value, PrimError> {
    check_setting_key(cx, &args.key)?;
    describe("setting.set", args)
}

/// Resets a setting to its inherited value, in a project or globally.
#[primitive(ns = "setting", caps = store_write, effect = write, preview = setting_unset_preview)]
async fn setting_unset(cx: &Cx, args: UnsetSettingArgs) -> Result<SettingDto, PrimError> {
    check_setting_key(cx, &args.key)?;
    let Json(out) = settings::unset(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(SettingsParams {
            project: args.project,
        }),
    )
    .await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn setting_unset_preview(
    cx: &Cx,
    args: &UnsetSettingArgs,
) -> Result<serde_json::Value, PrimError> {
    check_setting_key(cx, &args.key)?;
    describe("setting.unset", args)
}

// ---- system ---------------------------------------------------------------------------

/// Asks GitHub who the user is and records the login in the config file.
#[primitive(ns = "system", caps = forge_read | store_write, effect = write, preview = identity_preview)]
async fn system_identity(cx: &Cx) -> Result<IdentityDto, PrimError> {
    let Json(out) = setup::identity(State(state(cx)?)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn identity_preview(_cx: &Cx) -> Result<serde_json::Value, PrimError> {
    describe("system.identity", &())
}

/// The daemon's version, uptime, queues and pending update.
#[primitive(ns = "system", caps = store_read, effect = read, boxed)]
async fn system_status(cx: &Cx) -> Result<StatusDto, PrimError> {
    let Json(out) = system::status(State(state(cx)?)).await?;
    Ok(out)
}

/// Whether to ask GitHub now rather than use the last known limits.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LimitsArgs {
    #[serde(default)]
    pub fresh: bool,
}

/// The GitHub API rate limits and which API reads use.
#[primitive(ns = "system", caps = forge_read, effect = read)]
async fn system_github_limits(cx: &Cx, args: LimitsArgs) -> Result<GhLimitsDto, PrimError> {
    let q = system::LimitsParams { fresh: args.fresh };
    let Json(out) = system::github_limits(State(state(cx)?), ApiQuery(q)).await?;
    Ok(out)
}

/// Checks for a new vett release now.
#[primitive(ns = "update", caps = forge_read, effect = read)]
async fn update_check(cx: &Cx) -> Result<UpdateCheckDto, PrimError> {
    let Json(out) = system::update_check(State(state(cx)?)).await?;
    Ok(out)
}

/// Sends one test desktop notification, whatever the settings say.
#[primitive(ns = "notify", caps = ui, effect = external, preview = notify_test_preview)]
async fn notify_test(cx: &Cx) -> Result<NotifyTestDto, PrimError> {
    let Json(out) = system::notify_test(State(state(cx)?)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn notify_test_preview(_cx: &Cx) -> Result<serde_json::Value, PrimError> {
    describe("notify.test", &())
}

// ---- costs ----------------------------------------------------------------------------

/// Agent costs grouped by action, project, model or day.
#[primitive(ns = "cost", caps = store_read, effect = read)]
async fn cost_report(cx: &Cx, args: CostParams) -> Result<CostReportDto, PrimError> {
    let Json(out) = costs::report(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Agent costs today, this week and per day.
#[primitive(ns = "cost", caps = store_read, effect = read)]
async fn cost_summary(cx: &Cx, args: CostSummaryParams) -> Result<CostSummaryDto, PrimError> {
    let Json(out) = costs::summary(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::Path as FsPath;
    use std::sync::Arc;

    use vett_engine::{Caller, Journal, Services};

    use super::*;

    fn cx(source: Source, grant: Caps) -> Cx {
        Cx::new(
            Arc::new(Services::new()),
            Arc::new(Journal::new(4)),
            Caller::new("t", source),
            grant,
        )
    }

    #[test]
    fn command_settings_need_a_trusted_source_with_exec() {
        let root: Arc<FsPath> = Arc::from(FsPath::new("/r"));
        let project =
            cx(Source::Project { root }, Caps::all()).with_trusted_grant(Caps::all(), Caps::all());
        let e = check_setting_key(&project, "apps.browser").unwrap_err();
        assert_eq!(e.kind, ErrKind::Denied);
        assert!(check_setting_key(&project, "notifications.enabled").is_ok());
        let user_no_exec = cx(Source::UserGlobal, Caps::STORE_WRITE);
        assert!(check_setting_key(&user_no_exec, "apps.editor").is_err());
        let user = cx(Source::UserGlobal, Caps::STORE_WRITE | Caps::EXEC);
        assert!(check_setting_key(&user, "apps.editor").is_ok());
        assert!(check_setting_key(&user, "no.such.key").is_ok());
        assert!(check_setting_key(&user, "agent.launch.permission_mode").is_ok());
    }

    #[test]
    fn shutdown_and_update_installed_are_not_primitives() {
        for name in [
            "system::shutdown",
            "system::update_installed",
            "events::stream",
        ] {
            assert!(matches!(
                COVERAGE.iter().find(|(n, _)| *n == name).unwrap().1,
                Coverage::No(_)
            ));
        }
    }
}

/// Which daemon events to list.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EventListArgs {
    /// Events after this sequence number (default: the newest `limit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    /// At most this many, newest kept (default 100, at most 1000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Only these kinds (`task.created`) or kind prefixes (`task.*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
}

/// Recent daemon events, oldest first: what hooks react to, for activity feeds.
#[primitive(ns = "event", name = "list", caps = store_read, effect = read)]
async fn event_list(cx: &Cx, args: EventListArgs) -> Result<Vec<vett_api::EventDto>, PrimError> {
    let s = state(cx)?;
    let limit = args.limit.unwrap_or(100).clamp(1, 1000);
    let after = match args.after {
        Some(a) => a,
        None => s.last_seq().saturating_sub(u64::from(limit) * 4),
    };
    let events = s
        .events
        .since(after, 4 * limit)
        .await
        .map_err(|e| PrimError::new(ErrKind::Internal, e.to_string()))?;
    let wanted = |kind: &str| {
        args.kinds.as_ref().is_none_or(|ks| {
            ks.iter().any(|k| match k.strip_suffix('*') {
                Some(prefix) => kind.starts_with(prefix),
                None => k == kind,
            })
        })
    };
    let mut out: Vec<vett_api::EventDto> = events
        .iter()
        .filter(|e| wanted(e.kind.as_str()))
        .map(crate::convert::event)
        .collect();
    let keep = limit as usize;
    if out.len() > keep {
        out.drain(..out.len() - keep);
    }
    Ok(out)
}

#[cfg(test)]
mod event_tests {
    use super::*;

    #[test]
    fn event_list_args_are_optional() {
        let a: EventListArgs = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(a.after.is_none() && a.limit.is_none() && a.kinds.is_none());
    }
}
