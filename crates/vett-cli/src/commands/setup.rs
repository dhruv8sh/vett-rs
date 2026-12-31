use std::io::IsTerminal;

use serde::Serialize;
use vett_api::{ErrorBody, ErrorCode, IdentityDto, ProjectDto, RegisterProjectReq, routes};
use vett_client::ClientError;

use super::{CmdResult, cwd};
use crate::cli::SetupArgs;
use crate::ctx::Ctx;
use crate::output;

/// Name, whether vett needs it, and where to get it.
fn tools() -> impl Iterator<Item = (&'static str, bool, &'static str)> {
    let agents = vett_core::agents::usable().map(|a| (a.name, false, a.install_url));
    [
        ("git", true, "https://git-scm.com/downloads"),
        ("gh", true, "https://cli.github.com"),
    ]
    .into_iter()
    .chain(agents)
    .chain([("mise", false, "https://mise.jdx.dev")])
}

#[derive(Serialize)]
struct Dependency {
    name: &'static str,
    required: bool,
    path: Option<String>,
    install: &'static str,
}

#[derive(Serialize)]
struct SetupReport {
    dependencies: Vec<Dependency>,
    login: Option<String>,
    project: Option<ProjectDto>,
    note: Option<String>,
    /// What became of the suggested packages.
    packages: Option<String>,
}

fn probe(lookup: impl Fn(&str) -> Option<String>) -> Vec<Dependency> {
    tools()
        .map(|(name, required, install)| Dependency {
            name,
            required,
            path: lookup(name),
            install,
        })
        .collect()
}

fn missing_error(deps: &[Dependency]) -> Option<ErrorBody> {
    let missing: Vec<&Dependency> = deps
        .iter()
        .filter(|d| d.required && d.path.is_none())
        .collect();
    if missing.is_empty() {
        return None;
    }
    let names: Vec<&str> = missing.iter().map(|d| d.name).collect();
    let hint: Vec<String> = missing
        .iter()
        .map(|d| format!("{}: {}", d.name, d.install))
        .collect();
    Some(
        ErrorBody::new(
            ErrorCode::DependencyMissing,
            format!("missing required tools: {}", names.join(", ")),
        )
        .with_hint(format!("install {}", hint.join("; "))),
    )
}

#[allow(clippy::fn_params_excessive_bools)] // flat tty/flag facts keep the decision table testable
fn should_prompt(
    stdin_tty: bool,
    stdout_tty: bool,
    stderr_tty: bool,
    json: bool,
    yes: bool,
) -> bool {
    stdin_tty && stdout_tty && stderr_tty && !json && !yes
}

fn dependency_line(d: &Dependency) -> String {
    match &d.path {
        Some(p) => format!("✓ {:<7} {p}", d.name),
        None if d.required => format!("✗ {:<7} missing (required) — {}", d.name, d.install),
        None => format!("- {:<7} missing (optional) — {}", d.name, d.install),
    }
}

pub async fn run(ctx: &Ctx, args: SetupArgs) -> CmdResult {
    let dependencies = probe(|name| which::which(name).ok().map(|p| p.display().to_string()));
    if !ctx.json {
        for d in &dependencies {
            out!("{}", dependency_line(d));
        }
    }
    if let Some(e) = missing_error(&dependencies) {
        return Err(e);
    }

    let login = match ctx.client.post_empty::<IdentityDto>(routes::IDENTITY).await {
        Ok(identity) => {
            if !ctx.json {
                out!("✓ GitHub login: {}", identity.login);
            }
            Some(identity.login)
        }
        Err(ClientError::Api(body))
            if matches!(
                body.code,
                ErrorCode::Auth | ErrorCode::Unavailable | ErrorCode::DependencyMissing
            ) =>
        {
            if !ctx.json {
                out!(
                    "- GitHub login: skipped ({}; offline features still work)",
                    body.message
                );
            }
            None
        }
        Err(e) => return Err(e.into()),
    };

    let here = cwd()?;
    let interactive = should_prompt(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
        std::io::stderr().is_terminal(),
        ctx.json,
        args.yes,
    );
    // An interrupted or failed prompt (Esc, Ctrl-C) counts as a decline.
    let register = if interactive {
        dialoguer::Confirm::new()
            .with_prompt(format!("Register {} as a vett project?", here.display()))
            .default(true)
            .interact_opt()
            .ok()
            .flatten()
            .unwrap_or(false)
    } else {
        true
    };

    let (project, note) = if register {
        let req = RegisterProjectReq {
            path: here.display().to_string(),
        };
        match ctx
            .client
            .post::<_, ProjectDto>(routes::PROJECTS, &req)
            .await
        {
            Ok(p) => (Some(p), None),
            Err(ClientError::Api(body))
                if matches!(body.code, ErrorCode::NotFound | ErrorCode::Invalid) =>
            {
                (
                    None,
                    Some(format!("no project registered: {}", body.message)),
                )
            }
            Err(e) => return Err(e.into()),
        }
    } else {
        (None, Some("skipped project registration".to_string()))
    };

    let packages = super::package::offer_defaults(ctx, interactive).await?;

    if ctx.json {
        output::print_json(&SetupReport {
            dependencies,
            login,
            project,
            note,
            packages,
        });
    } else {
        match (&project, &note) {
            (Some(p), _) if p.repo.is_empty() => {
                out!("✓ project: {} (local — no GitHub remote)", p.name);
            }
            (Some(p), _) => out!("✓ project: {} ({})", p.name, p.repo),
            (None, Some(n)) => out!("- {n}"),
            (None, None) => {}
        }
        if let Some(p) = &packages {
            out!("- {p}");
        }
        out!("Setup complete.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use vett_api::ErrorCode;

    use super::*;

    fn found(names: &'static [&'static str]) -> impl Fn(&str) -> Option<String> {
        move |n| names.contains(&n).then(|| format!("/usr/bin/{n}"))
    }

    #[test]
    fn probe_lists_all_tools_in_order() {
        let deps = probe(found(&["git", "gh"]));
        let names: Vec<_> = deps.iter().map(|d| (d.name, d.required)).collect();
        assert_eq!(
            names,
            [
                ("git", true),
                ("gh", true),
                ("claude", false),
                ("codex", false),
                ("mise", false)
            ]
        );
        assert_eq!(deps[0].path.as_deref(), Some("/usr/bin/git"));
        assert_eq!(deps[2].path, None);
    }

    #[test]
    fn all_required_present_is_ok_even_without_optional() {
        assert!(missing_error(&probe(found(&["git", "gh"]))).is_none());
    }

    #[test]
    fn missing_required_names_tools_and_urls() {
        let e = missing_error(&probe(found(&["git", "claude"]))).unwrap();
        assert_eq!(e.code, ErrorCode::DependencyMissing);
        assert_eq!(e.code.exit_code(), 5);
        assert!(e.message.contains("gh"));
        assert!(!e.message.contains("git,"));
        let hint = e.hint.unwrap();
        assert!(hint.contains("https://cli.github.com"));
        assert!(!hint.contains("git-scm.com"));
    }

    #[test]
    fn missing_optional_is_not_an_error() {
        assert!(missing_error(&probe(found(&["git", "gh", "claude"]))).is_none());
    }

    #[test]
    fn lines_distinguish_found_required_and_optional() {
        let deps = probe(found(&["git"]));
        assert!(dependency_line(&deps[0]).starts_with('✓'));
        assert!(dependency_line(&deps[0]).contains("/usr/bin/git"));
        let gh = dependency_line(&deps[1]);
        assert!(gh.starts_with('✗') && gh.contains("required") && gh.contains("cli.github.com"));
        let mise = dependency_line(&deps[3]);
        assert!(mise.starts_with('-') && mise.contains("optional"));
    }

    #[test]
    fn prompts_only_when_all_streams_are_terminals() {
        assert!(should_prompt(true, true, true, false, false));
        assert!(!should_prompt(false, true, true, false, false));
        assert!(!should_prompt(true, false, true, false, false));
        assert!(!should_prompt(true, true, false, false, false));
        assert!(!should_prompt(true, true, true, true, false));
        assert!(!should_prompt(true, true, true, false, true));
    }

    #[test]
    fn report_serializes_with_contract_keys() {
        let deps = probe(found(&["git"]));
        let v = serde_json::to_value(&deps[0]).unwrap();
        assert_eq!(v["name"], "git");
        assert_eq!(v["required"], true);
        assert_eq!(v["path"], "/usr/bin/git");
        assert!(v["install"].is_string());
        let v = serde_json::to_value(&deps[1]).unwrap();
        assert!(v["path"].is_null());
    }
}
