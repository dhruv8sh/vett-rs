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
    "/v1/sessions",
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
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let needed = match (method.as_str(), parts.as_slice()) {
        // `/v1/<kind>/<one segment>/<action>`: changes that start no process.
        ("POST", ["v1", "reviews", id, "post" | "cancel"] | ["v1", "builds", id, "cancel"])
        | ("PUT", ["v1", "tasks", id, "priority" | "status"]) => {
            (!id.is_empty()).then_some(Scope::Write)
        }
        // Starting work: a review agent, or a Claude Code session. Submitting a
        // build runs any command, so builds stay desktop-only.
        ("POST", ["v1", "reviews", "start"]) => Some(Scope::Launch),
        ("POST", ["v1", "tasks", id, "launch"]) => (!id.is_empty()).then_some(Scope::Launch),
        _ => None,
    };
    needed.is_some_and(|needed| scope.allows(needed))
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
    fn only_launch_scope_starts_work() {
        for path in ["/v1/reviews/start", "/v1/tasks/t1/launch"] {
            assert!(allowed(Scope::Launch, &Method::POST, path, None), "{path}");
            assert!(!allowed(Scope::Write, &Method::POST, path, None), "{path}");
            assert!(!allowed(Scope::Read, &Method::POST, path, None), "{path}");
        }
        assert!(!allowed(
            Scope::Launch,
            &Method::POST,
            "/v1/tasks//launch",
            None
        ));
        assert!(!allowed(Scope::Launch, &Method::POST, "/v1/builds", None));
        assert!(allowed(
            Scope::Launch,
            &Method::POST,
            "/v1/reviews/r1/post",
            None
        ));
        assert!(allowed(Scope::Read, &Method::GET, "/v1/sessions", None));
        assert!(allowed(
            Scope::Read,
            &Method::GET,
            "/v1/sessions/s1/log",
            Some("offset=0")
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
