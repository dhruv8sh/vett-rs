//! The flags that choose what agent work runs as (`--profile`, `--persona`, `--context`, ...),
//! shared by `vett task launch` and `vett review start`.
//!
//! `--model`, `--effort` (and `task launch`'s `--mode`) already exist on those commands and
//! stay where they are: they are not repeated here. `--on-fail` is not offered anywhere yet:
//! builds take a selection in a later phase.

use vett_api::{ResolveRequestDto, ResolvedSelectionDto, SelectionRequestDto};

use super::CmdResult;
use crate::ctx::Ctx;
use crate::output;

#[derive(clap::Args, Debug, Default, Clone, PartialEq, Eq)]
pub struct SelectionArgs {
    /// Run as this profile (`vett profile list`)
    #[arg(long, value_name = "NAME")]
    pub profile: Option<String>,
    /// The persona: a name (`vett profile list`) or a path in the project
    #[arg(long, value_name = "NAME|PATH")]
    pub persona: Option<String>,
    /// Put this file of the project in context; repeatable
    #[arg(long = "context", value_name = "PATH")]
    pub context: Vec<String>,
    /// Leave out the default context files of profiles and settings
    #[arg(long)]
    pub no_context_defaults: bool,
    /// Print what the selection resolves to and exit; nothing starts
    #[arg(long)]
    pub dry_run_selection: bool,
}

impl SelectionArgs {
    /// The request these flags make; the command adds its own `--model`, `--effort` and
    /// `--mode`.
    pub fn to_dto(&self) -> SelectionRequestDto {
        SelectionRequestDto {
            profile: self.profile.clone(),
            persona: self.persona.clone(),
            context: self.context.clone(),
            no_context_defaults: self.no_context_defaults,
            ..SelectionRequestDto::default()
        }
    }
}

/// `--dry-run-selection`: resolves `selection` for `kind` in `project` and prints it.
pub async fn dry_run(
    ctx: &Ctx,
    project: &str,
    kind: &str,
    selection: SelectionRequestDto,
) -> CmdResult {
    let resolved = ctx
        .client
        .resolve_selection(
            project,
            &ResolveRequestDto {
                kind: kind.to_string(),
                selection,
            },
        )
        .await?;
    if ctx.json {
        output::print_json(&resolved);
    } else {
        output::emit_raw(&render(kind, &resolved));
    }
    Ok(())
}

fn render(kind: &str, r: &ResolvedSelectionDto) -> String {
    use std::fmt::Write as _;
    let dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".to_string());
    let mut out = String::new();
    let _ = writeln!(out, "kind: {kind}");
    let profile = match (&r.profile, &r.profile_origin) {
        (Some(p), Some(o)) => format!("{p} ({o})"),
        (p, _) => dash(p),
    };
    let _ = writeln!(out, "profile: {profile}");
    let _ = writeln!(out, "persona: {}", dash(&r.persona));
    let _ = writeln!(out, "model: {}", dash(&r.model));
    let _ = writeln!(out, "effort: {}", dash(&r.effort));
    if r.context.is_empty() {
        let _ = writeln!(out, "context: -");
    }
    for c in &r.context {
        let _ = writeln!(out, "context: {} ({})", c.path, c.origin);
    }
    let _ = writeln!(out, "permission mode: {}", dash(&r.permission_mode));
    let _ = writeln!(out, "on fail: {}", r.on_fail);
    let _ = writeln!(out, "rebuild after fix: {}", r.rebuild_after_fix);
    out
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use vett_api::{ContextItemDto, ResolvedSelectionDto};

    use crate::cli::{Cli, Command, ReviewCommand, TaskCommand};

    fn selection_of(cli: &Cli) -> super::SelectionArgs {
        match &cli.command {
            Some(Command::Task {
                command: TaskCommand::Launch(a),
            }) => a.opts.selection.clone(),
            Some(Command::Review {
                command: ReviewCommand::Start(a),
            }) => a.selection.clone(),
            _ => panic!("no selection on this command"),
        }
    }

    #[test]
    fn a_resolved_selection_renders_one_line_per_field() {
        let r = ResolvedSelectionDto {
            profile: Some("fast".into()),
            profile_origin: Some("project".into()),
            persona: None,
            model: Some("haiku".into()),
            effort: None,
            permission_mode: Some("plan".into()),
            context: vec![ContextItemDto {
                path: "README.md".into(),
                origin: "flag".into(),
            }],
            on_fail: "explain".into(),
            rebuild_after_fix: false,
        };
        assert_eq!(
            super::render("task", &r),
            "kind: task\nprofile: fast (project)\npersona: -\nmodel: haiku\neffort: -\n\
             context: README.md (flag)\npermission mode: plan\non fail: explain\n\
             rebuild after fix: false\n"
        );
    }

    #[test]
    fn selection_flags_parse_into_the_request() {
        let cli = Cli::try_parse_from([
            "vett",
            "task",
            "launch",
            "t",
            "--profile",
            "fast",
            "--persona",
            "p",
            "--context",
            "a.md",
            "--context",
            "b.md",
            "--no-context-defaults",
        ])
        .unwrap();
        let dto = selection_of(&cli).to_dto();
        assert_eq!(dto.profile.as_deref(), Some("fast"));
        assert_eq!(dto.persona.as_deref(), Some("p"));
        assert_eq!(dto.context, ["a.md", "b.md"]);
        assert!(dto.no_context_defaults);
        assert_eq!(dto.on_fail, None);
    }

    #[test]
    fn review_start_takes_the_same_flags() {
        let cli = Cli::try_parse_from([
            "vett",
            "review",
            "start",
            "1",
            "--profile",
            "strict",
            "--dry-run-selection",
        ])
        .unwrap();
        let sel = selection_of(&cli);
        assert_eq!(sel.to_dto().profile.as_deref(), Some("strict"));
        assert!(sel.dry_run_selection);
    }

    #[test]
    fn existing_model_effort_and_mode_flags_are_reused() {
        // Would fail clap's duplicate-argument check if redefined.
        Cli::try_parse_from([
            "vett",
            "task",
            "launch",
            "t",
            "--model",
            "opus",
            "--effort",
            "high",
            "--mode",
            "plan",
            "--profile",
            "x",
        ])
        .unwrap();
        assert!(
            Cli::try_parse_from(["vett", "task", "launch", "t", "--permission-mode", "plan"])
                .is_err()
        );
    }

    // Builds take a selection and `--on-fail` in Phase 3; until then nothing offers them.
    #[test]
    fn on_fail_is_not_offered_yet() {
        assert!(Cli::try_parse_from(["vett", "review", "start", "1", "--on-fail", "fix"]).is_err());
        assert!(Cli::try_parse_from(["vett", "task", "launch", "t", "--on-fail", "fix"]).is_err());
        assert!(
            Cli::try_parse_from(["vett", "build", "run", "--profile", "x", "--", "make"]).is_err()
        );
    }
}
