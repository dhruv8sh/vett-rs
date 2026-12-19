//! `vett lua check|list|reload|sync|test`: Luau packages, locally and in the daemon.

pub mod fakes;
pub mod harness;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use vett_api::{ErrorBody, ErrorCode, ScriptDiagnosticDto, ScriptsDto};
use vett_lua::{DirFiles, EmbeddedFiles, Host, Limits, PackageFiles};

use super::CmdResult;
use crate::cli::LuaCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: LuaCommand) -> CmdResult {
    match command {
        LuaCommand::Check { paths } => check(ctx, &paths).await,
        LuaCommand::List => list(ctx).await,
        LuaCommand::Reload => reload(ctx).await,
        LuaCommand::Sync { dry_run, force } => sync(ctx, dry_run, force),
        LuaCommand::Test { paths } => harness::run(ctx, &paths).await,
    }
}

#[derive(Debug, Serialize)]
struct SyncReport {
    dir: String,
    dry_run: bool,
    actions: Vec<String>,
}

fn sync(ctx: &Ctx, dry_run: bool, force: Vec<String>) -> CmdResult {
    let dir = ctx.paths.lua_dir();
    let names = vett_packages::names();
    if let Some(bad) = force.iter().find(|f| !names.contains(f)) {
        return Err(ErrorBody::new(
            ErrorCode::Invalid,
            format!("`{bad}` is not a first-party package"),
        )
        .with_hint(format!("first-party packages: {}", names.join(", "))));
    }
    let actions = vett_packages::sync(
        &dir,
        env!("CARGO_PKG_VERSION"),
        &vett_packages::SyncOptions { dry_run, force },
    )
    .map_err(|e| ErrorBody::internal(e.to_string()))?;
    let r = SyncReport {
        dir: dir.display().to_string(),
        dry_run,
        actions: actions.iter().map(ToString::to_string).collect(),
    };
    if ctx.json {
        output::print_json(&r);
        return Ok(());
    }
    for a in &r.actions {
        out!("{a}");
    }
    let verb = if dry_run { "would sync" } else { "synced" };
    if r.actions.is_empty() {
        out!("{} is up to date", r.dir);
    } else {
        out!("{verb} {}", r.dir);
    }
    Ok(())
}

/// Whether `dir` is a package directory with a root file (`init.luau` that returns
/// `{ packages = ... }`) rather than a package.
fn is_root_dir(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(vett_lua::ROOT_FILE))
        .is_ok_and(|s| !s.contains("vett.package") && vett_lua::RootConfig::parse(&s).is_ok())
}

/// The package directories `path` names: itself when it holds a package's `init.luau`,
/// else each subdirectory that does, sorted.
pub fn package_dirs(path: &Path) -> Result<Vec<PathBuf>, ErrorBody> {
    if !path.is_dir() {
        return Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!("{} is not a directory", path.display()),
        )
        .with_hint("pass a package directory (with init.luau) or a directory of packages"));
    }
    if path.join("init.luau").is_file() && !is_root_dir(path) {
        return Ok(vec![path.to_owned()]);
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(path)
        .map_err(|e| ErrorBody::internal(format!("cannot read {}: {e}", path.display())))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join("init.luau").is_file())
        .collect();
    dirs.sort();
    Ok(dirs)
}

/// Every package under `paths`, each once. No packages at all is an error.
pub fn all_package_dirs(paths: &[PathBuf]) -> Result<Vec<PathBuf>, ErrorBody> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        for d in package_dirs(p)? {
            if !out.contains(&d) {
                out.push(d);
            }
        }
    }
    if out.is_empty() {
        let names: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        return Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!("no packages in {}", names.join(", ")),
        )
        .with_hint("a package is a directory with an init.luau"));
    }
    Ok(out)
}

/// The package's name: its directory's.
pub fn dir_name(dir: &Path) -> String {
    dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The package at `dir` as embedded files, without its `*_test.luau` files.
pub fn embed(dir: &Path) -> Result<EmbeddedFiles, ErrorBody> {
    let name = dir_name(dir);
    let bad = |e: &dyn std::fmt::Display| {
        ErrorBody::new(
            ErrorCode::Invalid,
            format!("cannot read package {}: {e}", dir.display()),
        )
    };
    let files = DirFiles::open(dir).map_err(|e| bad(&e))?;
    let mut out = EmbeddedFiles::new(name);
    for path in files.luau_files().map_err(|e| bad(&e))? {
        if is_test_file(path.as_str()) {
            continue;
        }
        if let Some(src) = files.read(&path).map_err(|e| bad(&e))? {
            out = out.with(path.as_str(), src).map_err(|e| bad(&e))?;
        }
    }
    Ok(out)
}

pub fn is_test_file(rel: &str) -> bool {
    rel.rsplit('/')
        .next()
        .is_some_and(|f| f.ends_with("_test.luau"))
}

/// Loads `dirs` into a host whose primitives all fail: what each package declares, without
/// letting it reach anything. Loading runs `init.luau`, sandboxed and on a short budget.
pub async fn inspect(dirs: &[PathBuf]) -> Result<Host, ErrorBody> {
    let fakes = Arc::new(fakes::Fakes::inert());
    let pkgs = dirs
        .iter()
        .map(|d| embed(d))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Host::builder(fakes::registry()?)
        .services(fakes::services(&fakes))
        .limits(Limits {
            memory: 32 << 20,
            instructions: 2_000_000,
            timeout: Duration::from_secs(5),
        })
        .embedded(pkgs)
        .build()
        .await)
}

/// Everything wrong with local packages: each file's syntax, then, for packages that
/// compile, a sandboxed load (manifest, names, caps, exports, `require`), as the daemon
/// would load them.
pub async fn local_diagnostics(dirs: &[PathBuf]) -> Result<Vec<ScriptDiagnosticDto>, ErrorBody> {
    let mut out = Vec::new();
    let mut compiled = Vec::new();
    for d in dirs {
        let syntax = vett_lua::check_package(d);
        if syntax.is_empty() {
            compiled.push(d.clone());
        }
        out.extend(syntax.iter().map(|x| diag_dto(x, "check")));
    }
    if !compiled.is_empty() {
        let host = inspect(&compiled).await?;
        out.extend(host.diagnostics().iter().map(|x| diag_dto(x, "load")));
    }
    Ok(out)
}

/// A local diagnostic in the daemon's shape.
pub fn diag_dto(d: &vett_lua::Diagnostic, source: &str) -> ScriptDiagnosticDto {
    ScriptDiagnosticDto {
        source: source.to_owned(),
        package: Some(d.package.clone()),
        file: d.file.clone(),
        line: d.line,
        message: d.message.clone(),
        severity: match d.severity {
            vett_lua::Severity::Error => "error",
            vett_lua::Severity::Warning => "warning",
        }
        .to_owned(),
    }
}

/// `pkg/file:line: message`, prefixed by the severity.
pub fn diag_line(d: &ScriptDiagnosticDto) -> String {
    let mut at = d.package.clone().unwrap_or_else(|| d.source.clone());
    if let Some(f) = &d.file {
        at.push('/');
        at.push_str(f);
        if let Some(l) = d.line {
            let _ = write!(at, ":{l}");
        }
    }
    format!("{}: {at}: {}", d.severity, d.message)
}

#[derive(Debug, Serialize)]
struct CheckReport {
    /// `local` (paths were given) or `daemon`.
    from: &'static str,
    errors: usize,
    warnings: usize,
    diagnostics: Vec<ScriptDiagnosticDto>,
}

fn report(from: &'static str, diagnostics: Vec<ScriptDiagnosticDto>) -> CheckReport {
    let errors = diagnostics.iter().filter(|d| d.severity == "error").count();
    CheckReport {
        from,
        errors,
        warnings: diagnostics.len() - errors,
        diagnostics,
    }
}

async fn check(ctx: &Ctx, paths: &[PathBuf]) -> CmdResult {
    let report = if paths.is_empty() {
        report("daemon", ctx.client.scripts().await?.diagnostics)
    } else {
        let dirs = all_package_dirs(paths)?;
        report("local", local_diagnostics(&dirs).await?)
    };
    print_check(ctx.json, &report, paths.len());
    if report.errors > 0 {
        output::set_exit_code(1);
    }
    Ok(())
}

fn print_check(json: bool, r: &CheckReport, paths: usize) {
    if json {
        return output::print_json(r);
    }
    for d in &r.diagnostics {
        out!("{}", diag_line(d));
    }
    let what = if paths == 0 {
        "the daemon's packages".to_string()
    } else {
        "checked packages".to_string()
    };
    if r.diagnostics.is_empty() {
        out!("No problems in {what}.");
    } else {
        out!(
            "{} error(s), {} warning(s) in {what}.",
            r.errors,
            r.warnings
        );
    }
}

async fn list(ctx: &Ctx) -> CmdResult {
    let s = ctx.client.scripts().await?;
    if ctx.json {
        output::print_json(&s);
    } else {
        print_list(&s);
    }
    Ok(())
}

fn join_or_dash(v: &[String]) -> String {
    if v.is_empty() {
        "-".to_owned()
    } else {
        v.join(",")
    }
}

pub fn list_table(s: &ScriptsDto) -> comfy_table::Table {
    let mut t = output::table(&[
        "PACKAGE", "VERSION", "LAYER", "GRANTED", "TABS", "COMMANDS", "VIEWS",
    ]);
    for p in &s.packages {
        t.add_row(vec![
            p.name.clone(),
            p.version.clone(),
            p.layer.clone(),
            join_or_dash(&p.granted),
            join_or_dash(&p.tabs),
            join_or_dash(&p.commands),
            join_or_dash(&p.views),
        ]);
    }
    t
}

fn print_list(s: &ScriptsDto) {
    if s.packages.is_empty() {
        out!("No packages loaded.");
    } else {
        out!("{}", list_table(s));
    }
    let errors = s
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .count();
    if errors > 0 {
        out!("{errors} package problem(s): see `vett lua check`");
    }
}

async fn reload(ctx: &Ctx) -> CmdResult {
    let s = ctx.client.reload_scripts().await?;
    if ctx.json {
        output::print_json(&s);
        return Ok(());
    }
    out!(
        "Reloaded: {} package(s), generation {}.",
        s.packages.len(),
        s.generation
    );
    for d in s.diagnostics.iter().filter(|d| d.severity == "error") {
        out!("{}", diag_line(d));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dto(sev: &str, file: Option<&str>, line: Option<u32>) -> ScriptDiagnosticDto {
        ScriptDiagnosticDto {
            source: "check".into(),
            package: Some("demo".into()),
            file: file.map(Into::into),
            line,
            message: "boom".into(),
            severity: sev.into(),
        }
    }

    #[test]
    fn diagnostic_lines_name_package_file_and_line() {
        assert_eq!(
            diag_line(&dto("error", Some("ui/a.luau"), Some(3))),
            "error: demo/ui/a.luau:3: boom"
        );
        assert_eq!(
            diag_line(&dto("warning", None, None)),
            "warning: demo: boom"
        );
    }

    #[test]
    fn report_counts_errors_and_warnings() {
        let r = report(
            "local",
            vec![dto("error", None, None), dto("warning", None, None)],
        );
        assert_eq!((r.errors, r.warnings), (1, 1));
    }

    #[test]
    fn test_files_are_recognised_anywhere() {
        assert!(is_test_file("a_test.luau"));
        assert!(is_test_file("sub/b_test.luau"));
        assert!(!is_test_file("test.luau"));
        assert!(!is_test_file("a_test.luau/x.luau"));
    }

    #[test]
    fn package_dirs_take_a_package_or_a_parent() {
        let d = tempfile::tempdir().unwrap();
        for p in ["b", "a"] {
            std::fs::create_dir(d.path().join(p)).unwrap();
            std::fs::write(d.path().join(p).join("init.luau"), "return 1").unwrap();
        }
        std::fs::create_dir(d.path().join("notpkg")).unwrap();
        let dirs = package_dirs(d.path()).unwrap();
        assert_eq!(dirs, vec![d.path().join("a"), d.path().join("b")]);
        assert_eq!(package_dirs(&d.path().join("a")).unwrap().len(), 1);
        let empty = all_package_dirs(&[d.path().join("notpkg")]).unwrap_err();
        assert_eq!(empty.code, ErrorCode::NotFound);
    }

    #[test]
    fn list_table_shows_dashes_for_nothing() {
        let s = ScriptsDto {
            generation: 1,
            packages: vec![vett_api::ScriptPackageDto {
                name: "notes".into(),
                version: "1.0.0".into(),
                layer: "user".into(),
                location: "/x".into(),
                declared: vec!["fs_read".into()],
                granted: vec!["fs_read".into()],
                tabs: vec![],
                commands: vec!["note".into()],
                views: vec![],
            }],
            diagnostics: vec![],
        };
        let text = list_table(&s).to_string();
        assert!(text.contains("notes") && text.contains("fs_read") && text.contains('-'));
    }
}
