//! Package files and module paths. A package reads only its own files: module names are
//! normalized here (no `..`, no absolute paths), and directory-backed packages also check
//! that the resolved file, after following symlinks, is still inside the package.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// Largest module file a package may load.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SPEC_LEN: usize = 256;
const MAX_SEGMENTS: usize = 16;

/// Module files end in exactly `.luau`: names are case-sensitive, so `x.LUAU` is not one.
#[allow(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "module names are case-sensitive"
)]
fn is_luau(name: &str) -> bool {
    name.ends_with(".luau")
}

/// A normalized, package-relative path to a `.luau` file: `model.luau`, `ui/list.luau`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModulePath(pub(crate) String);

impl ModulePath {
    /// `init.luau`, every package's entry point.
    pub fn init() -> Self {
        ModulePath("init.luau".into())
    }

    /// Validates a relative path such as `ui/list.luau`.
    pub fn from_rel(rel: &str) -> Result<Self, RequireError> {
        if !is_luau(rel) {
            return Err(RequireError::NotLuau(rel.to_owned()));
        }
        check_segments(rel, rel)?;
        Ok(ModulePath(rel.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModulePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a `require` argument was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RequireError {
    #[error(
        "require(\"{0}\"): write \"./{name}\" for this package's module, or \"@package\" for another package's library",
        name = .0.trim_start_matches('/')
    )]
    NotRelative(String),
    #[error("require(\"{0}\"): absolute paths are not allowed")]
    Absolute(String),
    #[error("require(\"{0}\"): `..` would leave the package")]
    Escape(String),
    #[error("require(\"{0}\"): empty or `.` path segment")]
    EmptySegment(String),
    #[error("require(\"{0}\"): only letters, digits, `_`, `-` and `.` are allowed in module names")]
    BadChar(String),
    #[error("require(\"{0}\"): path too long")]
    TooLong(String),
    #[error("`{0}` is not a .luau file")]
    NotLuau(String),
    #[error("module `{spec}` not found in the package (tried {tried})")]
    NotFound { spec: String, tried: String },
    #[error("module `{0}` resolves outside the package (symlink?)")]
    OutsidePackage(String),
    #[error("require cycle: `{0}` is already loading")]
    Cycle(String),
    #[error("module `{path}` could not be read: {message}")]
    Io { path: String, message: String },
    #[error("require(\"{spec}\"): no package `{package}` is loaded to require from")]
    NoLibrary { spec: String, package: String },
    #[error(
        "require(\"{spec}\"): `{package}` is a less trusted package; only packages of the same or a more trusted layer can be required"
    )]
    LibraryNotAllowed { spec: String, package: String },
}

/// What a `require` argument names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequireTarget {
    /// The requiring package's own module (`./x`): the files to try, in order.
    Own(Vec<ModulePath>),
    /// Another package's module (`@pkg` is its `lib.luau`, `@pkg/x` its `x.luau`).
    Lib {
        package: String,
        paths: Vec<ModulePath>,
    },
}

/// [`resolve_require`], also accepting `@package` and `@package/module`.
pub fn resolve_target(spec: &str) -> Result<RequireTarget, RequireError> {
    let Some(rest) = spec.strip_prefix('@') else {
        return resolve_require(spec).map(RequireTarget::Own);
    };
    let (package, module) = rest.split_once('/').unwrap_or((rest, "lib"));
    if package.is_empty()
        || !package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(RequireError::BadChar(spec.to_owned()));
    }
    let paths = resolve_require(&format!("./{module}")).map_err(|e| match e {
        RequireError::TooLong(_) => RequireError::TooLong(spec.to_owned()),
        RequireError::Escape(_) => RequireError::Escape(spec.to_owned()),
        RequireError::EmptySegment(_) => RequireError::EmptySegment(spec.to_owned()),
        RequireError::BadChar(_) => RequireError::BadChar(spec.to_owned()),
        other => other,
    })?;
    Ok(RequireTarget::Lib {
        package: package.to_owned(),
        paths,
    })
}

fn check_segments(spec: &str, rest: &str) -> Result<usize, RequireError> {
    if spec.len() > MAX_SPEC_LEN {
        return Err(RequireError::TooLong(spec.to_owned()));
    }
    let mut n = 0;
    for seg in rest.split('/') {
        n += 1;
        match seg {
            "" | "." => return Err(RequireError::EmptySegment(spec.to_owned())),
            ".." => return Err(RequireError::Escape(spec.to_owned())),
            _ => {}
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(RequireError::BadChar(spec.to_owned()));
        }
    }
    if n > MAX_SEGMENTS {
        return Err(RequireError::TooLong(spec.to_owned()));
    }
    Ok(n)
}

/// Resolves a `require` argument to the files to try, in order. `./model` tries
/// `model.luau` then `model/init.luau`; `./model.luau` tries only itself. Paths are relative to
/// the package root, whichever module calls `require`.
pub fn resolve_require(spec: &str) -> Result<Vec<ModulePath>, RequireError> {
    if spec.starts_with('/') || spec.starts_with('\\') || spec.get(1..2) == Some(":") {
        return Err(RequireError::Absolute(spec.to_owned()));
    }
    if spec.contains('\\') || spec.contains('\0') {
        return Err(RequireError::BadChar(spec.to_owned()));
    }
    let Some(rest) = spec.strip_prefix("./") else {
        if spec.split('/').any(|s| s == "..") {
            return Err(RequireError::Escape(spec.to_owned()));
        }
        return Err(RequireError::NotRelative(spec.to_owned()));
    };
    check_segments(spec, rest)?;
    if is_luau(rest) {
        return Ok(vec![ModulePath(rest.to_owned())]);
    }
    Ok(vec![
        ModulePath(format!("{rest}.luau")),
        ModulePath(format!("{rest}/init.luau")),
    ])
}

/// Where a package's files come from.
pub trait PackageFiles: Send + Sync + fmt::Debug {
    /// The file's text; `Ok(None)` when it does not exist.
    fn read(&self, path: &ModulePath) -> Result<Option<String>, RequireError>;
    /// Every `.luau` file in the package, sorted.
    fn luau_files(&self) -> Result<Vec<ModulePath>, RequireError>;
    /// Human-readable location (a directory or `<embedded>/name`).
    fn location(&self) -> String;
}

/// A package directory on disk.
#[derive(Debug, Clone)]
pub struct DirFiles {
    root: PathBuf,
}

impl DirFiles {
    /// Opens `dir`. Fails when it is not a directory.
    pub fn open(dir: &Path) -> std::io::Result<Self> {
        let root = dir.canonicalize()?;
        if !root.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                format!("{} is not a directory", dir.display()),
            ));
        }
        Ok(DirFiles { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

fn io_err(path: &str, e: &std::io::Error) -> RequireError {
    RequireError::Io {
        path: path.to_owned(),
        message: e.to_string(),
    }
}

impl PackageFiles for DirFiles {
    fn read(&self, path: &ModulePath) -> Result<Option<String>, RequireError> {
        let p = self.root.join(path.as_str());
        match std::fs::symlink_metadata(&p) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(path.as_str(), &e)),
        }
        // A dangling symlink counts as outside, never as "missing".
        let Ok(real) = p.canonicalize() else {
            return Err(RequireError::OutsidePackage(path.to_string()));
        };
        if !real.starts_with(&self.root) {
            return Err(RequireError::OutsidePackage(path.to_string()));
        }
        let meta = std::fs::metadata(&real).map_err(|e| io_err(path.as_str(), &e))?;
        if !meta.is_file() {
            return Ok(None);
        }
        if meta.len() > MAX_FILE_BYTES {
            return Err(RequireError::Io {
                path: path.to_string(),
                message: format!("larger than {MAX_FILE_BYTES} bytes"),
            });
        }
        std::fs::read_to_string(&real)
            .map(Some)
            .map_err(|e| io_err(path.as_str(), &e))
    }

    fn luau_files(&self) -> Result<Vec<ModulePath>, RequireError> {
        let mut out = Vec::new();
        let mut stack = vec![(self.root.clone(), String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            let rd = std::fs::read_dir(&dir).map_err(|e| io_err(&prefix, &e))?;
            for ent in rd {
                let ent = ent.map_err(|e| io_err(&prefix, &e))?;
                let Some(name) = ent.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let rel = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                let ft = ent.file_type().map_err(|e| io_err(&rel, &e))?;
                // Symlinked directories are not walked: they may point anywhere.
                if ft.is_dir() {
                    stack.push((ent.path(), rel));
                } else if is_luau(&name)
                    && let Ok(m) = ModulePath::from_rel(&rel)
                {
                    out.push(m);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn location(&self) -> String {
        self.root.display().to_string()
    }
}

/// A package compiled into the binary (first-party), as relative path → source.
#[derive(Debug, Clone, Default)]
pub struct EmbeddedFiles {
    name: String,
    files: BTreeMap<String, String>,
}

impl EmbeddedFiles {
    pub fn new(name: impl Into<String>) -> Self {
        EmbeddedFiles {
            name: name.into(),
            files: BTreeMap::new(),
        }
    }

    /// Adds a file. Paths that are not valid module paths are rejected.
    pub fn with(mut self, rel: &str, source: impl Into<String>) -> Result<Self, RequireError> {
        let p = ModulePath::from_rel(rel)?;
        self.files.insert(p.0, source.into());
        Ok(self)
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl PackageFiles for EmbeddedFiles {
    fn read(&self, path: &ModulePath) -> Result<Option<String>, RequireError> {
        Ok(self.files.get(path.as_str()).cloned())
    }

    fn luau_files(&self) -> Result<Vec<ModulePath>, RequireError> {
        Ok(self.files.keys().map(|k| ModulePath(k.clone())).collect())
    }

    fn location(&self) -> String {
        format!("<embedded>/{}", self.name)
    }
}

#[cfg(test)]
mod target_tests {
    use super::*;

    #[test]
    fn library_specs() {
        let lib = |p: &str, paths: &[&str]| RequireTarget::Lib {
            package: p.into(),
            paths: paths.iter().map(|s| ModulePath((*s).into())).collect(),
        };
        assert_eq!(
            resolve_target("@ui").unwrap(),
            lib("ui", &["lib.luau", "lib/init.luau"])
        );
        assert_eq!(
            resolve_target("@ui/list").unwrap(),
            lib("ui", &["list.luau", "list/init.luau"])
        );
        assert_eq!(
            resolve_target("@ui/x.luau").unwrap(),
            lib("ui", &["x.luau"])
        );
        assert!(matches!(
            resolve_target("./a").unwrap(),
            RequireTarget::Own(_)
        ));
        assert!(resolve_target("@").is_err());
        assert!(resolve_target("@a.b").is_err());
        assert!(matches!(
            resolve_target("@ui/../x"),
            Err(RequireError::Escape(_))
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn ok(spec: &str) -> Vec<String> {
        resolve_require(spec)
            .unwrap()
            .into_iter()
            .map(|p| p.0)
            .collect()
    }

    #[test]
    fn relative_modules_resolve() {
        assert_eq!(ok("./model"), ["model.luau", "model/init.luau"]);
        assert_eq!(ok("./ui/list"), ["ui/list.luau", "ui/list/init.luau"]);
        assert_eq!(ok("./model.luau"), ["model.luau"]);
    }

    #[test]
    fn escapes_and_absolutes_are_refused() {
        use RequireError as E;
        let err = |s| resolve_require(s).unwrap_err();
        assert!(matches!(err("../x"), E::Escape(_)));
        assert!(matches!(err("./a/../../x"), E::Escape(_)));
        assert!(matches!(err("/etc/passwd"), E::Absolute(_)));
        assert!(matches!(err("C:/x"), E::Absolute(_)));
        assert!(matches!(err("\\x"), E::Absolute(_)));
        assert!(matches!(err("./a\\b"), E::BadChar(_)));
        assert!(matches!(err("model"), E::NotRelative(_)));
        assert!(matches!(err("@vett/x"), E::NotRelative(_)));
        assert!(matches!(err("./"), E::EmptySegment(_)));
        assert!(matches!(err("./a//b"), E::EmptySegment(_)));
        assert!(matches!(err("./a/./b"), E::EmptySegment(_)));
        assert!(matches!(err("./a b"), E::BadChar(_)));
        let deep = format!("./{}", "a/".repeat(20));
        let long = format!("./{}", "a".repeat(300));
        assert!(matches!(err(&deep), E::TooLong(_) | E::EmptySegment(_)));
        assert!(matches!(err(&long), E::TooLong(_)));
        assert_eq!(
            err("model").to_string(),
            "require(\"model\"): write \"./model\" for this package's module, or \"@package\" for another package's library"
        );
    }

    #[test]
    fn module_paths_from_listing() {
        assert!(ModulePath::from_rel("a/b.luau").is_ok());
        assert!(ModulePath::from_rel("a/b.lua").is_err());
        assert!(ModulePath::from_rel("../b.luau").is_err());
        assert_eq!(ModulePath::init().as_str(), "init.luau");
    }

    #[test]
    fn embedded_files_read_and_list() {
        let e = EmbeddedFiles::new("p")
            .with("init.luau", "return 1")
            .unwrap()
            .with("ui/x.luau", "return 2")
            .unwrap();
        assert!(EmbeddedFiles::new("p").with("../x.luau", "").is_err());
        assert_eq!(
            e.read(&ModulePath::init()).unwrap().as_deref(),
            Some("return 1")
        );
        assert_eq!(e.read(&ModulePath("nope.luau".into())).unwrap(), None);
        assert_eq!(e.luau_files().unwrap().len(), 2);
        assert_eq!(e.location(), "<embedded>/p");
        assert_eq!(e.name(), "p");
    }

    #[test]
    fn dir_files_stay_inside() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.luau"), "return 'secret'").unwrap();
        let pkg = tempfile::tempdir().unwrap();
        std::fs::write(pkg.path().join("init.luau"), "return 1").unwrap();
        std::fs::create_dir(pkg.path().join("ui")).unwrap();
        std::fs::write(pkg.path().join("ui/a.luau"), "return 2").unwrap();
        std::fs::write(pkg.path().join("notes.txt"), "x").unwrap();
        let d = DirFiles::open(pkg.path()).unwrap();
        assert_eq!(
            d.read(&ModulePath::init()).unwrap().as_deref(),
            Some("return 1")
        );
        assert_eq!(d.read(&ModulePath("missing.luau".into())).unwrap(), None);
        let names: Vec<_> = d.luau_files().unwrap().into_iter().map(|p| p.0).collect();
        assert_eq!(names, ["init.luau", "ui/a.luau"]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                outside.path().join("secret.luau"),
                pkg.path().join("leak.luau"),
            )
            .unwrap();
            std::os::unix::fs::symlink(outside.path(), pkg.path().join("out")).unwrap();
            std::os::unix::fs::symlink(
                pkg.path().join("nothing"),
                pkg.path().join("dangling.luau"),
            )
            .unwrap();
            assert!(matches!(
                d.read(&ModulePath("leak.luau".into())),
                Err(RequireError::OutsidePackage(_))
            ));
            assert!(matches!(
                d.read(&ModulePath("out/secret.luau".into())),
                Err(RequireError::OutsidePackage(_))
            ));
            assert!(matches!(
                d.read(&ModulePath("dangling.luau".into())),
                Err(RequireError::OutsidePackage(_))
            ));
            // Symlinks inside the package are fine.
            std::os::unix::fs::symlink(pkg.path().join("ui/a.luau"), pkg.path().join("alias.luau"))
                .unwrap();
            assert_eq!(
                d.read(&ModulePath("alias.luau".into())).unwrap().as_deref(),
                Some("return 2")
            );
            // The symlinked directory is not walked.
            let names: Vec<_> = d.luau_files().unwrap().into_iter().map(|p| p.0).collect();
            assert!(!names.iter().any(|n| n.starts_with("out/")), "{names:?}");
        }
    }

    proptest! {
        #[test]
        fn resolved_paths_never_escape(spec in "[./a-z\\\\:]{0,24}") {
            if let Ok(paths) = resolve_require(&spec) {
                for p in paths {
                    let s = p.as_str();
                    prop_assert!(!s.starts_with('/'));
                    prop_assert!(!s.split('/').any(|seg| seg == ".." || seg == "." || seg.is_empty()));
                    prop_assert!(!s.contains('\\') && !s.contains(':'));
                    prop_assert!(is_luau(s));
                    prop_assert!(Path::new(s).is_relative());
                }
            }
        }

        #[test]
        fn valid_names_round_trip(segs in proptest::collection::vec("[a-z_][a-z0-9_-]{0,8}", 1..5)) {
            let rest = segs.join("/");
            let paths = resolve_require(&format!("./{rest}")).unwrap();
            prop_assert_eq!(paths[0].as_str(), format!("{rest}.luau"));
            prop_assert!(ModulePath::from_rel(paths[0].as_str()).is_ok());
        }
    }
}
