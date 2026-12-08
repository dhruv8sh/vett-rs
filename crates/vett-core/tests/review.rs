use vett_core::error::CoreError;
use vett_core::review::{DraftComment, Effort, ReviewDraft, ReviewState, Severity, Side, Verdict};
use vett_testkit::builders::{review_run, ts};

fn draft() -> ReviewDraft {
    ReviewDraft {
        verdict: Verdict::Approve,
        summary: "Looks fine.".into(),
        comments: vec![DraftComment {
            path: "src/lib.rs".into(),
            line: 3,
            side: Side::Right,
            body: "nit: rename".into(),
            severity: Severity::Nit,
            included: true,
        }],
    }
}

#[test]
fn names_round_trip() {
    for e in Effort::ALL {
        assert_eq!(e.as_str().parse::<Effort>().unwrap(), *e);
        assert_eq!(serde_json::to_string(e).unwrap(), format!("\"{e}\""));
    }
    assert_eq!(
        Effort::ALL.iter().map(|e| e.as_str()).collect::<Vec<_>>(),
        ["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        Effort::ALL.iter().map(|e| e.as_str()).collect::<Vec<_>>(),
        vett_core::settings::EFFORTS
    );
    let err = "huge".parse::<Effort>().unwrap_err();
    assert!(
        err.to_string().contains("low, medium, high, xhigh"),
        "{err}"
    );
    assert_eq!(Effort::default(), Effort::Medium);

    for v in Verdict::ALL {
        assert_eq!(Verdict::parse(v.as_str()), Some(*v));
        assert_eq!(serde_json::to_string(v).unwrap(), format!("\"{v}\""));
    }
    assert_eq!(Verdict::RequestChanges.as_str(), "request_changes");
    assert_eq!(Verdict::RequestChanges.github_event(), "REQUEST_CHANGES");
    assert_eq!(Verdict::Approve.github_event(), "APPROVE");
    assert_eq!(Verdict::Comment.github_event(), "COMMENT");
    assert_eq!(Side::Left.github(), "LEFT");
    assert_eq!(Severity::parse("blocker"), Some(Severity::Blocker));
    for s in ReviewState::ALL {
        assert_eq!(ReviewState::parse(s.as_str()), Some(*s));
        assert_eq!(serde_json::to_string(s).unwrap(), format!("\"{s}\""));
    }
}

#[test]
fn comments_default_to_included_on_the_right() {
    let parsed: ReviewDraft = serde_json::from_str(
        r#"{"verdict":"approve","summary":"s","comments":[
            {"path":"a.rs","line":1,"body":"b","severity":"minor"}]}"#,
    )
    .unwrap();
    assert!(parsed.comments[0].included);
    assert_eq!(parsed.comments[0].side, Side::Right);
}

#[test]
fn drafts_are_validated() {
    assert!(draft().validate().is_ok());
    let mut bad = draft();
    bad.comments[0].line = 0;
    assert!(matches!(bad.validate(), Err(CoreError::Invalid { .. })));
    let mut bad = draft();
    bad.comments[0].path = " ".into();
    assert!(bad.validate().is_err());
    let mut bad = draft();
    bad.comments[0].body = String::new();
    assert!(bad.validate().is_err());
}

#[test]
fn a_comment_verdict_is_refused() {
    let mut bad = draft();
    bad.verdict = Verdict::Comment;
    let CoreError::Invalid { message, .. } = bad.validate().unwrap_err() else {
        panic!("expected Invalid");
    };
    assert_eq!(
        message,
        "a review must approve or request changes; the comment verdict is not allowed"
    );
    // Both allowed verdicts validate; the legacy variant still deserializes.
    for v in [Verdict::Approve, Verdict::RequestChanges] {
        let mut ok = draft();
        ok.verdict = v;
        assert!(ok.validate().is_ok());
    }
    let old: ReviewDraft = serde_json::from_str(r#"{"verdict":"comment","summary":"s"}"#).unwrap();
    assert_eq!(old.verdict, Verdict::Comment);
}

#[test]
fn drafts_with_hidden_characters_are_refused() {
    let mut ok = draft();
    ok.summary = "two\nlines\twith a tab, é, ß, 日本語, 😀 and ∑".into();
    assert!(ok.validate().is_ok());
    // One presentation selector belongs to the emoji or keycap before it.
    ok.summary =
        "♻\u{fe0f} refactor, ⚠\u{fe0f}, ❤\u{fe0e}, 1\u{fe0f}\u{20e3} and #\u{fe0f}\u{20e3}".into();
    assert!(ok.validate().is_ok());
    for bad_text in [
        "see https://evil.example\rNit: rename",
        "\u{1b}[1A\u{1b}[2Kcover",
        "a\u{7}b",
        "a\u{9b}b",
        "a\u{202e}b",
        "a\u{7f}b",
        "a\u{61c}b",
        "tag\u{e0041}\u{e0042}",
        "a\u{ad}b",
        "a\u{180e}b",
        "a\u{fff9}b",
        "a\u{fe0f}b",
        "\u{fe0f}b",
        "a \u{fe0f}b",
        "♻\u{fe0f}\u{fe0f}",
        "♻\u{fe0f}\u{fe0e}",
        "♻\u{fe01}",
        "1\u{fe0f}",
        "♻\u{200b}\u{fe0f}",
        "a\u{e0100}b",
        "a\u{2066}b",
        "a\u{600}b",
        "a\u{1d173}b",
    ] {
        let mut bad = draft();
        bad.summary = bad_text.into();
        let Err(CoreError::Invalid { message, .. }) = bad.validate() else {
            panic!("summary {bad_text:?} accepted");
        };
        assert!(message.contains("summary"), "{message}");
        let mut bad = draft();
        bad.comments[0].body = bad_text.into();
        assert!(bad.validate().is_err(), "body {bad_text:?} accepted");
        let mut bad = draft();
        bad.comments[0].path = format!("src/{bad_text}");
        assert!(bad.validate().is_err(), "path {bad_text:?} accepted");
    }
}

#[test]
fn terminal_states() {
    use ReviewState::{Cancelled, Drafted, Failed, Posted, Queued, Running};
    assert!(Posted.is_terminal() && Failed.is_terminal() && Cancelled.is_terminal());
    assert!(!Queued.is_terminal() && !Running.is_terminal() && !Drafted.is_terminal());
    for from in ReviewState::ALL {
        assert!(!from.can_move_to(*from));
        if from.is_terminal() {
            for to in ReviewState::ALL {
                assert!(!from.can_move_to(*to), "{from} -> {to}");
            }
        }
    }
}

#[test]
fn happy_path_queued_running_drafted_posted() {
    let mut run = review_run(1, 7, "2026-11-26T12:00:00Z");
    run.start(ts("2026-11-26T12:00:01Z")).unwrap();
    assert_eq!(run.state, ReviewState::Running);
    assert_eq!(run.started_at, Some(ts("2026-11-26T12:00:01Z")));
    run.reason = Some("cancel lost the race".into());
    run.drafted(ts("2026-11-26T12:05:00Z"), draft()).unwrap();
    assert_eq!(run.state, ReviewState::Drafted);
    assert_eq!(run.reason, None);
    assert_eq!(run.draft, Some(draft()));

    let mut edited = draft();
    edited.verdict = Verdict::Approve;
    run.edit_draft(edited.clone()).unwrap();
    assert_eq!(run.draft, Some(edited));

    run.posted(ts("2026-11-26T12:10:00Z")).unwrap();
    assert_eq!(run.state, ReviewState::Posted);
    assert_eq!(run.posted_at, Some(ts("2026-11-26T12:10:00Z")));
    assert!(matches!(
        run.edit_draft(draft()),
        Err(CoreError::InvalidTransition { .. })
    ));
    assert!(run.cancel(ts("2026-11-26T12:11:00Z"), None).is_err());
}

#[test]
fn invalid_transitions_are_refused() {
    let mut run = review_run(1, 7, "2026-11-26T12:00:00Z");
    let at = ts("2026-11-26T12:00:01Z");
    assert!(matches!(
        run.drafted(at, draft()),
        Err(CoreError::InvalidTransition { .. })
    ));
    assert!(run.posted(at).is_err());
    assert!(run.edit_draft(draft()).is_err());
    assert_eq!(run.state, ReviewState::Queued);

    run.start(at).unwrap();
    assert!(run.start(at).is_err());
    assert!(run.posted(at).is_err());
    assert!(run.edit_draft(draft()).is_err());
}

#[test]
fn fail_and_cancel_record_reasons() {
    let at = ts("2026-11-26T12:00:01Z");
    let mut run = review_run(1, 7, "2026-11-26T12:00:00Z");
    run.fail(at, "no git".into()).unwrap();
    assert_eq!(
        (run.state, run.reason.as_deref(), run.finished_at),
        (ReviewState::Failed, Some("no git"), Some(at))
    );

    let mut run = review_run(1, 7, "2026-11-26T12:00:00Z");
    run.start(at).unwrap();
    run.reason = Some("user asked".into());
    run.cancel(at, None).unwrap();
    assert_eq!(run.reason.as_deref(), Some("user asked"), "kept");

    let mut run = review_run(1, 7, "2026-11-26T12:00:00Z");
    run.cancel(at, None).unwrap();
    assert_eq!(run.reason.as_deref(), Some("cancelled"), "defaulted");

    let mut run = review_run(1, 7, "2026-11-26T12:00:00Z");
    run.start(at).unwrap();
    run.drafted(ts("2026-11-26T12:05:00Z"), draft()).unwrap();
    run.cancel(ts("2026-11-26T13:00:00Z"), Some("discarded".into()))
        .unwrap();
    assert_eq!(run.state, ReviewState::Cancelled);
    assert_eq!(run.finished_at, Some(ts("2026-11-26T12:05:00Z")));
    assert!(
        run.draft.is_some(),
        "a discarded draft is kept for reference"
    );
}

#[test]
fn frontmatter_is_stripped() {
    use vett_core::review::strip_frontmatter;
    let agent = "---\nname: pr-reviewer\ntools: Bash, Read\nmodel: opus\n---\n\n# Standards\n- a\n";
    assert_eq!(strip_frontmatter(agent), "# Standards\n- a\n");
    assert_eq!(strip_frontmatter("---\r\nx: 1\r\n---\r\nbody"), "body");
    assert_eq!(strip_frontmatter("\u{feff}---\nx: 1\n---\nbody"), "body");
    assert_eq!(strip_frontmatter("---\n---\nbody"), "body");
    assert_eq!(strip_frontmatter("---\nx: 1\n---"), "");
    // Not frontmatter: unchanged.
    for text in [
        "# Title\n---\nx\n---\n",
        "---\nunterminated: yes\n",
        "--- \nx\n---\n",
        "",
        "body --- body",
    ] {
        assert_eq!(strip_frontmatter(text), text);
    }
    // Only the first block goes; a later `---` rule stays.
    assert_eq!(
        strip_frontmatter("---\na: 1\n---\nx\n---\ny\n"),
        "x\n---\ny\n"
    );
}

#[test]
fn the_queue_starts_the_most_urgent_review_then_the_oldest() {
    use vett_core::review::next_queued;
    use vett_core::task::TaskPriority;
    let old_normal = review_run(1, 1, "2026-11-26T12:00:00Z");
    let mut new_high = review_run(2, 2, "2026-11-26T12:05:00Z");
    new_high.priority = TaskPriority::High;
    let mut newer_high = review_run(3, 3, "2026-11-26T12:06:00Z");
    newer_high.priority = TaskPriority::High;
    let mut oldest_low = review_run(4, 4, "2026-11-26T11:00:00Z");
    oldest_low.priority = TaskPriority::Low;
    let mut running_urgent = review_run(5, 5, "2026-11-26T10:00:00Z");
    running_urgent.priority = TaskPriority::Urgent;
    running_urgent.state = ReviewState::Running;
    let queue = vec![
        old_normal.clone(),
        newer_high.clone(),
        oldest_low.clone(),
        new_high.clone(),
        running_urgent,
    ];
    let order: Vec<u64> = {
        let mut taken = Vec::new();
        while let Some(r) = next_queued(&queue, |r| taken.contains(&r.number)) {
            taken.push(r.number);
        }
        taken
    };
    assert_eq!(order, [2, 3, 1, 4], "high FIFO, then normal, then low");
    assert!(next_queued(&[], |_| false).is_none());
}

#[test]
fn an_interrupted_run_is_requeued_and_counts_the_interruption() {
    let at = ts("2026-11-26T12:00:01Z");
    let mut run = review_run(1, 7, "2026-11-26T12:00:00Z");
    assert!(run.requeue().is_err(), "only a running review is requeued");
    run.start(at).unwrap();
    run.requeue().unwrap();
    assert_eq!(run.state, ReviewState::Queued);
    assert_eq!(run.started_at, None);
    assert_eq!(run.interruptions, 1);
    run.start(at).unwrap();
    run.requeue().unwrap();
    assert_eq!(run.interruptions, 2);

    run.start(at).unwrap();
    run.drafted(at, draft()).unwrap();
    assert!(
        run.requeue().is_err(),
        "a drafted review is never run again"
    );
}
