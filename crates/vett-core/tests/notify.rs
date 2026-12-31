//! Notification content, burst coalescing (driven by a fake clock) and the seen-set rules.

use std::collections::BTreeSet;

use jiff::SignedDuration;
use serde_json::json;
use vett_core::Timestamp;
use vett_core::event::{Event, EventKind};
use vett_core::notify::{
    self, Notification, Throttle, Urgency, new_requests, notification_for, summary,
};

fn at(secs: i64) -> Timestamp {
    "2026-11-28T10:00:00Z"
        .parse::<Timestamp>()
        .unwrap()
        .checked_add(SignedDuration::from_secs(secs))
        .unwrap()
}

fn event(kind: EventKind, payload: serde_json::Value) -> Event {
    Event {
        seq: 1,
        at: at(0),
        kind,
        project: None,
        payload,
    }
}

fn drafted(n: u64) -> Notification {
    notification_for(&event(
        EventKind::ReviewDrafted,
        json!({"repo": "acme/widget", "number": n, "verdict": "approve", "comments": 0,
               "pr_url": format!("https://github.com/acme/widget/pull/{n}")}),
    ))
    .unwrap()
}

#[test]
fn a_drafted_review_names_the_pr_verdict_and_comments_and_opens_the_pr() {
    let n = notification_for(&event(
        EventKind::ReviewDrafted,
        json!({"repo": "IABTechLab/trusted-server", "number": 1613, "verdict": "request_changes",
               "comments": 3, "pr_url": "https://github.com/IABTechLab/trusted-server/pull/1613"}),
    ))
    .unwrap();
    assert_eq!(
        n.title,
        "vett: review drafted — IABTechLab/trusted-server#1613"
    );
    assert_eq!(n.body, "request changes · 3 comments");
    assert_eq!(
        n.action_url.as_deref(),
        Some("https://github.com/IABTechLab/trusted-server/pull/1613")
    );
    assert_eq!(n.tag, "review.drafted");
}

#[test]
fn other_events_have_their_own_text_and_unrelated_ones_none() {
    let failed = notification_for(&event(
        EventKind::BuildFailed,
        json!({"command": "cargo test", "exit_code": 101, "reason": null}),
    ))
    .unwrap();
    assert_eq!(failed.title, "vett: build failed — cargo test");
    assert_eq!(failed.body, "exited with status 101");
    let pr = notification_for(&event(
        EventKind::PrCreated,
        json!({"repo": "acme/widget", "number": 7, "title": "Fix it", "url": "https://github.com/acme/widget/pull/7"}),
    ))
    .unwrap();
    assert_eq!(pr.title, "vett: pull request opened — acme/widget#7");
    let merged = notification_for(&event(
        EventKind::PrMerged,
        json!({"repo": "acme/widget", "number": 7, "method": "squash", "task_slug": "fix-login"}),
    ))
    .unwrap();
    assert_eq!(merged.title, "vett: pull request merged — acme/widget#7");
    assert_eq!(merged.body, "merged with squash · task fix-login is done");
    assert_eq!(
        merged.action_url.as_deref(),
        Some("https://github.com/acme/widget/pull/7")
    );
    assert_eq!(
        notify::toggles(EventKind::PrMerged),
        ["notifications.merged"]
    );
    let posted = notification_for(&event(
        EventKind::ReviewPosted,
        json!({"repo": "acme/widget", "number": 7, "verdict": "request_changes", "comments": 2,
               "url": "https://github.com/acme/widget/pull/7#pullrequestreview-1"}),
    ))
    .unwrap();
    assert_eq!(posted.title, "vett: review posted — acme/widget#7");
    assert_eq!(posted.body, "request changes · 2 comments sent");
    assert_eq!(
        posted.action_url.as_deref(),
        Some("https://github.com/acme/widget/pull/7#pullrequestreview-1")
    );
    assert_eq!(
        notify::toggles(EventKind::ReviewPosted),
        ["notifications.posted"]
    );
    let requested = notification_for(&event(
        EventKind::ReviewRequested,
        json!({"repo": "acme/widget", "number": 9, "title": "Add x", "author": "ana", "url": "javascript:alert(1)"}),
    ))
    .unwrap();
    assert_eq!(requested.body, "Add x (by ana)");
    // Only web URLs are ever opened.
    assert_eq!(requested.action_url, None);
    let cap = notification_for(&event(
        EventKind::CostCap,
        json!({"level": "reached", "cap": "5.00", "spent": "5.10", "scope": "all projects"}),
    ))
    .unwrap();
    assert_eq!(cap.urgency, Urgency::Critical);
    assert!(cap.title.contains("$5.00 reached"), "{}", cap.title);
    let workflow = notification_for(&event(
        EventKind::WorkflowRunSettled,
        json!({"task": "fix-login", "state": "waiting", "says": "Push the branch?"}),
    ))
    .unwrap();
    assert_eq!(workflow.title, "vett: workflow waits for you — fix-login");
    assert_eq!(workflow.body, "Push the branch?");
    assert!(notification_for(&event(EventKind::TaskCreated, json!({}))).is_none());
    assert_eq!(notify::toggles(EventKind::TaskCreated), [] as [&str; 0]);
    assert_eq!(
        notify::toggles(EventKind::BuildSucceeded),
        [
            "notifications.build_finished",
            "notifications.build_success"
        ]
    );
}

#[test]
fn up_to_three_in_ten_seconds_go_out_at_once() {
    let mut t = Throttle::default();
    for i in 0..3 {
        assert_eq!(t.push(at(i), drafted(1)).len(), 1);
    }
    assert_eq!(t.due(), None);
    // After the window, three more go out at once again.
    for i in 0..3 {
        assert_eq!(t.push(at(20 + i), drafted(1)).len(), 1);
    }
}

#[test]
fn a_burst_is_coalesced_into_one_summary_when_the_window_ends() {
    let mut t = Throttle::default();
    let mut sent = Vec::new();
    for i in 0..5 {
        sent.extend(t.push(at(i), drafted(10 + u64::try_from(i).unwrap())));
    }
    assert_eq!(sent.len(), 3);
    // The 4th arrived at 3 s: held until 13 s.
    assert_eq!(t.due(), Some(at(13)));
    assert_eq!(t.flush(at(12)), []);
    let out = t.flush(at(13));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].title, "vett: 2 reviews drafted");
    assert_eq!(t.due(), None);

    // "5 reviews drafted": everything after the first three of a burst.
    let mut t = Throttle::default();
    for i in 0..8 {
        t.push(at(i), drafted(1));
    }
    assert_eq!(t.flush(at(30))[0].title, "vett: 5 reviews drafted");
}

#[test]
fn a_single_held_notification_goes_out_as_itself_and_mixed_ones_are_counted() {
    let mut t = Throttle::default();
    for i in 0..4 {
        t.push(at(i), drafted(1));
    }
    assert_eq!(t.flush(at(20)), vec![drafted(1)]);

    let failed = notification_for(&event(
        EventKind::ReviewFailed,
        json!({"repo": "acme/widget", "number": 2, "reason": "boom"}),
    ))
    .unwrap();
    let s = summary(&[drafted(1), failed.clone(), drafted(3)]);
    assert_eq!(s.title, "vett: 3 notifications");
    assert_eq!(s.body, "2 reviews drafted, 1 review failed");
    assert_eq!(s.action_url, None);
}

#[test]
fn the_first_poll_only_seeds_and_later_ones_report_what_is_new() {
    let current: BTreeSet<String> =
        ["acme/widget#7".to_string(), "acme/widget#8".to_string()].into();
    assert_eq!(new_requests(None, &current), [] as [String; 0]);
    let seen: BTreeSet<String> = ["acme/widget#7".to_string()].into();
    assert_eq!(new_requests(Some(&seen), &current), vec!["acme/widget#8"]);
    assert_eq!(new_requests(Some(&current), &current), [] as [String; 0]);
}

#[test]
fn update_events_notify_under_their_toggle() {
    let available = notification_for(&event(
        EventKind::UpdateAvailable,
        json!({"current": "0.4.0", "latest": "0.4.1", "notes_url": "https://github.com/dhruv8sh/vett-rs/releases/tag/v0.4.1", "auto": "notify"}),
    ))
    .unwrap();
    assert_eq!(available.title, "vett: version 0.4.1 is available");
    assert_eq!(
        available.body,
        "vett 0.4.0 is running; update with `vett update`"
    );
    assert_eq!(
        available.action_url.as_deref(),
        Some("https://github.com/dhruv8sh/vett-rs/releases/tag/v0.4.1")
    );
    let updated = notification_for(&event(
        EventKind::Updated,
        json!({"from": "0.4.0", "to": "0.4.1", "rolled_back": false}),
    ))
    .unwrap();
    assert_eq!(updated.title, "vett: updated to 0.4.1");
    for kind in [EventKind::UpdateAvailable, EventKind::Updated] {
        assert_eq!(notify::toggles(kind), ["notifications.update"]);
    }
}
