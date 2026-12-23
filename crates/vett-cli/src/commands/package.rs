//! `vett package`: install, approve and manage package executables.

use std::fmt::Write as _;
use std::io::IsTerminal;

use serde_json::json;
use vett_api::{ErrorBody, ErrorCode, PackageState, PackagesDto};
use vett_host::install::{self, InstallError};

use super::CmdResult;
use crate::cli::PackageCommand;
use crate::ctx::Ctx;
use crate::output;

fn install_err(e: &InstallError) -> ErrorBody {
    let body = |code, hint: &str| ErrorBody::new(code, e.to_string()).with_hint(hint.to_owned());
    match e {
        InstallError::Unknown(_) => body(ErrorCode::NotFound, "see `vett package list`"),
        InstallError::Exists(_) => body(ErrorCode::Conflict, "pass --replace to install over it"),
        InstallError::File(_) | InstallError::Source { .. } => {
            ErrorBody::new(ErrorCode::Invalid, e.to_string())
        }
    }
}

fn file_err(e: &vett_host::files::FileError) -> ErrorBody {
    ErrorBody::new(ErrorCode::Invalid, e.to_string())
}

pub async fn run(ctx: &Ctx, command: PackageCommand) -> CmdResult {
    match command {
        PackageCommand::List => list(ctx).await,
        PackageCommand::Add {
            dir,
            binary,
            project,
            replace,
            yes,
        } => {
            let manifest = install::add(&ctx.paths, &dir, binary.as_deref(), project, replace)
                .map_err(|e| install_err(&e))?;
            let trusted = approve(ctx, &manifest.name, yes)?;
            let daemon = reload_running(ctx).await;
            if ctx.json {
                output::print_json(&json!({
                    "name": manifest.name,
                    "version": manifest.version,
                    "trusted": trusted,
                    "daemon": daemon,
                }));
            } else {
                out!("Installed {} {}.", manifest.name, manifest.version);
                if !trusted {
                    out!(
                        "It will not run until you approve it: `vett package trust {}`.",
                        manifest.name
                    );
                }
                report(daemon);
            }
            Ok(())
        }
        PackageCommand::Remove { name, purge } => {
            install::remove(&ctx.paths, &name, purge).map_err(|e| install_err(&e))?;
            let daemon = reload_running(ctx).await;
            if ctx.json {
                output::print_json(&json!({ "name": name, "purged": purge, "daemon": daemon }));
            } else {
                out!("Removed {name}.");
                if !purge {
                    out!(
                        "Its files stay in {}.",
                        ctx.paths.packages_dir().join(&name).display()
                    );
                }
                report(daemon);
            }
            Ok(())
        }
        PackageCommand::Trust { name, yes, revoke } => {
            if revoke {
                let had = vett_host::trust::TrustStore::load(ctx.paths.package_trust_file())
                    .and_then(|mut t| t.forget(&name))
                    .map_err(|e| file_err(&e))?;
                if !had {
                    return Err(ErrorBody::new(
                        ErrorCode::NotFound,
                        format!("package `{name}` is not approved"),
                    )
                    .with_hint("see `vett package list`"));
                }
            } else if !approve(ctx, &name, yes)? {
                return Err(
                    ErrorBody::new(ErrorCode::Usage, "not approved; nothing was changed")
                        .with_hint("pass --yes to approve without asking"),
                );
            }
            let daemon = reload_running(ctx).await;
            if ctx.json {
                output::print_json(&json!({ "name": name, "trusted": !revoke, "daemon": daemon }));
            } else {
                out!(
                    "{} {name}.",
                    if revoke {
                        "Revoked approval of"
                    } else {
                        "Approved"
                    }
                );
                report(daemon);
            }
            Ok(())
        }
        PackageCommand::Reload => match ctx.plain_client.reload_packages().await {
            Ok(dto) => {
                print(ctx.json, &dto);
                Ok(())
            }
            Err(e) => Err(e.into()),
        },
    }
}

/// Shows what approving `name` means and records it if the person agrees. `false` when they
/// did not (or cannot be asked).
fn approve(ctx: &Ctx, name: &str, yes: bool) -> Result<bool, ErrorBody> {
    let (manifest, grant, hash) =
        install::pending_approval(&ctx.paths, name).map_err(|e| install_err(&e))?;
    if !ctx.json {
        let permissions: Vec<&str> = grant.caps.names().collect();
        let mut extra = String::new();
        for program in &grant.exec {
            let _ = write!(extra, "\n  may have vett run: {program}");
        }
        for plugin in &grant.plugins {
            let _ = write!(extra, "\n  vett starts: {plugin}");
        }
        for package in &grant.depends {
            let _ = write!(extra, "\n  works with: {package}");
        }
        for added in &grant.adds {
            let _ = write!(extra, "\n  adds: {added}");
        }
        eprintln!(
            "{} {}\n  binary: {}\n  sha256: {hash}\n  may ask vett for: {}{extra}\n\
             This program is not sandboxed: it runs as you and can do anything you can.\n\
             The permissions only limit what it may ask vett to do.",
            manifest.name,
            manifest.version,
            ctx.paths
                .packages_dir()
                .join(name)
                .join(&manifest.binary)
                .display(),
            if permissions.is_empty() {
                "nothing".to_owned()
            } else {
                permissions.join(", ")
            },
        );
    }
    if !yes {
        let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        let agreed = !ctx.json
            && terminal
            && dialoguer::Confirm::new()
                .with_prompt("Run it?")
                .default(false)
                .interact_opt()
                .ok()
                .flatten()
                .unwrap_or(false);
        if !agreed {
            return Ok(false);
        }
    }
    install::approve(&ctx.paths, name, &hash, &grant).map_err(|e| install_err(&e))?;
    Ok(true)
}

/// Tells a running daemon to reload. Never starts one.
async fn reload_running(ctx: &Ctx) -> &'static str {
    match ctx.plain_client.reload_packages().await {
        Ok(_) => "reloaded",
        Err(vett_client::ClientError::DaemonUnavailable { .. }) => "not_running",
        // It watches the files and catches up by itself.
        Err(_) => "watching",
    }
}

fn report(daemon: &str) {
    if daemon == "not_running" {
        out!("The daemon is not running; it loads packages when it starts.");
    }
}

async fn list(ctx: &Ctx) -> CmdResult {
    let dto = match ctx.plain_client.packages().await {
        Ok(dto) => dto,
        Err(vett_client::ClientError::DaemonUnavailable { .. }) => {
            install::list(&ctx.paths).map_err(|e| file_err(&e))?
        }
        Err(e) => return Err(e.into()),
    };
    print(ctx.json, &dto);
    Ok(())
}

fn state_name(state: PackageState) -> &'static str {
    match state {
        PackageState::Running => "running",
        PackageState::Starting => "starting",
        PackageState::NeedsApproval => "needs approval",
        PackageState::Failed => "failed",
        PackageState::Disabled => "disabled",
        PackageState::Broken => "broken",
        PackageState::Ready => "approved",
    }
}

fn print(json: bool, dto: &PackagesDto) {
    if json {
        return output::print_json(dto);
    }
    if dto.packages.is_empty() {
        out!("No packages. Install one with `vett package add <dir>`.");
    } else {
        let mut t = output::table(&["PACKAGE", "VERSION", "STATE", "PERMISSIONS", "PROJECTS"]);
        for p in &dto.packages {
            let or = |v: &[String], none: &str| {
                if v.is_empty() {
                    none.to_owned()
                } else {
                    v.join(",")
                }
            };
            t.add_row(vec![
                p.name.clone(),
                p.version.clone(),
                state_name(p.state).to_owned(),
                or(&p.permissions, "-"),
                or(&p.projects, "all"),
            ]);
        }
        out!("{t}");
    }
    for p in &dto.packages {
        if let Some(e) = &p.error {
            out!("{}: {e}", p.name);
        }
    }
    for d in &dto.diagnostics {
        out!("warning: {d}");
    }
}
