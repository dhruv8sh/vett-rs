//! What a paired device may ask the daemon for: a list of routes by method, checked before
//! any handler runs. Everything else is refused, so a new daemon route is never reachable
//! from a phone by accident.

use axum::http::Method;
use vett_api::routes;

use super::Scope;

/// The routes a device may use, and the least scope for each. A package answers the ones of
/// `read` within the device's [`Reach`](vett_engine::Reach): what they would change through
/// a primitive is refused there.
const REMOTE: &[(Method, &str, Scope)] = &[
    (Method::GET, routes::HEALTH, Scope::Read),
    (Method::GET, routes::MODELS, Scope::Read),
    (Method::GET, routes::UI, Scope::Read),
    (Method::GET, routes::PROJECTS, Scope::Read),
    (Method::GET, routes::FOCUS_GROUPS, Scope::Read),
    (Method::PUT, routes::FOCUS_GROUP, Scope::Write),
    (Method::DELETE, routes::FOCUS_GROUP, Scope::Write),
    (Method::GET, routes::PACKAGES, Scope::Read),
    (Method::GET, routes::PACKAGES_EVENTS, Scope::Read),
    (Method::POST, routes::PACKAGES_RENDER, Scope::Read),
    (Method::POST, routes::PACKAGES_FRAME, Scope::Read),
    (Method::POST, routes::PACKAGES_COMMAND, Scope::Read),
    (Method::POST, routes::PACKAGES_ACT, Scope::Read),
    (Method::POST, routes::PACKAGES_ACTION_RESULT, Scope::Read),
    (Method::POST, routes::PACKAGES_ACTION, Scope::Write),
];

/// The least scope that may send `method` to `path`; `None` when no device may.
pub fn needed(method: &Method, path: &str) -> Option<Scope> {
    REMOTE
        .iter()
        .find(|(m, route, _)| m == method && matches(route, path))
        .map(|(_, _, scope)| *scope)
}

/// Whether `path` is `route`, whose `{name}` parts stand for one segment.
fn matches(route: &str, path: &str) -> bool {
    let (mut route, mut path) = (route.split('/'), path.split('/'));
    loop {
        match (route.next(), path.next()) {
            (None, None) => return true,
            (Some(r), Some(p)) if r == p => {}
            (Some(r), Some(p)) if r.starts_with('{') && !p.is_empty() => {}
            _ => return false,
        }
    }
}

/// Whether a device with `scope` may send `method` to `path` with `query`.
pub fn allowed(scope: Scope, method: &Method, path: &str, query: Option<&str>) -> bool {
    // A device has no working directory on this machine: a `cwd` would let it name any path
    // here.
    let names_a_path = query.is_some_and(|q| q.split('&').any(|kv| kv.starts_with("cwd=")));
    !names_a_path && needed(method, path).is_some_and(|needed| scope.allows(needed))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// The routes no device ever reaches, with any scope or method. A new route goes here or
    /// in [`REMOTE`]: whoever adds it decides.
    const NEVER_REMOTE: &[&str] = &[
        routes::BRANCHES_PRUNE,
        routes::BUILD,
        routes::BUILDS,
        routes::BUILD_CANCEL,
        routes::BUILD_FETCH,
        routes::BUILD_LOG,
        routes::COSTS,
        routes::COSTS_SUMMARY,
        routes::DEVICE,
        routes::DEVICES,
        routes::DEVICES_ACCESS,
        routes::DEVICES_PAIRING,
        routes::EVENTS,
        routes::FORGE_CI_JOBS,
        routes::FORGE_CI_LOG,
        routes::FORGE_CI_RERUN,
        routes::FORGE_CI_RUNS,
        routes::FORGE_ISSUES,
        routes::FORGE_ISSUE_GRAPH,
        routes::FORGE_ISSUE_PLAN,
        routes::FORGE_ISSUE_SHOW,
        routes::FORGE_ITEM_ASSIGNEES,
        routes::FORGE_ITEM_BLOCKED_BY,
        routes::FORGE_ITEM_COMMENT,
        routes::FORGE_ITEM_LABELS,
        routes::FORGE_ITEM_MILESTONE,
        routes::FORGE_ITEM_PARENT,
        routes::FORGE_ITEM_STATUS,
        routes::FORGE_LABELS,
        routes::FORGE_MILESTONES,
        routes::FORGE_MILESTONE_CLOSE,
        routes::FORGE_MILESTONE_CREATE,
        routes::FORGE_MILESTONE_DELETE,
        routes::FORGE_MILESTONE_EDIT,
        routes::FORGE_MILESTONE_ITEMS,
        routes::FORGE_MILESTONE_NEXT,
        routes::FORGE_MILESTONE_NOTES,
        routes::FORGE_MILESTONE_RELEASE,
        routes::FORGE_MILESTONE_REOPEN,
        routes::FORGE_MILESTONE_ROLL,
        routes::FORGE_MILESTONE_SHOW,
        routes::FORGE_PROJECT_VIEWS,
        routes::FORGE_PROJECT_VIEW_ITEMS,
        routes::FORGE_PRS,
        routes::FORGE_PRS_STREAM,
        routes::FORGE_PR_DRAFT,
        routes::FORGE_PR_MERGE,
        routes::GITHUB_LIMITS,
        routes::IDENTITY,
        routes::ISSUES,
        routes::ISSUES_DRAFT,
        routes::JOURNAL,
        routes::NOTIFY_TEST,
        routes::PACKAGES_RELOAD,
        routes::PACKAGES_SOURCE,
        routes::PROJECT,
        routes::PROJECT_BOARD,
        routes::PROJECT_DEFAULT,
        routes::PROJECT_PROFILE,
        routes::PROJECT_SELECTION,
        routes::PROJECT_SELECTION_RESOLVE,
        routes::REVIEW,
        routes::REVIEWS,
        routes::REVIEWS_START,
        routes::REVIEW_CANCEL,
        routes::REVIEW_DRAFT,
        routes::REVIEW_GUIDE,
        routes::REVIEW_GUIDES,
        routes::REVIEW_LOG,
        routes::REVIEW_POST,
        routes::REVIEW_REQUESTS,
        routes::REVIEW_REQUESTS_STREAM,
        routes::SCRIPTS,
        routes::SCRIPTS_RELOAD,
        routes::SCRIPTS_RUN,
        routes::SETTING,
        routes::SETTINGS,
        routes::SHUTDOWN,
        routes::SHUTDOWN_IF_IDLE,
        routes::SHUTDOWN_UNLESS_AGENTS,
        routes::STATUS,
        routes::TASK,
        routes::TASKS,
        routes::TASKS_SUGGEST_BASE,
        routes::TASKS_SYNC_PRS,
        routes::TASK_ABANDON,
        routes::TASK_LAUNCHED,
        routes::TASK_LAUNCH_PLAN,
        routes::TASK_PR,
        routes::TASK_PRIORITY,
        routes::TASK_PR_DRAFT,
        routes::TASK_STATUS,
        routes::TASK_WORKFLOW_RUNS,
        routes::UPDATE_CHECK,
        routes::UPDATE_INSTALLED,
        routes::USER_DEFAULT,
        routes::WORKFLOW,
        routes::WORKFLOWS,
        routes::WORKFLOW_OPTIONS,
        routes::WORKFLOW_PROGRESS,
        routes::WORKFLOW_RUN,
        routes::WORKFLOW_SUGGESTIONS,
        routes::WORKFLOW_RUNS,
        routes::WORKTREES,
        routes::WORKTREES_DU,
        routes::WORKTREES_GC,
        routes::WORKTREES_MAP,
        routes::WORKTREES_PRUNE,
    ];

    /// The one route that needs no token: the listener lets it through before this list.
    const PAIR: &str = routes::DEVICES_PAIR;

    /// Every route `vett_api::routes` declares.
    fn every_route() -> BTreeSet<&'static str> {
        include_str!("../../../vett-api/src/routes.rs")
            .split("pub const ")
            .skip(1)
            .filter_map(|c| c.split('"').nth(1))
            .filter(|v| v.starts_with('/'))
            .collect()
    }

    #[test]
    fn every_route_is_either_remote_or_never_remote() {
        let remote: BTreeSet<&str> = REMOTE.iter().map(|(_, r, _)| *r).collect();
        let never: BTreeSet<&str> = NEVER_REMOTE.iter().copied().collect();
        let all = every_route();
        assert!(all.len() > 90, "found only {} routes", all.len());
        for route in &all {
            let lists = [
                remote.contains(route),
                never.contains(route),
                *route == PAIR,
            ];
            assert_eq!(
                lists.iter().filter(|l| **l).count(),
                1,
                "{route}: list it in REMOTE or in NEVER_REMOTE, not both"
            );
        }
        for route in remote.union(&never) {
            assert!(all.contains(route), "{route} is no route of the daemon");
        }
    }

    /// The daemon registers its routes by these constants, so none escapes the test above.
    #[test]
    fn no_route_is_registered_as_a_literal() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/routes");
        for file in std::fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            let text: String = std::fs::read_to_string(&path).unwrap();
            let packed: String = text.split_whitespace().collect();
            assert!(!packed.contains(".route(\""), "{}", path.display());
        }
    }

    #[test]
    fn a_route_is_open_only_to_its_methods_and_scopes() {
        let methods = [
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::HEAD,
        ];
        for route in every_route() {
            let path = route
                .split('/')
                .map(|s| if s.starts_with('{') { "x" } else { s });
            let path = path.collect::<Vec<_>>().join("/");
            for method in &methods {
                let listed = REMOTE.iter().find(|(m, r, _)| m == method && *r == route);
                for scope in [Scope::Read, Scope::Write, Scope::Launch] {
                    assert_eq!(
                        allowed(scope, method, &path, None),
                        listed.is_some_and(|(_, _, s)| scope.allows(*s)),
                        "{method} {route} {scope:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn paths_match_exactly() {
        let read = |path, query| allowed(Scope::Read, &Method::GET, path, query);
        assert!(read("/v1/projects", None));
        assert!(!read("/v1/projects", Some("a=1&cwd=/home/me")));
        for path in [
            "/v1/projects/",
            "/v1/projects/x",
            "/v1//projects",
            "/v1/projects/../costs",
            "/v1/%70rojects",
            "/v1/projectsx",
            "",
        ] {
            assert!(!read(path, None), "{path}");
        }
        assert_eq!(needed(&Method::PUT, "/v1/focus-groups/"), None);
        assert_eq!(needed(&Method::PUT, "/v1/focus-groups/a/b"), None);
    }

    #[test]
    fn running_an_action_or_changing_a_focus_group_needs_write() {
        for (method, path) in [
            (Method::POST, routes::PACKAGES_ACTION),
            (Method::PUT, "/v1/focus-groups/work"),
            (Method::DELETE, "/v1/focus-groups/work"),
        ] {
            assert_eq!(needed(&method, path), Some(Scope::Write), "{path}");
            assert!(!allowed(Scope::Read, &method, path, None), "{path}");
        }
    }
}
