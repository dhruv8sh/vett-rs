//! Canned daemon replies, for `--demo` and for the APK until pairing exists.

use serde_json::{Value, json};
use vett_mobile::{Loaded, Resource};

fn parse<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).expect("demo data matches the API")
}

pub fn load(resource: &Resource) -> Loaded {
    match resource {
        Resource::Status => Loaded::Status(Box::new(parse(json!({
            "version": "0.4.0", "pid": 4242, "started_at": "2026-12-13T06:00:00Z",
            "uptime_secs": 8130, "projects": 2, "socket": "/run/vett.sock",
            "builds_running": 1, "builds_queued": 1, "reviews_running": 1,
            "reviews_queued": 0, "reviews_drafted": 2,
        })))),
        Resource::Projects => Loaded::Projects(parse(json!([
            project("vett-rs"), project("website"),
        ]))),
        Resource::Tasks { project_id } => Loaded::Tasks(parse(Value::Array(
            [
                ("Android client", "in_progress", "high", Some(160)),
                ("Device pairing over the LAN", "planned", "urgent", None),
                ("Desktop egui client", "in_review", "normal", Some(158)),
                ("Worktree garbage collection", "done", "low", Some(140)),
                ("Flaky review test", "blocked", "normal", None),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (name, status, priority, pr))| json!({
                "id": format!("t{i}"), "project": project_id, "project_id": project_id,
                "name": name, "slug": format!("t{i}"), "kind": "dev", "owner": null,
                "branch": format!("vett/{}", name.to_lowercase().replace(' ', "-")),
                "base": "main", "worktree": format!("/home/dev/.local/share/vett/worktrees/{project_id}/t{i}"),
                "owned_paths": if i == 0 { json!(["crates/vett-mobile/**"]) } else { json!([]) },
                "status": status, "pr_number": pr, "priority": priority,
                "created_at": "2026-12-10T00:00:00Z", "updated_at": format!("2026-12-13T0{i}:12:00Z"),
            }))
            .collect(),
        ))),
        Resource::Prs { repo } => Loaded::Prs(parse(Value::Array(
            [
                (160, "Android client in egui", "success", "pending", false, "mergeable"),
                (158, "Desktop egui client", "failure", "changes_requested", false, "mergeable"),
                (157, "Layered memory spec", "pending", "none", true, "unknown"),
                (155, "Agent plugin protocol", "success", "approved", false, "conflicting"),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (number, title, ci, review, draft, mergeable))| json!({
                "repo": repo, "number": number, "title": title, "author": "dhruv",
                "state": "open", "draft": draft, "url": format!("https://github.com/{repo}/pull/{number}"),
                "head_ref": format!("vett/{number}"), "base_ref": "main",
                "labels": if i == 1 { json!(["ui", "P1"]) } else { json!([]) },
                "updated_at": format!("2026-12-13T0{i}:30:00Z"), "mergeable": mergeable,
                "ci_status": {"state": ci, "total": 9, "pending": 2,
                    "failed": if ci == "failure" { json!([{"name": "clippy", "state": "failure",
                        "detail": "error: large size difference between variants"}]) } else { json!([]) }},
                "review_status": {"status": review, "comments": 1},
                "unresolved_threads": i,
            }))
            .collect(),
        ))),
        Resource::Reviews { repo } => Loaded::Reviews(parse(json!([
            review(repo, "r1", 158, "Desktop egui client", "drafted", Some(&json!({
                "verdict": "request_changes",
                "summary": "The event loop blocks on the daemon in two places; move both onto the IO runtime. Otherwise this is close.",
                "comments": [
                    {"path": "crates/vett-gui/src/app.rs", "line": 120, "body": "This `block_on` runs on the UI thread.", "severity": "major"},
                    {"path": "crates/vett-gui/src/theme.rs", "line": 8, "body": "Unused colour.", "severity": "nit"},
                ],
            }))),
            review(repo, "r2", 155, "Agent plugin protocol", "drafted", Some(&json!({
                "verdict": "approve", "summary": "Clean protocol, good tests.", "comments": [],
            }))),
            review(repo, "r3", 160, "Android client in egui", "running", None),
            review(repo, "r4", 150, "Milestone roll", "posted", None),
        ]))),
        Resource::Builds { .. } => Loaded::Builds(parse(json!([
            build("b1", "cargo test -p vett-mobile", "running", None, "remote:hosted"),
            build("b2", "cargo clippy --all-targets", "queued", None, "local"),
            build("b3", "cargo test -p vett-daemon", "failed", Some(101), "local"),
            build("b4", "cargo build --release", "succeeded", Some(0), "remote:hosted"),
        ]))),
        Resource::Milestones { repo } => Loaded::Milestones(parse(json!([
            milestone(repo, 5, "v0.5.0", 7, 12, Some("2026-12-20T00:00:00Z"), 2),
            milestone(repo, 6, "v0.6.0", 15, 2, None, 0),
        ]))),
        Resource::Worktrees { repo } => Loaded::Worktrees(parse(json!([
            worktree(repo, "/home/dev/vett-rs", Some("main"), "main", true, false, 0, None),
            worktree(repo, "/home/dev/.local/share/vett/worktrees/vett-rs/android", Some("vett/android-client"), "task", false, true, 1, None),
            worktree(repo, "/home/dev/.local/share/vett/worktrees/vett-rs/gc", Some("vett/worktree-gc"), "task", false, false, 0, Some("removable")),
        ]))),
        Resource::Sessions => Loaded::Sessions(parse(json!([{
            "id": "s1", "task_id": "t0", "task": "t0", "project": "vett-rs",
            "state": "running", "started_at": "2026-12-13T08:01:00Z", "origin": "device:Pixel",
        }, {
            "id": "s0", "task_id": "t0", "task": "t0", "project": "vett-rs",
            "state": "finished", "started_at": "2026-12-13T07:00:00Z",
            "finished_at": "2026-12-13T07:12:00Z", "exit_code": 0, "origin": "local",
        }]))),
        Resource::Settings { project_id } => Loaded::Settings(Box::new(parse(json!({
            "scope": project_id,
            "settings": [
                setting("agent.review.model", "agent", &json!("opus"), "project", "The model reviews run with."),
                setting("agent.review.effort", "agent", &json!("high"), "global", "How hard the review agent thinks."),
                setting("notifications.review_drafted", "notifications", &json!(true), "default", "Notify when a review draft is ready."),
                setting("power.keep_awake", "power", &json!(false), "default", "Keep the machine awake while agents run."),
            ],
        })))),
    }
}

/// A canned build log, arriving in three chunks like a running build's.
pub fn log_chunk(id: &str, offset: u64) -> vett_mobile::Msg {
    const CHUNKS: [&str; 3] = [
        "   Compiling vett-api v0.4.0\n   Compiling vett-mobile v0.4.0\n",
        "   Compiling vett-mobile-app v0.4.0\n    Finished `test` profile in 41.2s\n     Running unittests src/lib.rs\n",
        "running 26 tests\ntest tests::search_filters_lists ... ok\ntest tests::a_build_log_is_followed ... ok\n\ntest result: ok. 26 passed; 0 failed\n",
    ];
    let i = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(CHUNKS.len() - 1);
    vett_mobile::Msg::LogChunk {
        id: id.to_string(),
        data: CHUNKS[i].to_string(),
        next_offset: offset + 1,
        finished: i + 1 == CHUNKS.len(),
    }
}

fn project(name: &str) -> Value {
    json!({
        "id": name, "name": name, "root": format!("/home/dev/{name}"),
        "repo": format!("dhruv/{name}"), "default_branch": "main",
        "registered_at": "2026-12-01T00:00:00Z",
    })
}

fn review(
    repo: &str,
    id: &str,
    number: u64,
    title: &str,
    state: &str,
    draft: Option<&Value>,
) -> Value {
    json!({
        "id": id, "short_id": id, "project": "vett-rs", "project_id": "vett-rs", "repo": repo,
        "number": number, "title": title, "author": "dhruv",
        "url": format!("https://github.com/{repo}/pull/{number}"), "base_ref": "main",
        "head_sha": "4f2a9c1e77d0b3", "effort": "high", "model": "opus", "state": state,
        "reason": null, "queued_at": "2026-12-13T07:10:00Z", "started_at": null,
        "finished_at": if state == "running" { Value::Null } else { json!("2026-12-13T07:24:00Z") },
        "posted_at": null, "log": "/l", "draft": draft, "cost_usd": 0.42,
    })
}

fn build(id: &str, command: &str, state: &str, exit: Option<i32>, target: &str) -> Value {
    json!({
        "id": id, "short_id": id, "project": "vett-rs", "task": null, "command": command,
        "cwd": "/home/dev/.local/share/vett/worktrees/vett-rs/android", "priority": "normal",
        "state": state, "requested_by": "agent", "queued_at": "2026-12-13T07:40:00Z",
        "started_at": null, "finished_at": null, "exit_code": exit,
        "reason": if state == "failed" { json!("test devices::store::tests failed") } else { Value::Null },
        "log": "/l", "waiting": if state == "queued" { json!("2 builds ahead") } else { Value::Null },
        "target": target, "ran_on": target,
    })
}

fn milestone(
    repo: &str,
    number: u64,
    title: &str,
    open: u64,
    closed: u64,
    due: Option<&str>,
    hi: usize,
) -> Value {
    let pct = (closed * 100).checked_div(open + closed).unwrap_or(0);
    json!({
        "repo": repo, "number": number, "title": title,
        "description": "Phone client, device pairing and the desktop egui client.",
        "state": "open", "due_on": due, "open_issues": open, "closed_issues": closed,
        "percent_complete": pct, "url": format!("https://github.com/{repo}/milestone/{number}"),
        "open_high_priority": hi,
    })
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn worktree(
    repo: &str,
    path: &str,
    branch: Option<&str>,
    kind: &str,
    dirty: bool,
    agent: bool,
    unpushed: u64,
    suggestion: Option<&str>,
) -> Value {
    json!({
        "project": repo, "path": path, "branch": branch, "head": "4f2a9c1", "detached": false,
        "kind": kind, "dirty": dirty, "missing": false,
        "agents": if agent { json!([{"pid": 1, "started": "2026-12-13T07:00:00Z", "launcher": "claude"}]) } else { json!([]) },
        "suggestion": suggestion, "unpushed": unpushed,
    })
}

fn setting(key: &str, section: &str, value: &Value, source: &str, description: &str) -> Value {
    json!({
        "key": key, "section": section, "kind": "text", "value": value, "source": source,
        "inherited": null, "inherited_source": "default", "default": null,
        "description": description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_resource_has_valid_demo_data() {
        let (id, repo) = ("vett-rs".to_string(), "dhruv/vett-rs".to_string());
        for r in [
            Resource::Status,
            Resource::Projects,
            Resource::Tasks {
                project_id: id.clone(),
            },
            Resource::Prs { repo: repo.clone() },
            Resource::Reviews { repo: repo.clone() },
            Resource::Builds {
                project_id: id.clone(),
            },
            Resource::Milestones { repo: repo.clone() },
            Resource::Worktrees { repo },
            Resource::Settings { project_id: id },
            Resource::Sessions,
        ] {
            load(&r); // panics on data the API types reject
        }
    }
}
