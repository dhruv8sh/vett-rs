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

fn prof(n: &str, f: impl FnOnce(&mut Profile)) -> Profile {
    let mut p = Profile::parse(name(n), Origin::Project, "").unwrap();
    f(&mut p);
    p
}
fn builtin() -> BuiltinDefaults {
    BuiltinDefaults {
        model: None,
        effort: Some("medium".into()),
        permission_mode: Some("default".into()),
        context: vec!["b.md".into()],
    }
}

#[test]
fn first_level_wins_per_field() {
    let chosen = prof("c", |p| p.model = Some("opus".into()));
    let proj = prof("p", |p| {
        p.model = Some("sonnet".into());
        p.effort = Some("high".into());
    });
    let user = prof("u", |p| p.permission_mode = Some("plan".into()));
    let req = SelectionRequest::default();
    let r = resolve(
        WorkKind::Task,
        &req,
        Some(&chosen),
        Some(&proj),
        Some(&user),
        &builtin(),
    );
    assert_eq!(r.model.as_deref(), Some("opus"));
    assert_eq!(r.effort.as_deref(), Some("high"));
    assert_eq!(r.permission_mode.as_deref(), Some("plan"));
    assert_eq!(r.profile.map(|(n, _)| n.to_string()).as_deref(), Some("c"));
    assert!(r.effort_explicit);
}

#[test]
fn flags_beat_profiles_and_builtin_effort_is_not_explicit() {
    let req = SelectionRequest {
        model: Some("haiku".into()),
        ..Default::default()
    };
    let p = prof("c", |p| p.model = Some("opus".into()));
    let r = resolve(WorkKind::Build, &req, Some(&p), None, None, &builtin());
    assert_eq!(r.model.as_deref(), Some("haiku"));
    assert_eq!(r.effort.as_deref(), Some("medium"));
    assert!(!r.effort_explicit);
}

#[test]
fn context_is_a_union_and_no_context_defaults_keeps_flags() {
    let c = prof("c", |p| p.context = vec!["c.md".into(), "x.md".into()]);
    let d = prof("d", |p| p.context = vec!["x.md".into()]);
    let req = SelectionRequest {
        context: vec!["f.md".into()],
        ..Default::default()
    };
    let r = resolve(WorkKind::Task, &req, Some(&c), Some(&d), None, &builtin());
    let paths: Vec<_> = r
        .context
        .iter()
        .filter_map(|i| match i {
            ContextItem::File { path, .. } => Some(path.as_str()),
            ContextItem::Generated { .. } => None,
        })
        .collect();
    assert_eq!(paths, ["f.md", "c.md", "x.md", "b.md"]);
    let req = SelectionRequest {
        context: vec!["f.md".into()],
        no_context_defaults: true,
        ..Default::default()
    };
    let r = resolve(WorkKind::Task, &req, Some(&c), Some(&d), None, &builtin());
    assert_eq!(r.context.len(), 1);
}

#[test]
fn reviews_ignore_permission_mode_and_builds_default_to_explain() {
    let p = prof("c", |p| {
        p.permission_mode = Some("bypassPermissions".into());
    });
    let r = resolve(
        WorkKind::Review,
        &SelectionRequest::default(),
        Some(&p),
        None,
        None,
        &builtin(),
    );
    assert_eq!(r.permission_mode, None);
    let r = resolve(
        WorkKind::Build,
        &SelectionRequest::default(),
        None,
        None,
        None,
        &builtin(),
    );
    assert_eq!(r.on_fail, OnFail::Explain);
    assert!(!r.rebuild_after_fix);
}

#[test]
fn explicit_persona_replaces_profile_persona() {
    let p = prof("c", |p| {
        p.persona = Some(PersonaRef {
            origin: None,
            path: "a.md".into(),
        });
    });
    let req = SelectionRequest {
        persona: Some("b".into()),
        ..Default::default()
    };
    let r = resolve(WorkKind::Review, &req, Some(&p), None, None, &builtin());
    assert_eq!(r.persona.unwrap().path, "b");
}

#[test]
fn mentions_come_first_and_take_over_the_same_file() {
    let profile = Profile::parse(
        name("fast"),
        Origin::Project,
        "context = [\"docs/arch.md\", \"b.md\"]",
    )
    .unwrap();
    let req = SelectionRequest {
        context: vec!["flag.md".into()],
        ..SelectionRequest::default()
    };
    let selection = resolve(
        WorkKind::Task,
        &req,
        Some(&profile),
        None,
        None,
        &BuiltinDefaults::default(),
    )
    .with_mentions(&["./b.md".into(), "src/a.rs".into(), "b.md".into()]);
    let file = |path: &str, origin: ContextOrigin| ContextItem::File {
        path: path.into(),
        origin,
    };
    assert_eq!(
        selection.context,
        [
            file("b.md", ContextOrigin::Mention),
            file("src/a.rs", ContextOrigin::Mention),
            file("flag.md", ContextOrigin::Flag),
            file("docs/arch.md", ContextOrigin::Profile(name("fast"))),
        ]
    );
}
