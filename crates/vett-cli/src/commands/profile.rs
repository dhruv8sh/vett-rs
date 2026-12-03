//! `vett profile list|show|default`: the profiles and personas a project can run as.

use vett_api::{ErrorBody, ProfileDto, SelectionCatalogDto, SelectionEntryDto};

use super::CmdResult;
use super::review::current_project;
use crate::cli::ProfileCommand;
use crate::ctx::Ctx;
use crate::output;

async fn project_of(ctx: &Ctx, project: Option<String>) -> Result<String, ErrorBody> {
    match project {
        Some(p) => Ok(p),
        None => current_project(ctx).await,
    }
}

pub async fn run(ctx: &Ctx, command: ProfileCommand) -> CmdResult {
    match command {
        ProfileCommand::List { project } => {
            let project = project_of(ctx, project).await?;
            let catalog = ctx.client.selection(&project).await?;
            if ctx.json {
                output::print_json(&catalog);
            } else {
                output::emit_raw(&render_catalog(&catalog));
            }
        }
        ProfileCommand::Show { name, project } => {
            let project = project_of(ctx, project).await?;
            let profile = ctx.client.profile(&project, &name).await?;
            if ctx.json {
                output::print_json(&profile);
            } else {
                output::emit_raw(&render_profile(&profile));
            }
        }
        ProfileCommand::Default {
            kind,
            name,
            global,
            forget,
            project,
        } => {
            let scope = if global {
                None
            } else {
                Some(project_of(ctx, project).await?)
            };
            let where_ = scope.as_deref().map_or("all projects", |_| "this project");
            let default = if forget {
                ctx.client.forget_default(scope.as_deref(), &kind).await?
            } else {
                let name = name.ok_or_else(|| {
                    ErrorBody::new(
                        vett_api::ErrorCode::Usage,
                        "name the profile, or pass --forget",
                    )
                })?;
                ctx.client
                    .set_default(scope.as_deref(), &kind, &name)
                    .await?
            };
            if ctx.json {
                output::print_json(&default);
            } else {
                match &default.profile {
                    Some(p) => out!("The default {kind} profile for {where_} is {p}"),
                    None => out!("The default {kind} profile for {where_} is forgotten"),
                }
                if let Some(cleared) = &default.cleared {
                    out!("  also cleared {cleared} (it excludes a profile)");
                }
            }
        }
    }
    Ok(())
}

fn entry_line(e: &SelectionEntryDto) -> String {
    use std::fmt::Write as _;
    let mut line = format!("  {}  {}  {}", e.name, e.origin, e.path);
    if e.shadowed {
        line.push_str("  (shadowed)");
    }
    if let Some(err) = &e.error {
        let _ = write!(line, "  (error: {err})");
    }
    line
}

pub fn render_catalog(c: &SelectionCatalogDto) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (title, entries) in [("Profiles", &c.profiles), ("Personas", &c.personas)] {
        let _ = writeln!(out, "{title}:");
        if entries.is_empty() {
            let _ = writeln!(out, "  none");
        }
        for e in entries {
            let _ = writeln!(out, "{}", entry_line(e));
        }
    }
    let _ = writeln!(out, "Defaults:");
    if c.defaults.is_empty() {
        let _ = writeln!(out, "  none");
    }
    for (k, v) in &c.defaults {
        let _ = writeln!(out, "  {k} = {v}");
    }
    out
}

pub fn render_profile(p: &ProfileDto) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "{} ({}) {}", p.name, p.origin, p.path);
    let mut field = |name: &str, v: Option<String>| {
        if let Some(v) = v {
            let _ = writeln!(out, "  {name}: {v}");
        }
    };
    field("persona", p.persona.clone());
    field("model", p.model.clone());
    field("effort", p.effort.clone());
    field("permission_mode", p.permission_mode.clone());
    if !p.context.is_empty() {
        field("context", Some(p.context.join(", ")));
    }
    field("on_fail", p.on_fail.clone());
    field(
        "rebuild_after_fix",
        p.rebuild_after_fix.map(|b| b.to_string()),
    );
    out
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use crate::cli::Cli;

    #[test]
    fn profile_default_parses() {
        assert!(
            Cli::try_parse_from(["vett", "profile", "default", "review", "strict", "--global"])
                .is_ok()
        );
        assert!(Cli::try_parse_from(["vett", "profile", "default", "review", "--forget"]).is_ok());
        assert!(Cli::try_parse_from(["vett", "profile", "default", "nope", "x"]).is_err());
        assert!(
            Cli::try_parse_from(["vett", "profile", "default", "review", "x", "--forget"]).is_err()
        );
        assert!(
            Cli::try_parse_from([
                "vett",
                "profile",
                "default",
                "review",
                "x",
                "--global",
                "--project",
                "p"
            ])
            .is_err()
        );
    }

    #[test]
    fn profile_list_and_show_parse() {
        assert!(Cli::try_parse_from(["vett", "profile", "list", "--project", "p"]).is_ok());
        assert!(Cli::try_parse_from(["vett", "profile", "show", "fast"]).is_ok());
        assert!(Cli::try_parse_from(["vett", "profile", "show"]).is_err());
    }

    #[test]
    fn catalog_renders_flags() {
        let c = super::SelectionCatalogDto {
            profiles: vec![super::SelectionEntryDto {
                name: "a".into(),
                origin: "user".into(),
                path: "/p".into(),
                shadowed: true,
                error: Some("bad toml".into()),
            }],
            ..Default::default()
        };
        let text = super::render_catalog(&c);
        assert!(text.contains("(shadowed)") && text.contains("(error: bad toml)"));
    }
}
