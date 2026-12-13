//! What a paired device may ask the daemon for: an allowlist by method and
//! path, checked before any handler runs. Everything else is refused, so a
//! new daemon route is never reachable from a phone by accident.

use axum::http::Method;

use super::Scope;

/// Path prefixes a device may read.
const READABLE: &[&str] = &[
    "/v1/health",
    "/v1/status",
    "/v1/projects",
    "/v1/tasks",
    "/v1/forge/prs",
    "/v1/forge/milestones",
    "/v1/reviews",
    "/v1/builds",
    "/v1/worktrees",
    "/v1/settings",
    "/v1/events",
];

/// Whether a device with `scope` may send `method` to `path` with `query`.
pub fn allowed(scope: Scope, method: &Method, path: &str, query: Option<&str>) -> bool {
    // A device has no working directory on this machine: a `cwd` would let
    // it name any path here.
    if query.is_some_and(|q| q.split('&').any(|kv| kv.starts_with("cwd="))) {
        return false;
    }
    if path.contains("..") || path.contains("//") {
        return false;
    }
    let under = |prefix: &str| {
        path == prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    if *method == Method::GET {
        return READABLE.iter().any(|p| under(p));
    }
    if scope != Scope::Write {
        return false;
    }
    // `/v1/<kind>/<one segment>/<action>`: nothing that starts processes
    // (submitting a build runs any command, so rerunning is desktop-only).
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["v1", "reviews", id, "post" | "cancel"] | ["v1", "builds", id, "cancel"]) => {
            !id.is_empty()
        }
        ("PUT", ["v1", "tasks", id, "priority" | "status"]) => !id.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_is_limited_to_what_the_app_shows() {
        assert!(allowed(Scope::Read, &Method::GET, "/v1/status", None));
        assert!(allowed(
            Scope::Read,
            &Method::GET,
            "/v1/builds/b1/log",
            Some("offset=0")
        ));
        assert!(allowed(
            Scope::Read,
            &Method::GET,
            "/v1/worktrees/map",
            Some("scope=current&projects=a")
        ));
        assert!(!allowed(Scope::Read, &Method::GET, "/v1/costs", None));
        assert!(!allowed(Scope::Read, &Method::GET, "/v1/statusx", None));
        assert!(!allowed(
            Scope::Read,
            &Method::GET,
            "/v1/tasks",
            Some("cwd=/home/me")
        ));
        assert!(!allowed(
            Scope::Read,
            &Method::GET,
            "/v1/tasks/../costs",
            None
        ));
    }

    #[test]
    fn read_scope_cannot_act() {
        assert!(!allowed(
            Scope::Read,
            &Method::POST,
            "/v1/reviews/r1/post",
            None
        ));
        assert!(!allowed(
            Scope::Read,
            &Method::PUT,
            "/v1/tasks/t1/priority",
            None
        ));
    }

    #[test]
    fn write_scope_gets_the_listed_actions_only() {
        assert!(allowed(
            Scope::Write,
            &Method::POST,
            "/v1/reviews/r1/post",
            None
        ));
        assert!(allowed(
            Scope::Write,
            &Method::POST,
            "/v1/reviews/r1/cancel",
            None
        ));
        assert!(allowed(
            Scope::Write,
            &Method::POST,
            "/v1/builds/b1/cancel",
            None
        ));
        assert!(allowed(
            Scope::Write,
            &Method::PUT,
            "/v1/tasks/t1/status",
            None
        ));
        assert!(
            !allowed(Scope::Write, &Method::POST, "/v1/builds", None),
            "would run any command"
        );
        assert!(!allowed(Scope::Write, &Method::POST, "/v1/shutdown", None));
        assert!(!allowed(
            Scope::Write,
            &Method::DELETE,
            "/v1/reviews/r1",
            None
        ));
        assert!(!allowed(
            Scope::Write,
            &Method::POST,
            "/v1/devices/pairing",
            None
        ));
    }
}
