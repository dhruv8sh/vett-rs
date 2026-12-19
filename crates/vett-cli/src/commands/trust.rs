//! `vett trust`: review a project's `.vett/` packages and grant them capabilities.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vett_api::{ErrorBody, ErrorCode, ScriptDiagnosticDto};
use vett_engine::{Caps, Source};
use vett_lua::trust::PROJECT_DIR;
use vett_lua::{TrustEntry, TrustStatus, TrustStore};

use super::CmdResult;
use crate::cli::TrustArgs;
use crate::ctx::Ctx;
use crate::output;

/// The root of the git repository containing `dir`, else `dir` itself.
pub fn repo_root(dir: &Path) -> PathBuf {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--show-toplevel"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| dir.to_owned())
}

/// Parses `--grant`: comma-separated capability or group names, strictly. `none` grants
/// nothing beyond the project ceiling (read-only).
pub fn parse_grant(s: &str) -> Result<Caps, ErrorBody> {
    let names: Vec<&str> = s
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    if names.is_empty() || names == ["none"] {
        return Ok(Caps::empty());
    }
    Caps::parse_all(&names).map_err(|e| {
        let all: Vec<&str> = vett_engine::caps::CAP_NAMES
            .iter()
            .map(|(n, _)| *n)
            .collect();
        ErrorBody::new(ErrorCode::Usage, e.to_string()).with_hint(format!(
            "capabilities: {}; groups: read, write, all; or none",
            all.join(", ")
        ))
    })
}

/// One package of the project, as `vett trust` shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PackageView {
    pub dir: String,
    pub name: String,
    pub version: String,
    pub declared: Vec<String>,
    pub confirm_free: Vec<String>,
    pub overrides: Vec<String>,
    /// Plugin name and the program it starts.
    pub plugins: BTreeMap<String, Vec<String>>,
    /// Programs `vett.exec` would need allowed: the package declares `exec`.
    pub needs_exec: bool,
    pub tabs: Vec<String>,
    pub commands: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Shown {
    root: String,
    /// `trusted`, `untrusted`, `changed` or `no_packages`.
    status: &'static str,
    hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    trusted_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    granted: Option<TrustEntry>,
    packages: Vec<PackageView>,
    /// Files in `.vett/` outside packages: covered by the hash, never loaded.
    other_files: Vec<String>,
    diagnostics: Vec<ScriptDiagnosticDto>,
}

#[derive(Debug, Serialize)]
struct Changed {
    root: String,
    /// `granted` or `revoked`.
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<TrustEntry>,
    /// `reloaded`, `not_running` or the error.
    daemon: String,
}

#[derive(Debug, Serialize)]
struct Listed {
    root: String,
    /// `trusted`, `changed` or `missing` (the project or its `.vett/` is gone).
    status: &'static str,
    entry: TrustEntry,
}

pub async fn run(ctx: &Ctx, args: TrustArgs) -> CmdResult {
    let store_path = ctx.paths.trust_file();
    if args.list {
        return list(ctx, &store_path);
    }
    let root = match &args.path {
        Some(p) => p.clone(),
        None => repo_root(&super::cwd()?),
    };
    let root = root
        .canonicalize()
        .map_err(|e| ErrorBody::new(ErrorCode::NotFound, format!("{}: {e}", root.display())))?;
    let mut store = TrustStore::load(&store_path).map_err(trust_err)?;
    if args.revoke {
        let was = store.revoke(&root).map_err(trust_err)?;
        if !was {
            return Err(ErrorBody::new(
                ErrorCode::NotFound,
                format!("{} is not trusted", root.display()),
            )
            .with_hint("see trusted projects with `vett trust --list`"));
        }
        store.save().map_err(trust_err)?;
        let daemon = reload(ctx).await;
        changed(ctx.json, &root, "revoked", None, daemon);
        return Ok(());
    }
    let shown = show(&root, &store).await?;
    if args.grant.is_none() && args.allow_exec.is_empty() {
        print_shown(ctx.json, &shown);
        return Ok(());
    }
    let caps = parse_grant(args.grant.as_deref().unwrap_or("none"))?;
    let exec: Vec<String> = args.allow_exec.clone();
    if let Some(bad) = exec
        .iter()
        .find(|p| p.is_empty() || p.contains('/') || p.contains(char::is_whitespace))
    {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            format!("`--allow-exec {bad}`: give a program name, not a path or command line"),
        ));
    }
    if shown.status == "no_packages" {
        return Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!(
                "{} has no packages in {PROJECT_DIR}/lua to trust",
                root.display()
            ),
        ));
    }
    let errors: Vec<&ScriptDiagnosticDto> = shown
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .collect();
    if !errors.is_empty() {
        if !ctx.json {
            for d in &errors {
                eprintln!("{}", super::lua::diag_line(d));
            }
        }
        return Err(ErrorBody::new(
            ErrorCode::Invalid,
            format!(
                "{} problem(s) in {}/{PROJECT_DIR}: only a tree of valid packages can be trusted",
                errors.len(),
                root.display()
            ),
        )
        .with_hint("fix them (see `vett lua check .vett/lua`), then run `vett trust` again"));
    }
    let summary = grant_summary(&root, &shown.packages, caps, &exec);
    if !args.yes {
        confirm(ctx.json, &summary)?;
    } else if !ctx.json {
        eprintln!("{summary}");
    }
    let entry = store.trust(&root, caps, exec).map_err(trust_err)?;
    store.save().map_err(trust_err)?;
    let daemon = reload(ctx).await;
    changed(ctx.json, &root, "granted", Some(entry), daemon);
    Ok(())
}

fn trust_err(e: vett_lua::TrustError) -> ErrorBody {
    match e {
        vett_lua::TrustError::NothingToTrust(p) => ErrorBody::new(
            ErrorCode::NotFound,
            format!("{} has no {PROJECT_DIR} directory to trust", p.display()),
        ),
        other => ErrorBody::internal(other.to_string()),
    }
}

/// Asks on a terminal; refuses off one.
fn confirm(json: bool, summary: &str) -> Result<(), ErrorBody> {
    if json || !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "not on a terminal: pass --yes to trust without asking",
        )
        .with_hint(summary.lines().next().unwrap_or_default().to_owned()));
    }
    eprintln!("{summary}");
    let yes = dialoguer::Confirm::new()
        .with_prompt("Trust this tree?")
        .default(false)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false);
    if yes {
        Ok(())
    } else {
        Err(ErrorBody::new(
            ErrorCode::Usage,
            "cancelled; trust was not changed",
        ))
    }
}

/// What the person is about to grant, and what each package would get.
pub fn grant_summary(root: &Path, pkgs: &[PackageView], caps: Caps, exec: &[String]) -> String {
    let ceiling = Source::Project {
        root: std::sync::Arc::from(root),
    }
    .default_ceiling()
        | caps;
    let names = |c: Caps| {
        let v: Vec<&str> = c.names().collect();
        if v.is_empty() {
            "nothing".to_owned()
        } else {
            v.join(", ")
        }
    };
    let mut s = format!(
        "Trusting {}/{PROJECT_DIR} as it is now.\n  grants: {} (beyond read-only)\n  exec: {}\n",
        root.display(),
        names(caps),
        if exec.is_empty() {
            "no programs".to_owned()
        } else {
            exec.join(", ")
        }
    );
    for p in pkgs {
        let declared = Caps::parse_all(&p.declared).unwrap_or_default();
        let _ = write!(
            s,
            "  {} {}: gets {}",
            p.name,
            p.version,
            names(declared & ceiling)
        );
        let denied = declared - ceiling;
        if !denied.is_empty() {
            let _ = write!(s, "; denied {}", names(denied));
        }
        if !p.plugins.is_empty() {
            let progs: Vec<String> = p
                .plugins
                .iter()
                .map(|(n, cmd)| format!("{n} ({})", cmd.first().cloned().unwrap_or_default()))
                .collect();
            let _ = write!(s, "; plugins {}", progs.join(", "));
        }
        s.push('\n');
    }
    s.push_str("Any later change to the tree withdraws trust until you run `vett trust` again.");
    s
}

/// Files in `.vett/` that are not inside `.vett/lua/<package>/`.
fn other_files(vett_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(vett_dir.to_owned(), String::new())];
    while let Some((d, prefix)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let is_dir = ent.file_type().is_ok_and(|t| t.is_dir());
            let in_package = rel.strip_prefix("lua/").is_some_and(|r| {
                vett_dir
                    .join("lua")
                    .join(r.split('/').next().unwrap_or(""))
                    .join("init.luau")
                    .is_file()
            });
            if in_package {
                continue;
            }
            if is_dir {
                stack.push((ent.path(), rel));
            } else {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

async fn show(root: &Path, store: &TrustStore) -> Result<Shown, ErrorBody> {
    let vett_dir = root.join(PROJECT_DIR);
    let lua_dir = vett_dir.join("lua");
    let hash = vett_lua::tree_hash(&vett_dir).map_err(trust_err)?;
    let dirs = if lua_dir.is_dir() {
        super::lua::package_dirs(&lua_dir)?
    } else {
        Vec::new()
    };
    let mut diagnostics: Vec<ScriptDiagnosticDto> = dirs
        .iter()
        .flat_map(|d| vett_lua::check_package(d))
        .map(|d| super::lua::diag_dto(&d, "check"))
        .collect();
    let others = other_files(&vett_dir);
    for f in others.iter().filter(|f| f.starts_with("lua/")) {
        diagnostics.push(ScriptDiagnosticDto {
            source: "trust".into(),
            package: None,
            file: Some(format!("{PROJECT_DIR}/{f}")),
            line: None,
            message: "not part of a package (packages are .vett/lua/<name>/init.luau)".into(),
            severity: "error".into(),
        });
    }
    let mut packages = Vec::new();
    if !dirs.is_empty() && diagnostics.iter().all(|d| d.severity != "error") {
        let host = super::lua::inspect(&dirs).await?;
        diagnostics.extend(
            host.diagnostics()
                .iter()
                .map(|d| super::lua::diag_dto(d, "load")),
        );
        for p in host.packages() {
            packages.push(PackageView {
                dir: p.location.clone(),
                name: p.name,
                version: p.version.to_string(),
                declared: p.declared.names().map(str::to_owned).collect(),
                confirm_free: p.confirm_free,
                overrides: p.overrides.iter().map(ToString::to_string).collect(),
                plugins: p.plugins.into_iter().map(|(k, v)| (k, v.cmd)).collect(),
                needs_exec: p.declared.contains(Caps::EXEC),
                tabs: p.tabs,
                commands: p.commands,
            });
        }
    }
    let (status, trusted_hash, granted) = match store.check(root).map_err(trust_err)? {
        _ if dirs.is_empty() => ("no_packages", None, store.entry(root).cloned()),
        TrustStatus::Trusted(e) => ("trusted", None, Some(e)),
        TrustStatus::Untrusted => ("untrusted", None, None),
        TrustStatus::Changed { trusted, .. } => {
            ("changed", Some(trusted), store.entry(root).cloned())
        }
    };
    Ok(Shown {
        root: root.display().to_string(),
        status,
        hash,
        trusted_hash,
        granted,
        packages,
        other_files: others,
        diagnostics,
    })
}

fn print_shown(json: bool, s: &Shown) {
    if json {
        return output::print_json(s);
    }
    let status = match s.status {
        "trusted" => "trusted (the tree matches the grant)".to_owned(),
        "untrusted" => "not trusted: its packages do not load".to_owned(),
        "changed" => {
            "changed since trusted: its packages do not load until you trust it again".to_owned()
        }
        _ => format!("no packages in {PROJECT_DIR}/lua"),
    };
    out!("{}: {status}", s.root);
    out!("  hash: {}", s.hash);
    if let Some(t) = &s.trusted_hash {
        out!("  trusted hash: {t}");
    }
    if let Some(g) = &s.granted {
        let caps: Vec<&str> = g.caps.names().collect();
        out!(
            "  granted: {}; exec: {}",
            if caps.is_empty() {
                "read-only".to_owned()
            } else {
                caps.join(", ")
            },
            if g.exec.is_empty() {
                "-".to_owned()
            } else {
                g.exec.join(", ")
            }
        );
    }
    for p in &s.packages {
        out!("");
        out!("  {} {}", p.name, p.version);
        out!("    caps: {}", or_dash(&p.declared));
        if !p.confirm_free.is_empty() {
            out!(
                "    runs unattended without asking: {}",
                p.confirm_free.join(", ")
            );
        }
        if !p.overrides.is_empty() {
            out!("    overrides: {}", p.overrides.join(", "));
        }
        for (name, cmd) in &p.plugins {
            out!("    plugin {name}: {}", cmd.join(" "));
        }
        if p.needs_exec {
            out!("    runs programs (exec): allow each with --allow-exec <program>");
        }
        out!(
            "    tabs: {}; commands: {}",
            or_dash(&p.tabs),
            or_dash(&p.commands)
        );
    }
    if !s.other_files.is_empty() {
        out!("");
        out!(
            "  other files (hashed, never loaded): {}",
            s.other_files.join(", ")
        );
    }
    for d in &s.diagnostics {
        out!("{}", super::lua::diag_line(d));
    }
    if s.status != "no_packages" && s.status != "trusted" {
        out!("");
        out!("Trust it with `vett trust --grant <caps>` (or `--grant none` for read-only).");
    }
}

fn or_dash(v: &[String]) -> String {
    if v.is_empty() {
        "-".to_owned()
    } else {
        v.join(", ")
    }
}

/// Tells a running daemon to load packages again. Never starts one.
async fn reload(ctx: &Ctx) -> String {
    match ctx.plain_client.reload_scripts().await {
        Ok(_) => "reloaded".to_owned(),
        Err(vett_client::ClientError::DaemonUnavailable { .. }) => "not_running".to_owned(),
        Err(e) => e.to_string(),
    }
}

fn changed(
    json: bool,
    root: &Path,
    action: &'static str,
    entry: Option<TrustEntry>,
    daemon: String,
) {
    let c = Changed {
        root: root.display().to_string(),
        action,
        entry,
        daemon,
    };
    if json {
        output::print_json(&c);
        return;
    }
    match &c.entry {
        Some(e) => out!(
            "Trusted {} (hash {}).",
            c.root,
            &e.hash[..12.min(e.hash.len())]
        ),
        None => out!("Revoked trust in {}.", c.root),
    }
    match c.daemon.as_str() {
        "reloaded" => out!("The daemon reloaded its packages."),
        "not_running" => out!("The daemon is not running; it reads trust when it starts."),
        other => eprintln!("warning: the daemon did not reload: {other}"),
    }
}

#[derive(Deserialize)]
struct StoreFile {
    #[serde(default)]
    projects: BTreeMap<String, TrustEntry>,
}

fn list(ctx: &Ctx, path: &Path) -> CmdResult {
    let projects = match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice::<StoreFile>(&bytes)
                .map_err(|e| ErrorBody::internal(format!("{}: {e}", path.display())))?
                .projects
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(ErrorBody::internal(format!("{}: {e}", path.display()))),
    };
    let store = TrustStore::load(path).map_err(trust_err)?;
    let listed: Vec<Listed> = projects
        .into_iter()
        .map(|(root, entry)| {
            let status = match store.check(Path::new(&root)) {
                Ok(TrustStatus::Trusted(_)) => "trusted",
                Ok(TrustStatus::Changed { .. }) => "changed",
                _ => "missing",
            };
            Listed {
                root,
                status,
                entry,
            }
        })
        .collect();
    if ctx.json {
        output::print_json(&listed);
        return Ok(());
    }
    if listed.is_empty() {
        out!("No trusted projects.");
        return Ok(());
    }
    let mut t = output::table(&["PROJECT", "STATUS", "GRANTED", "EXEC"]);
    for l in &listed {
        let caps: Vec<&str> = l.entry.caps.names().collect();
        t.add_row(vec![
            l.root.clone(),
            l.status.to_owned(),
            if caps.is_empty() {
                "read-only".to_owned()
            } else {
                caps.join(",")
            },
            or_dash(&l.entry.exec),
        ]);
    }
    out!("{t}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_parse_strictly_with_suggestions() {
        assert_eq!(parse_grant("none").unwrap(), Caps::empty());
        assert_eq!(parse_grant("exec, ui").unwrap(), Caps::EXEC | Caps::UI);
        assert!(parse_grant("write").unwrap().contains(Caps::FS_WRITE));
        let e = parse_grant("exce").unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(e.message.contains("did you mean `exec`"), "{}", e.message);
        assert!(e.hint.unwrap().contains("forge_read"));
    }

    #[test]
    fn summary_shows_what_each_package_gets_and_is_denied() {
        let p = PackageView {
            dir: "/x".into(),
            name: "tools".into(),
            version: "1.0.0".into(),
            declared: vec!["fs_read".into(), "exec".into(), "agent".into()],
            confirm_free: vec![],
            overrides: vec![],
            plugins: BTreeMap::from([("jira".into(), vec!["vett-jira".into()])]),
            needs_exec: true,
            tabs: vec![],
            commands: vec![],
        };
        let s = grant_summary(Path::new("/repo"), &[p], Caps::EXEC, &["make".into()]);
        assert!(s.contains("grants: exec"), "{s}");
        assert!(s.contains("exec: make"), "{s}");
        assert!(
            s.contains("tools 1.0.0: gets fs_read, exec; denied agent"),
            "{s}"
        );
        assert!(s.contains("plugins jira (vett-jira)"), "{s}");
    }

    #[test]
    fn repo_root_falls_back_to_the_directory() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(repo_root(d.path()), d.path());
    }
}
