//! Creating labels and linking sub-issues and dependencies through `gh api`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use vett_core::error::PortErrorKind;
use vett_core::forge::NewLabel;
use vett_core::ports::Forge;
use vett_core::project::RepoSlug;
use vett_forge_gh::GhForge;

fn repo() -> RepoSlug {
    RepoSlug::new("acme", "widget")
}

/// A fake `gh` that records each call's arguments to `callN` and answers with `answers`
/// (shell code that may look at `$*`).
fn recording_gh(dir: &Path, answers: &str) -> PathBuf {
    let tmp = dir.join("gh.tmp");
    let path = dir.join("gh");
    let body = format!(
        "#!/bin/sh\nn=$(ls '{d}' | grep -c '^call') ; printf '%s\\n' \"$@\" > '{d}/call'$n\n{answers}\n",
        d = dir.display()
    );
    std::fs::write(&tmp, body).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    path
}

fn call(dir: &Path, n: usize) -> Vec<String> {
    std::fs::read_to_string(dir.join(format!("call{n}")))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn has(args: &[String], wanted: &str) -> bool {
    args.iter().any(|a| a == wanted)
}

fn query_of(args: &[String]) -> String {
    args.iter()
        .find_map(|a| a.strip_prefix("query="))
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn create_label_posts_it_and_returns_what_github_stored() {
    let dir = tempfile::tempdir().unwrap();
    let gh = recording_gh(
        dir.path(),
        r#"echo '{"id":1,"name":"epic","color":"a2eeef","description":"Big things","default":false}'"#,
    );
    let label = GhForge::new(gh)
        .create_label(
            &repo(),
            &NewLabel {
                name: "epic".into(),
                color: Some("a2eeef".into()),
                description: "Big things".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            label.name.as_str(),
            label.color.as_str(),
            label.description.as_str()
        ),
        ("epic", "a2eeef", "Big things")
    );
    assert_eq!(label.repo, repo());
    let args = call(dir.path(), 0);
    assert_eq!(args[..4], ["api", "-X", "POST", "repos/acme/widget/labels"]);
    assert!(has(&args, "name=epic"), "{args:?}");
    assert!(has(&args, "color=a2eeef"), "{args:?}");
    assert!(has(&args, "description=Big things"), "{args:?}");

    // Without a colour none is sent; GitHub picks one.
    let dir = tempfile::tempdir().unwrap();
    let gh = recording_gh(
        dir.path(),
        r#"echo '{"name":"docs","color":"ededed","description":null}'"#,
    );
    let label = GhForge::new(gh)
        .create_label(
            &repo(),
            &NewLabel {
                name: "docs".into(),
                color: None,
                description: String::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(label.color, "ededed");
    assert_eq!(label.description, "");
    assert!(!call(dir.path(), 0).iter().any(|a| a.starts_with("color=")));
}

#[tokio::test]
async fn an_existing_label_is_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let gh = recording_gh(
        dir.path(),
        r#"echo '{"message":"Validation Failed","errors":[{"resource":"Label","code":"already_exists","field":"name"}]}'
echo 'gh: Validation Failed (HTTP 422)' >&2
exit 1"#,
    );
    let e = GhForge::new(gh)
        .create_label(
            &repo(),
            &NewLabel {
                name: "bug".into(),
                color: None,
                description: String::new(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind, PortErrorKind::Conflict, "{e:?}");
}

const IDS: &str =
    r#"{"data":{"repository":{"a":{"id":"I_child","parent":null},"b":{"id":"I_parent"}}}}"#;

#[tokio::test]
async fn set_parent_looks_up_both_ids_then_adds_the_sub_issue() {
    let dir = tempfile::tempdir().unwrap();
    let gh = recording_gh(
        dir.path(),
        &format!("case \"$*\" in *mutation*) echo '{{\"data\":{{}}}}' ;; *) echo '{IDS}' ;; esac"),
    );
    GhForge::new(gh)
        .set_parent(&repo(), 12, Some(7))
        .await
        .unwrap();
    let lookup = call(dir.path(), 0);
    assert_eq!(lookup[..2], ["api", "graphql"]);
    assert!(has(&lookup, "owner=acme") && has(&lookup, "name=widget"));
    assert!(has(&lookup, "a=12") && has(&lookup, "b=7"), "{lookup:?}");
    let add = call(dir.path(), 1);
    assert!(query_of(&add).contains("addSubIssue"), "{add:?}");
    assert!(query_of(&add).contains("replaceParent: true"), "{add:?}");
    assert!(
        has(&add, "issue=I_parent") && has(&add, "sub=I_child"),
        "{add:?}"
    );
}

#[tokio::test]
async fn set_parent_to_the_current_parent_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let ids = r#"{"data":{"repository":{"a":{"id":"I_child","parent":{"id":"I_parent"}},"b":{"id":"I_parent"}}}}"#;
    let gh = recording_gh(dir.path(), &format!("echo '{ids}'"));
    GhForge::new(gh)
        .set_parent(&repo(), 12, Some(7))
        .await
        .unwrap();
    assert!(call(dir.path(), 1).is_empty(), "no mutation");
}

#[tokio::test]
async fn set_parent_none_removes_the_current_parent_or_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let ids = r#"{"data":{"repository":{"a":{"id":"I_child","parent":{"id":"I_old"}}}}}"#;
    let gh = recording_gh(
        dir.path(),
        &format!("case \"$*\" in *mutation*) echo '{{\"data\":{{}}}}' ;; *) echo '{ids}' ;; esac"),
    );
    GhForge::new(gh)
        .set_parent(&repo(), 12, None)
        .await
        .unwrap();
    let lookup = call(dir.path(), 0);
    assert!(has(&lookup, "a=12"));
    assert!(!lookup.iter().any(|a| a.starts_with("b=")), "{lookup:?}");
    let remove = call(dir.path(), 1);
    assert!(query_of(&remove).contains("removeSubIssue"), "{remove:?}");
    assert!(has(&remove, "issue=I_old") && has(&remove, "sub=I_child"));

    let dir = tempfile::tempdir().unwrap();
    let ids = r#"{"data":{"repository":{"a":{"id":"I_child","parent":null}}}}"#;
    let gh = recording_gh(dir.path(), &format!("echo '{ids}'"));
    GhForge::new(gh)
        .set_parent(&repo(), 12, None)
        .await
        .unwrap();
    assert!(call(dir.path(), 1).is_empty(), "no parent: no mutation");
}

#[tokio::test]
async fn a_missing_issue_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let gh = recording_gh(
        dir.path(),
        r#"echo '{"data":{"repository":{"a":{"id":"I_child","parent":null},"b":null}},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to an Issue with the number of 99."}]}'
echo 'gh: Could not resolve to an Issue with the number of 99.' >&2
exit 1"#,
    );
    let e = GhForge::new(gh)
        .set_parent(&repo(), 12, Some(99))
        .await
        .unwrap_err();
    assert_eq!(e.kind, PortErrorKind::NotFound, "{e:?}");
    assert_eq!(call(dir.path(), 1), Vec::<String>::new());
}

#[tokio::test]
async fn set_blocked_by_adds_or_removes_the_dependency() {
    for (blocked, mutation) in [(true, "addBlockedBy"), (false, "removeBlockedBy")] {
        let dir = tempfile::tempdir().unwrap();
        let ids = r#"{"data":{"repository":{"a":{"id":"I_12","parent":null},"b":{"id":"I_9"}}}}"#;
        let gh = recording_gh(
            dir.path(),
            &format!(
                "case \"$*\" in *mutation*) echo '{{\"data\":{{}}}}' ;; *) echo '{ids}' ;; esac"
            ),
        );
        GhForge::new(gh)
            .set_blocked_by(&repo(), 12, 9, blocked)
            .await
            .unwrap();
        let lookup = call(dir.path(), 0);
        assert!(has(&lookup, "a=12") && has(&lookup, "b=9"), "{lookup:?}");
        let edit = call(dir.path(), 1);
        assert!(query_of(&edit).contains(mutation), "{edit:?}");
        assert!(has(&edit, "issue=I_12") && has(&edit, "by=I_9"), "{edit:?}");
    }
}
