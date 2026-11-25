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
