use vett_core::error::{PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::ids::ProjectId;
use vett_core::project::RepoSlug;

#[test]
fn repo_slug_parses_and_displays() {
    let slug: RepoSlug = "acme/widget".parse().unwrap();
    assert_eq!(slug, RepoSlug::new("acme", "widget"));
    assert_eq!(slug.to_string(), "acme/widget");
}

#[test]
fn repo_slug_rejects_malformed_input() {
    for bad in ["", "acme", "acme/", "/widget", "a/b/c"] {
        assert!(
            bad.parse::<RepoSlug>().is_err(),
            "{bad:?} should be rejected"
        );
    }
}

#[test]
fn event_kind_round_trips_through_its_string_form() {
    for kind in EventKind::ALL {
        assert_eq!(EventKind::parse(kind.as_str()), Some(kind));
        let json = serde_json::to_string(&kind).unwrap();
        assert_eq!(json, format!("\"{}\"", kind.as_str()));
    }
    assert_eq!(EventKind::ProjectRegistered.as_str(), "project.registered");
    assert_eq!(EventKind::parse("nope"), None);
}

#[test]
fn port_error_carries_hint() {
    let err = PortError::new(PortErrorKind::Auth, "not logged in").with_hint("run `gh auth login`");
    assert_eq!(err.to_string(), "not logged in");
    assert_eq!(err.hint.as_deref(), Some("run `gh auth login`"));
}

#[test]
fn project_id_parses_its_display_form() {
    let id = ProjectId(uuid::Uuid::from_u128(7));
    assert_eq!(id.to_string().parse::<ProjectId>().unwrap(), id);
}
