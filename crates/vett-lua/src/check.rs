//! `vett lua check`: compiles every module of a package without running anything.

use std::path::Path;

use mlua::{Lua, LuaOptions, StdLib};

use crate::diag::{DiagKind, Diagnostic};
use crate::files::{DirFiles, ModulePath, PackageFiles};

/// Compiles every `.luau` file in the package directory `dir`. Returns one diagnostic per
/// file that does not compile (with file and line), plus one if `init.luau` is missing.
pub fn check_package(dir: &Path) -> Vec<Diagnostic> {
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    match DirFiles::open(dir) {
        Ok(files) => check_files(&name, &files),
        Err(e) => vec![Diagnostic::error(
            DiagKind::Io,
            name,
            format!("cannot open package: {e}"),
        )],
    }
}

/// [`check_package`] for any package source.
pub fn check_files(package: &str, files: &dyn PackageFiles) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let lua = match Lua::new_with(StdLib::NONE, LuaOptions::default()) {
        Ok(l) => l,
        Err(e) => return vec![Diagnostic::from_lua(package, &e, DiagKind::Runtime)],
    };
    let list = match files.luau_files() {
        Ok(l) => l,
        Err(e) => return vec![Diagnostic::error(DiagKind::Io, package, e.to_string())],
    };
    if !list.contains(&ModulePath::init()) {
        out.push(
            Diagnostic::error(DiagKind::Io, package, "no init.luau: not a package")
                .in_file("init.luau"),
        );
    }
    for path in list {
        match files.read(&path) {
            Ok(Some(src)) => {
                if let Err(e) = lua
                    .load(src)
                    .set_name(format!("@{package}/{path}"))
                    .into_function()
                {
                    let mut d = Diagnostic::from_lua(package, &e, DiagKind::Syntax);
                    if d.file.is_none() {
                        d.file = Some(path.to_string());
                    }
                    out.push(d);
                }
            }
            Ok(None) => {}
            Err(e) => out.push(
                Diagnostic::error(DiagKind::Require, package, e.to_string())
                    .in_file(path.to_string()),
            ),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::EmbeddedFiles;

    #[test]
    fn reports_syntax_errors_with_lines() {
        let d = tempfile::tempdir().unwrap();
        let pkg = d.path().join("demo");
        std::fs::create_dir_all(pkg.join("ui")).unwrap();
        std::fs::write(
            pkg.join("init.luau"),
            "return vett.package{ name = 'demo', version = '1.0.0' }",
        )
        .unwrap();
        std::fs::write(pkg.join("ui/bad.luau"), "local a = 1\nlocal = 2\n").unwrap();
        std::fs::write(pkg.join("ok.luau"), "-- runs nothing\nerror('never runs')").unwrap();
        let diags = check_package(&pkg);
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].kind, DiagKind::Syntax);
        assert_eq!(diags[0].package, "demo");
        assert_eq!(diags[0].file.as_deref(), Some("ui/bad.luau"));
        assert_eq!(diags[0].line, Some(2));
    }

    #[test]
    fn missing_init_and_missing_dir() {
        let e = EmbeddedFiles::new("x").with("a.luau", "return 1").unwrap();
        let diags = check_files("x", &e);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].file.as_deref(), Some("init.luau"));
        let diags = check_package(Path::new("/definitely/not/here"));
        assert_eq!(diags[0].kind, DiagKind::Io);
    }

    #[test]
    fn clean_package_has_no_diagnostics() {
        let e = EmbeddedFiles::new("x")
            .with("init.luau", "return 1")
            .unwrap();
        assert_eq!(check_files("x", &e), Vec::new());
    }
}
