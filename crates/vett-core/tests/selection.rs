use vett_core::selection::*;

fn name(s: &str) -> ProfileName {
    s.parse().unwrap()
}

#[test]
fn parses_a_full_profile() {
    let p = Profile::parse(
        name("strict"),
        Origin::Project,
        r#"
persona = ".vett/personas/strict.md"
model = "opus"
effort = "high"
permission_mode = "acceptEdits"
context = ["docs/arch.md"]
[build]
on_fail = "fix"
rebuild_after_fix = true
"#,
    )
    .unwrap();
    assert_eq!(p.persona.unwrap().path, ".vett/personas/strict.md");
    assert_eq!(p.model.as_deref(), Some("opus"));
    assert_eq!(p.effort.as_deref(), Some("high"));
    assert_eq!(p.permission_mode.as_deref(), Some("acceptEdits"));
    assert_eq!(p.context, vec!["docs/arch.md".to_string()]);
    assert_eq!(p.build.on_fail, Some(OnFail::Fix));
    assert_eq!(p.build.rebuild_after_fix, Some(true));
}

#[test]
fn an_agent_key_points_at_persona() {
    let e = Profile::parse(name("x"), Origin::User, "agent = \"reviewer\"").unwrap_err();
    assert!(
        e.contains("persona = \".claude/agents/reviewer.md\""),
        "{e}"
    );
}

#[test]
fn unknown_keys_and_bad_enums_are_errors() {
    assert!(Profile::parse(name("x"), Origin::User, "colour = 1").is_err());
    assert!(Profile::parse(name("x"), Origin::User, "effort = \"huge\"").is_err());
    assert!(Profile::parse(name("x"), Origin::User, "permission_mode = \"yolo\"").is_err());
    assert!(Profile::parse(name("x"), Origin::User, "[build]\non_fail = \"retry\"").is_err());
}

#[test]
fn profile_names_reject_paths_and_hidden_chars() {
    assert!("a/b".parse::<ProfileName>().is_err());
    assert!("a\u{200b}b".parse::<ProfileName>().is_err());
    assert!("ok_name-1.2".parse::<ProfileName>().is_ok());
}

#[test]
fn frontmatter_is_split_and_unclosed_is_refused() {
    assert_eq!(
        split_frontmatter("---\nname: r\n---\n\nBody\n").unwrap(),
        "Body\n"
    );
    assert_eq!(split_frontmatter("Body only\n").unwrap(), "Body only\n");
    assert!(split_frontmatter("---\nname: r\nBody\n").is_err());
}
