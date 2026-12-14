use serde_json::json;

use super::*;

fn project(id: &str) -> ProjectDto {
    serde_json::from_value(json!({
        "id": id, "name": id, "root": "/r", "repo": format!("o/{id}"),
        "default_branch": "main", "registered_at": "t",
    }))
    .unwrap()
}

fn task(name: &str, project_id: &str, priority: &str, updated_at: &str) -> TaskDto {
    serde_json::from_value(json!({
        "id": name, "project": project_id, "project_id": project_id, "name": name,
        "slug": name, "kind": "dev", "owner": null, "branch": "b", "base": "main",
        "worktree": "/w", "owned_paths": [], "status": "in_progress", "priority": priority,
        "created_at": "t", "updated_at": updated_at,
    }))
    .unwrap()
}

fn pr(repo: &str, number: u64, updated_at: &str, ci: Option<&str>, draft: bool) -> PullRequestDto {
    serde_json::from_value(json!({
        "repo": repo, "number": number, "title": format!("pr {number}"), "author": "me",
        "state": "open", "draft": draft, "url": "u", "head_ref": "h",
        "updated_at": updated_at,
        "ci_status": ci.map(|state| json!({"state": state, "total": 1})),
    }))
    .unwrap()
}

fn review(id: &str, repo: &str, state: &str, queued_at: &str) -> ReviewDto {
    serde_json::from_value(json!({
        "id": id, "short_id": id, "project": "p", "project_id": "p", "repo": repo,
        "number": 1, "title": "t", "author": "a", "url": "u", "base_ref": "main",
        "head_sha": "abc", "effort": "high", "state": state, "reason": null,
        "queued_at": queued_at, "started_at": null, "finished_at": null, "posted_at": null,
        "log": "/l", "draft": null,
    }))
    .unwrap()
}

fn build(id: &str, state: &str, queued_at: &str) -> BuildDto {
    serde_json::from_value(json!({
        "id": id, "short_id": id, "project": "a", "task": null, "command": "cargo test",
        "cwd": "/w", "priority": "normal", "state": state, "requested_by": "me",
        "queued_at": queued_at, "started_at": null, "finished_at": null, "exit_code": null,
        "reason": null, "log": "/l", "waiting": null,
    }))
    .unwrap()
}

fn loaded_projects(d: &mut Dashboard, ids: &[&str]) -> Vec<Effect> {
    d.update(Msg::Loaded(Loaded::Projects(
        ids.iter().map(|i| project(i)).collect(),
    )))
}

#[test]
fn connecting_then_connected_fetches_status_and_projects() {
    let mut d = Dashboard::default();
    assert_eq!(d.connection(), &Connection::Connecting);
    assert_eq!(
        d.update(Msg::Connected),
        [
            Effect::Fetch(Resource::Status),
            Effect::Fetch(Resource::Projects)
        ]
    );
    assert_eq!(d.connection(), &Connection::Connected);
}

#[test]
fn first_project_is_selected_and_all_its_views_fetched() {
    let mut d = Dashboard::default();
    let fx = loaded_projects(&mut d, &["a", "b"]);
    assert_eq!(d.selected().map(|p| p.id.as_str()), Some("a"));
    assert_eq!(fx.len(), 8);
    assert!(fx.contains(&Effect::Fetch(Resource::Tasks {
        project_id: "a".into()
    })));
    assert!(fx.contains(&Effect::Fetch(Resource::Reviews { repo: "o/a".into() })));
}

#[test]
fn selection_survives_a_refresh_and_falls_back_when_removed() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a", "b"]);
    d.update(Msg::SelectProject("b".into()));
    loaded_projects(&mut d, &["a", "b"]);
    assert_eq!(d.selected().map(|p| p.id.as_str()), Some("b"));
    loaded_projects(&mut d, &["a"]);
    assert_eq!(d.selected().map(|p| p.id.as_str()), Some("a"));
}

#[test]
fn selecting_unknown_or_same_project_does_nothing() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    assert_eq!(d.update(Msg::SelectProject("zz".into())), []);
    assert_eq!(d.update(Msg::SelectProject("a".into())), []);
}

#[test]
fn tasks_are_filtered_and_sorted_by_priority_then_recency() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a", "b"]);
    d.update(Msg::Loaded(Loaded::Tasks(vec![
        task("old-normal", "a", "normal", "1"),
        task("new-normal", "a", "normal", "2"),
        task("urgent", "a", "urgent", "0"),
        task("weird", "a", "someday", "9"),
        task("other", "b", "urgent", "9"),
    ])));
    let names: Vec<&str> = d.tasks().iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["urgent", "new-normal", "old-normal", "weird"]);
}

#[test]
fn prs_needing_attention_come_first_and_drafts_last() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    d.update(Msg::Loaded(Loaded::Prs(vec![
        pr("o/a", 1, "9", Some("success"), false),
        pr("o/a", 2, "1", Some("failure"), false),
        pr("o/a", 3, "9", None, true),
        pr("o/a", 4, "5", None, false),
        pr("o/other", 5, "9", Some("failure"), false),
    ])));
    let numbers: Vec<u64> = d.prs().iter().map(|p| p.number).collect();
    assert_eq!(numbers, [2, 1, 4, 3]);
}

#[test]
fn drafted_reviews_come_first() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    d.update(Msg::Loaded(Loaded::Reviews(vec![
        review("posted", "o/a", "posted", "9"),
        review("queued", "o/a", "queued", "8"),
        review("drafted", "o/a", "drafted", "1"),
        review("running", "o/a", "running", "2"),
        review("elsewhere", "o/x", "drafted", "9"),
    ])));
    let ids: Vec<&str> = d.reviews().iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["drafted", "running", "queued", "posted"]);
}

#[test]
fn summary_counts_what_needs_the_user() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    d.update(Msg::Loaded(Loaded::Reviews(vec![
        review("d", "o/a", "drafted", "1"),
        review("r", "o/a", "running", "1"),
    ])));
    d.update(Msg::Loaded(Loaded::Prs(vec![
        pr("o/a", 1, "1", Some("failure"), false),
        pr("o/a", 2, "1", Some("success"), false),
    ])));
    d.update(Msg::Loaded(Loaded::Builds(vec![
        build("b1", "running", "1"),
        build("b2", "failed", "1"),
        build("b3", "succeeded", "1"),
    ])));
    d.update(Msg::Loaded(Loaded::Tasks(vec![task(
        "t", "a", "normal", "1",
    )])));
    assert_eq!(
        d.summary(),
        Summary {
            drafted_reviews: 1,
            running_reviews: 1,
            prs_needing_attention: 1,
            open_prs: 2,
            running_builds: 1,
            failed_builds: 1,
            active_tasks: 1,
        }
    );
    let ids: Vec<&str> = d.builds().iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids[0], "b1");
}

#[test]
fn back_pops_screens_then_returns_to_the_dashboard_then_exits() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    d.update(Msg::Show(View::Prs));
    d.update(Msg::Open(Screen::Task { id: "t".into() }));
    d.update(Msg::Open(Screen::Pr {
        repo: "o/a".into(),
        number: 1,
    }));
    assert_eq!(d.update(Msg::Back), []);
    assert_eq!(d.screen(), Some(&Screen::Task { id: "t".into() }));
    assert_eq!(d.update(Msg::Back), []);
    assert_eq!((d.screen(), d.view()), (None, View::Prs));
    assert_eq!(d.update(Msg::Back), []);
    assert_eq!(d.view(), View::Dashboard);
    assert_eq!(d.update(Msg::Back), [Effect::Exit]);
}

#[test]
fn switching_view_or_project_closes_detail_screens() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a", "b"]);
    d.update(Msg::Open(Screen::Task { id: "t".into() }));
    d.update(Msg::Show(View::Builds));
    assert_eq!(d.screen(), None);
    d.update(Msg::Open(Screen::Task { id: "t".into() }));
    d.update(Msg::SelectProject("b".into()));
    assert_eq!(d.screen(), None);
}

#[test]
fn opening_the_same_screen_twice_needs_one_back() {
    let mut d = Dashboard::default();
    let s = Screen::Review { id: "r".into() };
    d.update(Msg::Open(s.clone()));
    d.update(Msg::Open(s));
    d.update(Msg::Back);
    assert_eq!(d.screen(), None);
}

#[test]
fn refresh_refetches_only_when_connected() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    assert_eq!(d.update(Msg::Refresh), []);
    d.update(Msg::Connected);
    assert_eq!(d.update(Msg::Refresh).len(), 9);
}

#[test]
fn reconnect_backs_off_and_resets_on_success() {
    let mut d = Dashboard::default();
    let delay = |fx: Vec<Effect>| match fx.as_slice() {
        [Effect::Reconnect { delay_ms }] => *delay_ms,
        other => panic!("{other:?}"),
    };
    assert_eq!(delay(d.update(Msg::Disconnected("x".into()))), 1_000);
    assert_eq!(d.update(Msg::Disconnected("y".into())), []);
    d.update(Msg::Connecting);
    assert_eq!(delay(d.update(Msg::Disconnected("x".into()))), 2_000);
    d.update(Msg::Connected);
    assert_eq!(delay(d.update(Msg::Disconnected("x".into()))), 1_000);
}

#[test]
fn reconnect_delay_is_capped() {
    assert_eq!(reconnect_delay_ms(0), 1_000);
    assert_eq!(reconnect_delay_ms(4), 16_000);
    assert_eq!(reconnect_delay_ms(5), 30_000);
    assert_eq!(reconnect_delay_ms(u32::MAX), 30_000);
}

#[test]
fn refresh_while_offline_reconnects_now() {
    let mut d = Dashboard::default();
    d.update(Msg::Disconnected("x".into()));
    assert_eq!(d.update(Msg::Refresh), [Effect::Reconnect { delay_ms: 0 }]);
}

#[test]
fn offline_keeps_the_last_data() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    d.update(Msg::Disconnected("timed out".into()));
    assert_eq!(d.connection(), &Connection::Offline("timed out".into()));
    assert_eq!(d.projects().len(), 1);
}

#[test]
fn search_filters_lists_but_not_the_dashboard_counts() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    d.update(Msg::Loaded(Loaded::Tasks(vec![
        task("Android client", "a", "normal", "1"),
        task("Pairing", "a", "normal", "2"),
    ])));
    d.update(Msg::Search("ANDROID".into()));
    let names: Vec<&str> = d.tasks().iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Android client"]);
    assert_eq!(d.summary().active_tasks, 2);
    d.update(Msg::Show(View::Prs));
    assert_eq!(d.search(), "", "changing view clears the search");
}

#[test]
fn an_action_runs_only_when_confirmed() {
    let mut d = Dashboard::default();
    let cancel = Action::CancelBuild { id: "b".into() };
    assert_eq!(d.update(Msg::Ask(cancel.clone())), []);
    assert_eq!(d.confirm(), Some(&cancel));
    assert_eq!(d.update(Msg::Confirm(false)), []);
    assert_eq!(d.confirm(), None);
    d.update(Msg::Ask(cancel.clone()));
    assert_eq!(d.update(Msg::Confirm(true)), [Effect::Act(cancel)]);
}

#[test]
fn back_closes_the_confirmation_first() {
    let mut d = Dashboard::default();
    d.update(Msg::Open(Screen::Build { id: "b".into() }));
    d.update(Msg::Ask(Action::RerunBuild { id: "b".into() }));
    d.update(Msg::Back);
    assert_eq!(d.confirm(), None);
    assert_eq!(d.screen(), Some(&Screen::Build { id: "b".into() }));
}

#[test]
fn a_done_action_toasts_and_refreshes_a_failed_one_only_toasts() {
    let mut d = Dashboard::default();
    loaded_projects(&mut d, &["a"]);
    d.update(Msg::Connected);
    assert_ne!(d.update(Msg::Done(Ok("posted".into()))), []);
    assert_eq!(
        d.toast(),
        Some(&Toast {
            text: "posted".into(),
            ok: true,
            open: None,
        })
    );
    assert_eq!(d.update(Msg::Done(Err("conflict".into()))), []);
    assert!(!d.toast().unwrap().ok);
    d.update(Msg::DismissToast);
    assert_eq!(d.toast(), None);
}

#[test]
fn a_build_log_is_followed_until_finished() {
    let mut d = Dashboard::default();
    let fx = d.update(Msg::Open(Screen::BuildLog { id: "b".into() }));
    assert_eq!(
        fx,
        [Effect::FetchBuildLog {
            id: "b".into(),
            source: LogSource::Build,
            offset: 0,
            delay_ms: 0
        }]
    );
    let fx = d.update(Msg::LogChunk {
        id: "b".into(),
        data: "one\n".into(),
        next_offset: 4,
        finished: false,
    });
    assert_eq!(
        fx,
        [Effect::FetchBuildLog {
            id: "b".into(),
            source: LogSource::Build,
            offset: 4,
            delay_ms: LOG_POLL_MS
        }]
    );
    let fx = d.update(Msg::LogChunk {
        id: "b".into(),
        data: "two\n".into(),
        next_offset: 8,
        finished: true,
    });
    assert_eq!(fx, []);
    assert_eq!(d.log().unwrap().text, "one\ntwo\n");
    d.update(Msg::Back);
    assert_eq!(d.log(), None);
    // A chunk arriving after the log closed is dropped and stops the polling.
    let fx = d.update(Msg::LogChunk {
        id: "b".into(),
        data: "x".into(),
        next_offset: 9,
        finished: false,
    });
    assert_eq!(fx, []);
}

#[test]
fn a_long_log_keeps_its_end() {
    let mut d = Dashboard::default();
    d.update(Msg::Open(Screen::BuildLog { id: "b".into() }));
    let big = "é".repeat(LOG_KEEP_BYTES); // 2 bytes each: forces a cut
    d.update(Msg::LogChunk {
        id: "b".into(),
        data: big,
        next_offset: 1,
        finished: false,
    });
    d.update(Msg::LogChunk {
        id: "b".into(),
        data: "END".into(),
        next_offset: 2,
        finished: true,
    });
    let text = &d.log().unwrap().text;
    assert!(text.len() <= LOG_KEEP_BYTES + 1);
    assert!(text.ends_with("END"));
}

#[test]
fn a_session_log_is_followed_from_the_session_route() {
    let mut d = Dashboard::default();
    let fx = d.update(Msg::Open(Screen::SessionLog { id: "s1".into() }));
    assert_eq!(
        fx,
        [Effect::FetchBuildLog {
            id: "s1".into(),
            source: LogSource::Session,
            offset: 0,
            delay_ms: 0
        }]
    );
    let fx = d.update(Msg::LogChunk {
        id: "s1".into(),
        data: "thinking\n".into(),
        next_offset: 9,
        finished: false,
    });
    assert_eq!(
        fx,
        [Effect::FetchBuildLog {
            id: "s1".into(),
            source: LogSource::Session,
            offset: 9,
            delay_ms: LOG_POLL_MS
        }]
    );
    d.update(Msg::Back);
    assert_eq!(d.log(), None);
}

#[test]
fn starting_work_on_the_computer_is_confirmed_first() {
    let mut d = Dashboard::default();
    let launch = Action::LaunchAgent {
        task_id: "t1".into(),
        prompt: "fix it".into(),
        background: true,
    };
    assert_eq!(d.update(Msg::Ask(launch.clone())), []);
    assert!(launch.question().contains("background"));
    assert!(!launch.destructive());
    assert_eq!(d.update(Msg::Confirm(true)), [Effect::Act(launch)]);
    let review = Action::StartReview {
        repo: "acme/widget".into(),
        number: 7,
    };
    assert!(review.question().contains("#7"));
}

#[test]
fn a_notification_shows_and_opens_its_subject() {
    let mut d = Dashboard::default();
    d.update(Msg::Notified(inbox::PhoneNotification {
        seq: 3,
        title: "review drafted — o/a#7".into(),
        body: "approve · 2 comments".into(),
        open: Some(Screen::Review { id: "r1".into() }),
    }));
    let toast = d.toast().unwrap();
    assert_eq!(toast.text, "review drafted — o/a#7 · approve · 2 comments");
    assert_eq!(toast.open, Some(Screen::Review { id: "r1".into() }));
}

#[test]
fn a_launched_agent_returns_to_its_task_and_a_failed_one_stays() {
    let mut d = Dashboard::default();
    d.update(Msg::Open(Screen::Task { id: "t1".into() }));
    d.update(Msg::Open(Screen::Launch {
        task_id: "t1".into(),
    }));
    d.update(Msg::Done(Err("no display".into())));
    assert_eq!(
        d.screen(),
        Some(&Screen::Launch {
            task_id: "t1".into()
        })
    );
    d.update(Msg::Done(Ok("started".into())));
    assert_eq!(d.screen(), Some(&Screen::Task { id: "t1".into() }));
}
