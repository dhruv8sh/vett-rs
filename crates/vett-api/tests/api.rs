use vett_api::routes;
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope, ListParams, ScopeParam, StateParam};

#[test]
fn exit_codes_match_the_spec_table() {
    use ErrorCode::*;
    let table = [
        (Internal, 1),
        (Usage, 2),
        (Invalid, 2),
        (NotFound, 3),
        (Refused, 4),
        (Conflict, 4),
        (DependencyMissing, 5),
        (Auth, 5),
        (DaemonUnavailable, 6),
        (Unavailable, 7),
        (RateLimited, 7),
    ];
    for (code, exit) in table {
        assert_eq!(code.exit_code(), exit, "{code:?}");
    }
    assert_eq!(NotFound.http_status(), 404);
    assert_eq!(Usage.http_status(), 400);
}

#[test]
fn envelope_shape_is_stable() {
    let env = ErrorEnvelope {
        error: ErrorBody::new(ErrorCode::DependencyMissing, "gh missing").with_hint("install gh"),
    };
    assert_eq!(
        serde_json::to_value(&env).unwrap(),
        serde_json::json!({"error": {"code": "dependency_missing", "message": "gh missing", "hint": "install gh"}})
    );
    let no_hint = serde_json::to_value(ErrorBody::internal("boom")).unwrap();
    assert!(no_hint.get("hint").is_none());
}

#[test]
fn list_params_round_trip_through_a_query_string() {
    let p = ListParams {
        scope: ScopeParam::Current,
        cwd: Some("/src/a b".into()),
        state: StateParam::Closed,
        mine: true,
        limit: 5,
        offset: 10,
        projects: Some("a,b".into()),
    };
    let qs = serde_urlencoded::to_string(&p).unwrap();
    assert_eq!(serde_urlencoded::from_str::<ListParams>(&qs).unwrap(), p);

    let defaults: ListParams = serde_urlencoded::from_str("").unwrap();
    assert_eq!(defaults, ListParams::default());
}

#[test]
fn project_route_encodes_selector() {
    assert_eq!(routes::project("widget"), "/v1/projects/widget");
    assert_eq!(routes::project("a b/c"), "/v1/projects/a%20b%2Fc");
}

#[test]
fn unknown_error_codes_decode_as_unknown() {
    let body: vett_api::ErrorEnvelope =
        serde_json::from_str(r#"{"error":{"code":"brand_new_code","message":"from the future"}}"#)
            .unwrap();
    assert_eq!(body.error.code, vett_api::ErrorCode::Unknown);
    assert_eq!(body.error.code.exit_code(), 1);
    assert_eq!(body.error.code.http_status(), 500);
}

#[test]
fn every_error_code_round_trips_by_its_name() {
    for code in vett_api::ErrorCode::ALL {
        let text = serde_json::to_string(&code).unwrap();
        assert_eq!(text, format!("\"{}\"", code.as_str()));
        let back: vett_api::ErrorCode = serde_json::from_str(&text).unwrap();
        assert_eq!(back, code);
    }
}

#[test]
fn build_outcome_codes_have_their_own_exit_codes() {
    assert_eq!(vett_api::ErrorCode::BuildFailed.exit_code(), 10);
    assert_eq!(vett_api::ErrorCode::Interrupted.exit_code(), 130);
    assert_eq!(vett_api::ErrorCode::BuildFailed.as_str(), "build_failed");
    assert_eq!(vett_api::ErrorCode::ALL.len(), 14);
}

#[test]
fn review_routes_encode_the_key() {
    assert_eq!(routes::review("abcd1234"), "/v1/reviews/abcd1234");
    assert_eq!(routes::review_draft("a/b"), "/v1/reviews/a%2Fb/draft");
    assert_eq!(routes::review_post("abcd"), "/v1/reviews/abcd/post");
    assert_eq!(routes::review_cancel("abcd"), "/v1/reviews/abcd/cancel");
    assert_eq!(routes::review_log("abcd"), "/v1/reviews/abcd/log");
}

#[test]
fn draft_comments_default_to_the_right_side_and_included() {
    let draft: vett_api::ReviewDraftDto = serde_json::from_value(serde_json::json!({
        "verdict": "comment",
        "summary": "looks fine",
        "comments": [{ "path": "src/a.rs", "line": 3, "body": "nit", "severity": "nit" }]
    }))
    .unwrap();
    assert_eq!(draft.comments[0].side, "right");
    assert!(draft.comments[0].included);
    let empty: vett_api::ReviewDraftDto =
        serde_json::from_value(serde_json::json!({ "verdict": "approve", "summary": "" })).unwrap();
    assert_eq!(empty.comments, Vec::new());
}

#[test]
fn review_params_round_trip_and_default() {
    let p = vett_api::ReviewListParams {
        state: Some("queued,running".into()),
        limit: 7,
        project: Some("widget".into()),
        ..Default::default()
    };
    let qs = serde_urlencoded::to_string(&p).unwrap();
    assert_eq!(
        serde_urlencoded::from_str::<vett_api::ReviewListParams>(&qs).unwrap(),
        p
    );
    assert_eq!(
        serde_urlencoded::from_str::<vett_api::ReviewListParams>("").unwrap(),
        vett_api::ReviewListParams::default()
    );
    let start: vett_api::StartReviewsRequest =
        serde_json::from_value(serde_json::json!({ "pending": true })).unwrap();
    assert_eq!((start.prs, start.effort), (Vec::new(), None));
    // Old status bodies (without review counts) still decode.
    let status: vett_api::StatusDto = serde_json::from_value(serde_json::json!({
        "version": "0", "pid": 1, "started_at": "x", "uptime_secs": 0, "projects": 0, "socket": "s"
    }))
    .unwrap();
    assert_eq!(status.reviews_drafted, 0);
}

#[test]
fn guide_selection_is_a_word_or_a_path() {
    use vett_api::{GuideChoiceDto, GuideSelectionDto, StartReviewsRequest};
    let parse = |v: serde_json::Value| serde_json::from_value::<GuideSelectionDto>(v);
    assert_eq!(
        parse(serde_json::json!("default")).unwrap(),
        GuideSelectionDto::Default
    );
    assert_eq!(
        parse(serde_json::json!("none")).unwrap(),
        GuideSelectionDto::None
    );
    assert_eq!(
        parse(serde_json::json!({ "path": "a.md" })).unwrap(),
        GuideSelectionDto::Path("a.md".into())
    );
    let e = parse(serde_json::json!("always")).unwrap_err().to_string();
    assert!(e.contains("not a guide selection"), "{e}");
    assert_eq!(
        serde_json::to_value(GuideSelectionDto::Path("a.md".into())).unwrap(),
        serde_json::json!({ "path": "a.md" })
    );

    // Absent means "default"; the default is not serialized, so old daemons accept it.
    let req: vett_api::StartReviewsRequest =
        serde_json::from_value(serde_json::json!({ "prs": [] })).unwrap();
    assert_eq!(req.guide, GuideSelectionDto::Default);
    assert!(req.guides.is_empty());
    let body = serde_json::to_value(&req).unwrap();
    assert!(
        body.get("guide").is_none() && body.get("guides").is_none(),
        "{body}"
    );
    let req: StartReviewsRequest = serde_json::from_value(
        serde_json::json!({ "guide": "none", "guides": { "widget": { "path": "g.md" } } }),
    )
    .unwrap();
    assert_eq!(req.guide, GuideSelectionDto::None);
    assert_eq!(req.guides["widget"], GuideSelectionDto::Path("g.md".into()));

    assert_eq!(
        serde_json::to_value(GuideChoiceDto::Always {
            path: "a.md".into()
        })
        .unwrap(),
        serde_json::json!({ "mode": "always", "path": "a.md" })
    );
    assert_eq!(
        serde_json::from_value::<GuideChoiceDto>(serde_json::json!({ "mode": "never" })).unwrap(),
        GuideChoiceDto::Never
    );
}

#[test]
fn builds_from_older_daemons_read_as_local() {
    let old = serde_json::json!({
        "id": "x", "short_id": "x", "project": null, "task": null, "command": "make",
        "cwd": "/src", "priority": "interactive", "state": "queued", "requested_by": "me",
        "queued_at": "t", "started_at": null, "finished_at": null, "exit_code": null,
        "reason": null, "log": "/l", "waiting": null
    });
    let dto: vett_api::BuildDto = serde_json::from_value(old).unwrap();
    assert_eq!(
        (dto.target.as_str(), dto.ran_on.as_str()),
        ("local", "local")
    );
    assert_eq!(dto.fallback, None);
    assert_eq!(routes::build_fetch("ab/c"), "/v1/builds/ab%2Fc/fetch");
    let req: vett_api::SubmitBuildReq =
        serde_json::from_value(serde_json::json!({"command": "make", "cwd": "/src"})).unwrap();
    assert_eq!((req.remote, req.local), (None, false));
    let req: vett_api::SubmitBuildReq =
        serde_json::from_value(serde_json::json!({"argv": ["make", "a b"], "cwd": "/src"}))
            .unwrap();
    assert_eq!((req.command.as_str(), req.argv.len()), ("", 2));

    // Queued again: the same target, a remote one by name and a local one pinned local.
    let mut remote = dto.clone();
    remote.target = "remote:buildbox".into();
    remote.task = Some("task-1".into());
    let again = vett_api::SubmitBuildReq::again(&remote, Some("agent:s".into()));
    assert_eq!(
        (again.remote.as_deref(), again.local, again.task.as_deref()),
        (Some("buildbox"), false, Some("task-1"))
    );
    assert_eq!(again.requested_by.as_deref(), Some("agent:s"));
    assert_eq!(
        (again.command, again.cwd),
        (dto.command.clone(), dto.cwd.clone())
    );
    let again = vett_api::SubmitBuildReq::again(&dto, None);
    assert_eq!((again.remote, again.local), (None, true));
    assert_eq!(again.priority, Some(dto.priority.clone()));
}

#[test]
fn a_selection_request_is_all_optional_and_flattens_into_the_review_start() {
    use vett_api::StartReviewsRequest;
    let none: vett_api::SelectionRequestDto =
        serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(none, vett_api::SelectionRequestDto::default());
    assert_eq!(serde_json::to_value(&none).unwrap(), serde_json::json!({}));

    let req: StartReviewsRequest = serde_json::from_value(serde_json::json!({
        "prs": [], "profile": "strict", "persona": "p.md", "context": ["a.md"],
        "no_context_defaults": true
    }))
    .unwrap();
    assert_eq!(req.selection.profile.as_deref(), Some("strict"));
    assert_eq!(req.selection.persona.as_deref(), Some("p.md"));
    assert_eq!(req.selection.context, vec!["a.md".to_string()]);
    assert!(req.selection.no_context_defaults);
    let back: StartReviewsRequest =
        serde_json::from_value(serde_json::to_value(&req).unwrap()).unwrap();
    assert_eq!(back, req);
}

#[test]
fn a_resolve_request_flattens_the_selection_and_keeps_its_kind() {
    use vett_api::ResolveRequestDto;
    let req: ResolveRequestDto = serde_json::from_value(serde_json::json!({
        "kind": "review", "profile": "strict", "context": ["a.md"], "on_fail": "fix"
    }))
    .unwrap();
    assert_eq!(req.kind, "review");
    assert_eq!(req.selection.profile.as_deref(), Some("strict"));
    assert_eq!(req.selection.on_fail.as_deref(), Some("fix"));
    let back: ResolveRequestDto =
        serde_json::from_value(serde_json::to_value(&req).unwrap()).unwrap();
    assert_eq!(back, req);
    let bare: ResolveRequestDto =
        serde_json::from_value(serde_json::json!({"kind": "task"})).unwrap();
    assert_eq!(bare.selection, vett_api::SelectionRequestDto::default());
}

#[test]
fn selection_paths_are_encoded() {
    assert_eq!(
        routes::project_selection("a/b"),
        "/v1/projects/a%2Fb/selection"
    );
    assert_eq!(
        routes::project_profile("p", "fast"),
        "/v1/projects/p/profiles/fast"
    );
    assert_eq!(
        routes::project_default("p", "task"),
        "/v1/projects/p/defaults/task"
    );
    assert_eq!(routes::user_default("review"), "/v1/defaults/review");
}
