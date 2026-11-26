use trd_api::routes;
use trd_api::{ErrorBody, ErrorCode, ErrorEnvelope, ListParams, ScopeParam, StateParam};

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
    };
    let qs = serde_urlencoded::to_string(&p).unwrap();
    assert_eq!(serde_urlencoded::from_str::<ListParams>(&qs).unwrap(), p);

    let defaults: ListParams = serde_urlencoded::from_str("").unwrap();
    assert_eq!(
        defaults,
        ListParams {
            scope: ScopeParam::All,
            cwd: None,
            state: StateParam::Open,
            mine: false,
            limit: 30
        }
    );
}

#[test]
fn project_route_encodes_selector() {
    assert_eq!(routes::project("widget"), "/v1/projects/widget");
    assert_eq!(routes::project("a b/c"), "/v1/projects/a%20b%2Fc");
}

#[test]
fn unknown_error_codes_decode_as_unknown() {
    let body: trd_api::ErrorEnvelope =
        serde_json::from_str(r#"{"error":{"code":"brand_new_code","message":"from the future"}}"#)
            .unwrap();
    assert_eq!(body.error.code, trd_api::ErrorCode::Unknown);
    assert_eq!(body.error.code.exit_code(), 1);
    assert_eq!(body.error.code.http_status(), 500);
}

#[test]
fn every_error_code_round_trips_by_its_name() {
    for code in trd_api::ErrorCode::ALL {
        let text = serde_json::to_string(&code).unwrap();
        assert_eq!(text, format!("\"{}\"", code.as_str()));
        let back: trd_api::ErrorCode = serde_json::from_str(&text).unwrap();
        assert_eq!(back, code);
    }
}

#[test]
fn build_outcome_codes_have_their_own_exit_codes() {
    assert_eq!(trd_api::ErrorCode::BuildFailed.exit_code(), 10);
    assert_eq!(trd_api::ErrorCode::Interrupted.exit_code(), 130);
    assert_eq!(trd_api::ErrorCode::BuildFailed.as_str(), "build_failed");
    assert_eq!(trd_api::ErrorCode::ALL.len(), 14);
}
