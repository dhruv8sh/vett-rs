//! `vett package`: install, approve and manage package executables.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::IsTerminal;
use std::path::Path;

use serde_json::json;
use vett_api::{ErrorBody, ErrorCode, PackageState, PackagesDto};
use vett_host::files::{self, Manifest, RootConfig};
use vett_host::install::{self, Checksums, InstallError};
use vett_host::registry::{Index, Origin, Origins, Registry, is_newer};
use vett_host::trust::{Grant, hash_file};
use vett_sdk::protocol::PROTOCOL_VERSION;

use super::CmdResult;
use super::registry::{self, Fetched, Source};
use crate::cli::{PackageAddArgs, PackageCommand};
use crate::ctx::Ctx;
use crate::output;

fn install_err(e: &InstallError) -> ErrorBody {
    let body = |code, hint: &str| ErrorBody::new(code, e.to_string()).with_hint(hint.to_owned());
    match e {
        InstallError::Unknown(_) => body(ErrorCode::NotFound, "see `vett package list`"),
        InstallError::Exists(_) => body(ErrorCode::Conflict, "pass --replace to install over it"),
        InstallError::Unconfirmed(_) => body(
            ErrorCode::Refused,
            "pass --sha256 with the checksum its author gives; for a program you built yourself, \
             `sha256sum` prints it",
        ),
        InstallError::Mismatch { .. } => body(
            ErrorCode::Refused,
            "this is not the program that checksum is for; nothing was approved",
        ),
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
        PackageCommand::Search { registry } => search(ctx, registry.as_deref()).await,
        PackageCommand::Add(args) => add(ctx, args).await,
        PackageCommand::Update { names, check, yes } => update(ctx, names, check, yes).await,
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
        PackageCommand::Trust {
            name,
            sha256,
            yes,
            revoke,
        } => {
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
            } else {
                if !sha256.is_empty() {
                    install::confirm(&ctx.paths, &name, &checksums(&sha256)?)
                        .map_err(|e| install_err(&e))?;
                }
                if approve(ctx, &name, yes)? {
                    return done_trusting(ctx, &name, true).await;
                }
                return Err(
                    ErrorBody::new(ErrorCode::Usage, "not approved; nothing was changed")
                        .with_hint("pass --yes to approve without asking"),
                );
            }
            done_trusting(ctx, &name, false).await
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

async fn done_trusting(ctx: &Ctx, name: &str, trusted: bool) -> CmdResult {
    let daemon = reload_running(ctx).await;
    if ctx.json {
        output::print_json(&json!({ "name": name, "trusted": trusted, "daemon": daemon }));
    } else {
        let what = if trusted {
            "Approved"
        } else {
            "Revoked approval of"
        };
        out!("{what} {name}.");
        report(daemon);
    }
    Ok(())
}

fn checksums(given: &[String]) -> Result<Checksums, ErrorBody> {
    Checksums::parse(given).map_err(usage)
}

fn usage(message: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Usage, message)
}

/// Fetches what `add` names in a registry. Its checksum was confirmed when this returns.
async fn fetch(ctx: &Ctx, args: &PackageAddArgs) -> Result<Fetched, ErrorBody> {
    let name = &args.package;
    if args.binary.is_some() {
        return Err(usage(
            "--binary goes with a directory, written as a path (`./name`)",
        ));
    }
    files::check_name(name).map_err(usage)?;
    // Before a long download or build.
    if !args.replace && ctx.paths.packages_dir().join(name).exists() {
        return Err(install_err(&InstallError::Exists(name.clone())));
    }
    let from = registry::chosen(ctx, args.registry.as_deref())?;
    if let Some(rev) = &args.rev {
        // No index vouches for it, so the person has to.
        let [sha256] = args.sha256.as_slice() else {
            return Err(
                usage("--rev needs one --sha256: the checksum of the source there")
                    .with_hint("`cargo xtask source-sum` in a checkout of the registry prints it"),
            );
        };
        checksums(&args.sha256)?;
        if rev.is_empty() || rev.starts_with(['-', '+']) || rev.contains(':') {
            return Err(usage("--rev is a commit, tag or branch"));
        }
        let source = Source {
            rev: rev.clone(),
            sha256: sha256.trim().to_owned(),
        };
        return registry::from_source(ctx, &from, name, &source).await;
    }
    if !args.sha256.is_empty() {
        return Err(usage(
            "--sha256 goes with a directory or --rev: the registry's index has the checksum",
        ));
    }
    let index = registry::index(ctx, &from).await?;
    if args.from_source {
        registry::from_source(ctx, &from, name, &source_of(&from, &index, name)?).await
    } else {
        registry::built(ctx, &from, &index, name).await
    }
}

/// The source the index vouches for.
fn source_of(from: &Registry, index: &Index, name: &str) -> Result<Source, ErrorBody> {
    let listed = registry::listed(from, index, name)?;
    Ok(Source {
        rev: listed.commit.clone(),
        sha256: listed.source_sha256.clone(),
    })
}

async fn add(ctx: &Ctx, args: PackageAddArgs) -> CmdResult {
    let yes = args.yes;
    let manifest = if is_path(&args.package) {
        if args.from_source || args.registry.is_some() {
            return Err(usage(
                "a directory is installed as it is: --from-source and --registry go with a name",
            ));
        }
        install::add(
            &ctx.paths,
            &files::expand_home(&args.package),
            args.binary.as_deref(),
            args.project,
            args.replace,
            &checksums(&args.sha256)?,
            None,
        )
        .map_err(|e| install_err(&e))?
    } else {
        let fetched = fetch(ctx, &args).await?;
        place(ctx, &fetched, args.project, args.replace)?;
        fetched.manifest
    };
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

/// Shows what approving `name` means and records it if the person agrees. `false` when they
/// did not (or cannot be asked).
fn approve(ctx: &Ctx, name: &str, yes: bool) -> Result<bool, ErrorBody> {
    let (manifest, grant, hash) =
        install::pending_approval(&ctx.paths, name).map_err(|e| install_err(&e))?;
    let binary = ctx.paths.packages_dir().join(name).join(&manifest.binary);
    if !agree(ctx, &manifest, &grant, &hash, &binary, yes) {
        return Ok(false);
    }
    install::approve(&ctx.paths, name, &hash, &grant).map_err(|e| install_err(&e))?;
    Ok(true)
}

/// Shows what running the package means, and asks unless `yes`.
fn agree(
    ctx: &Ctx,
    manifest: &Manifest,
    grant: &Grant,
    hash: &str,
    binary: &Path,
    yes: bool,
) -> bool {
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
            binary.display(),
            if permissions.is_empty() {
                "nothing".to_owned()
            } else {
                permissions.join(", ")
            },
        );
    }
    yes || can_ask(ctx)
        && dialoguer::Confirm::new()
            .with_prompt("Run it?")
            .default(false)
            .interact_opt()
            .ok()
            .flatten()
            .unwrap_or(false)
}

fn can_ask(ctx: &Ctx) -> bool {
    !ctx.json && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// A package is a directory only when written as a path, so a directory that happens to have
/// a registry package's name is never installed in its place.
fn is_path(package: &str) -> bool {
    package.starts_with(['.', '~']) || package.contains('/')
}

/// Installs what was fetched. It still needs approval.
fn place(
    ctx: &Ctx,
    fetched: &Fetched,
    projects: Vec<String>,
    replace: bool,
) -> Result<(), ErrorBody> {
    install::add(
        &ctx.paths,
        &fetched.source,
        Some(&fetched.binary),
        projects,
        replace,
        &fetched.sums,
        Some(fetched.from.clone()),
    )
    .map(|_| ())
    .map_err(|e| install_err(&e))
}

async fn search(ctx: &Ctx, named: Option<&str>) -> CmdResult {
    let from = registry::chosen(ctx, named)?;
    let index = registry::index(ctx, &from).await?;
    if ctx.json {
        output::print_json(&index);
        return Ok(());
    }
    let installed = install::list(&ctx.paths).map_err(|e| file_err(&e))?;
    let mut t = output::table(&["PACKAGE", "VERSION", "INSTALLED", "DESCRIPTION"]);
    for (name, listed) in &index.packages {
        let here = installed.packages.iter().find(|p| &p.name == name);
        t.add_row(vec![
            name.clone(),
            listed.version.to_string(),
            here.map_or_else(|| "-".to_owned(), |p| p.version.clone()),
            listed.description.clone(),
        ]);
    }
    out!("{t}");
    Ok(())
}

/// What became of one package in an update.
enum Updated {
    Current,
    Newer(String),
    Done(String),
    Declined,
}

async fn update(ctx: &Ctx, names: Vec<String>, check: bool, yes: bool) -> CmdResult {
    // Without an answer nothing could be approved, and the packages would stop.
    if !check && !yes && !can_ask(ctx) {
        return Err(
            ErrorBody::new(ErrorCode::Usage, "updating packages needs your approval")
                .with_hint("pass --yes to approve without asking, or --check to only look"),
        );
    }
    let known = Origins::load(&ctx.paths)
        .map_err(|e| file_err(&e))?
        .packages;
    let listed = RootConfig::load(&ctx.paths)
        .map_err(|e| file_err(&e))?
        .packages;
    let all = names.is_empty();
    let names = if all {
        known
            .keys()
            .filter(|n| known[*n].registry.is_some() && listed.iter().any(|p| &p.name == *n))
            .cloned()
            .collect()
    } else {
        names
    };
    let mut indexes: BTreeMap<String, Index> = BTreeMap::new();
    let (mut report_json, mut failed, mut changed) = (Vec::new(), 0_u32, false);
    for name in &names {
        let result = match known.get(name) {
            Some(origin) if listed.iter().any(|p| &p.name == name) => {
                update_one(ctx, name, origin, &mut indexes, check, yes).await
            }
            Some(_) => Err(install_err(&InstallError::Unknown(name.clone()))),
            None => Err(registry::invalid(format!(
                "`{name}` did not come from a registry"
            ))),
        };
        let (state, text) = match result {
            Ok(Updated::Current) => ("current", "up to date".to_owned()),
            Ok(Updated::Newer(v)) => ("available", format!("{v} is available")),
            Ok(Updated::Done(v)) => {
                changed = true;
                ("updated", format!("updated to {v}"))
            }
            Ok(Updated::Declined) => ("declined", "left as it was".to_owned()),
            Err(e) => {
                failed += 1;
                let hint = e.hint.map(|h| format!(" ({h})")).unwrap_or_default();
                ("failed", format!("{}{hint}", e.message))
            }
        };
        if ctx.json {
            report_json.push(json!({ "name": name, "state": state, "detail": text }));
        } else {
            out!("{name}: {text}");
        }
    }
    let daemon = if changed {
        reload_running(ctx).await
    } else {
        "unchanged"
    };
    if ctx.json {
        output::print_json(&json!({ "packages": report_json, "daemon": daemon }));
    } else if names.is_empty() {
        out!("No packages from a registry are installed.");
    }
    if failed > 0 {
        // What failed is printed above.
        output::set_exit_code(ErrorCode::Unavailable.exit_code());
    }
    Ok(())
}

async fn update_one(
    ctx: &Ctx,
    name: &str,
    origin: &Origin,
    indexes: &mut BTreeMap<String, Index>,
    check: bool,
    yes: bool,
) -> Result<Updated, ErrorBody> {
    let Some(source) = &origin.registry else {
        return Err(registry::invalid("it did not come from a registry"));
    };
    let dir = ctx.paths.packages_dir().join(name);
    let ours = origin
        .programs
        .iter()
        .all(|(program, sum)| hash_file(&dir.join(program)).is_ok_and(|h| &h == sum));
    if !ours {
        return Err(
            registry::invalid("its program is not the one vett installed, so it stays").with_hint(
                format!("`vett package add {name} --replace` takes the registry's"),
            ),
        );
    }
    let from = Registry::parse(&source.name).map_err(registry::invalid)?;
    if !indexes.contains_key(&source.name) {
        let index = registry::index(ctx, &from).await?;
        indexes.insert(source.name.clone(), index);
    }
    let index = &indexes[&source.name];
    // One the registry no longer has stays as it is.
    let Some(listed) = index.packages.get(name) else {
        return Ok(Updated::Current);
    };
    // Built for another vett, it cannot run in this one, whatever its version.
    let speaks = source.protocol == PROTOCOL_VERSION;
    if speaks && !is_newer(&listed.version, &origin.version) {
        return Ok(Updated::Current);
    }
    if check {
        return Ok(Updated::Newer(listed.version.to_string()));
    }
    let fetched = if source.from_source {
        registry::from_source(ctx, &from, name, &source_of(&from, index, name)?).await?
    } else {
        registry::built(ctx, &from, index, name).await?
    };
    // Asked before anything is replaced: declining leaves the approved version running.
    let grant = Grant::of(&fetched.source, &fetched.manifest).map_err(registry::invalid)?;
    let hash = &fetched.hash;
    if !agree(ctx, &fetched.manifest, &grant, hash, &fetched.binary, yes) {
        return Ok(Updated::Declined);
    }
    place(ctx, &fetched, Vec::new(), true)?;
    install::approve(&ctx.paths, name, hash, &grant).map_err(|e| install_err(&e))?;
    Ok(Updated::Done(fetched.manifest.version.clone()))
}

/// Offers the registry's default packages when none are installed. Returns what `vett setup`
/// says about it; a registry that cannot be reached does not fail the setup.
pub async fn offer_defaults(ctx: &Ctx, interactive: bool) -> Result<Option<String>, ErrorBody> {
    let root = RootConfig::load(&ctx.paths).map_err(|e| file_err(&e))?;
    if !root.packages.is_empty() {
        return Ok(None);
    }
    let later = "vett's tabs come from packages: see `vett package search`";
    if !interactive {
        return Ok(Some(format!("packages: none installed; {later}")));
    }
    let from = registry::chosen(ctx, None)?;
    let index = match registry::index(ctx, &from).await {
        Ok(index) => index,
        Err(e) => return Ok(Some(format!("packages: skipped ({}); {later}", e.message))),
    };
    out!("Packages {from} suggests (not sandboxed: they run as you):");
    for name in &index.default {
        if let Some(p) = index.packages.get(name) {
            out!("  {name} {}: {}", p.version, p.description);
        }
    }
    let agreed = dialoguer::Confirm::new()
        .with_prompt("Install and approve them?")
        .default(true)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false);
    if !agreed {
        return Ok(Some(format!("packages: skipped; {later}")));
    }
    let mut problems = Vec::new();
    for name in &index.default {
        let done = match registry::built(ctx, &from, &index, name).await {
            Ok(fetched) => {
                place(ctx, &fetched, Vec::new(), false).and_then(|()| approve(ctx, name, true))
            }
            Err(e) => Err(e),
        };
        if let Err(e) = done {
            problems.push(format!("{name}: {}", e.message));
        }
    }
    reload_running(ctx).await;
    Ok(Some(if problems.is_empty() {
        "packages: installed".to_owned()
    } else {
        format!("packages: {}", problems.join("; "))
    }))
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
        out!("No packages. `vett package search` lists what there is.");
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
