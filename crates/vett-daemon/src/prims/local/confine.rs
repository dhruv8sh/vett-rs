//! Path confinement: every path a script names must resolve, after following symlinks,
//! inside the root of a project registered with vett.

use std::io;
use std::path::{Component, Path, PathBuf};

use vett_engine::{ErrKind, PrimError};

/// A named project root, canonical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub name: String,
    pub path: PathBuf,
}

/// The roots a caller may reach. The first is the default for relative paths.
#[derive(Debug, Clone, Default)]
pub struct Roots(Vec<Root>);

impl Roots {
    /// Canonicalizes each root; roots that no longer exist are left out.
    pub fn new(roots: impl IntoIterator<Item = (String, PathBuf)>) -> Self {
        let mut out: Vec<Root> = Vec::new();
        for (name, path) in roots {
            if let Ok(path) = path.canonicalize()
                && !out.iter().any(|r| r.path == path)
            {
                out.push(Root { name, path });
            }
        }
        Roots(out)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Root> {
        self.0.iter()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The root `path` (canonical) lies in, the deepest when roots nest.
    pub fn containing(&self, path: &Path) -> Option<&Root> {
        self.0
            .iter()
            .filter(|r| path.starts_with(&r.path))
            .max_by_key(|r| r.path.components().count())
    }

    fn default_root(&self) -> Result<&Root, PrimError> {
        self.0.first().ok_or_else(|| {
            PrimError::new(
                ErrKind::NotFound,
                "no project is registered with vett (`vett project add`)",
            )
        })
    }

    /// `path` made absolute: relative paths are taken from the first root.
    fn absolute(&self, path: &str) -> Result<PathBuf, PrimError> {
        if path.is_empty() {
            return Err(PrimError::invalid_args("the path is empty"));
        }
        if path.contains('\0') {
            return Err(PrimError::invalid_args("the path contains a NUL byte"));
        }
        let p = Path::new(path);
        Ok(if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.default_root()?.path.join(p)
        })
    }

    /// An existing path, canonical, inside a root (symlinks followed).
    pub fn existing(&self, path: &str) -> Result<PathBuf, PrimError> {
        let abs = self.absolute(path)?;
        let real = abs.canonicalize().map_err(|e| io_error(path, &e))?;
        self.check(path, real)
    }

    /// A path to write: an existing file resolves like [`Self::existing`] (a symlink is
    /// written through, and its target must be inside a root); a new file needs an existing
    /// parent directory inside a root.
    pub fn for_write(&self, path: &str) -> Result<PathBuf, PrimError> {
        let abs = self.absolute(path)?;
        match abs.symlink_metadata() {
            Ok(_) => self.existing(path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let name = match abs.components().next_back() {
                    Some(Component::Normal(n)) => n.to_owned(),
                    _ => {
                        return Err(PrimError::invalid_args(format!(
                            "`{path}` does not name a file"
                        )));
                    }
                };
                let parent = abs
                    .parent()
                    .ok_or_else(|| PrimError::invalid_args(format!("`{path}` has no parent")))?;
                let real = parent
                    .canonicalize()
                    .map_err(|e| io_error(&parent.display().to_string(), &e))?;
                let real = self.check(path, real)?;
                Ok(real.join(name))
            }
            Err(e) => Err(io_error(path, &e)),
        }
    }

    fn check(&self, shown: &str, real: PathBuf) -> Result<PathBuf, PrimError> {
        if self.containing(&real).is_some() {
            Ok(real)
        } else {
            Err(outside(shown))
        }
    }
}

pub fn outside(path: &str) -> PrimError {
    PrimError::new(
        ErrKind::Denied,
        format!("`{path}` is outside every project registered with vett"),
    )
}

pub fn io_error(path: &str, e: &io::Error) -> PrimError {
    match e.kind() {
        io::ErrorKind::NotFound => PrimError::not_found(format!("`{path}` does not exist")),
        io::ErrorKind::PermissionDenied => {
            PrimError::new(ErrKind::Denied, format!("`{path}`: permission denied"))
        }
        _ => PrimError::external(format!("`{path}`: {e}")).retryable(false),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A temp dir holding `proj/` (the root) and `outside/`.
    pub(crate) fn setup() -> (tempfile::TempDir, Roots) {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("proj/src")).unwrap();
        std::fs::create_dir_all(t.path().join("outside")).unwrap();
        std::fs::write(t.path().join("proj/src/lib.rs"), "fn main() {}").unwrap();
        std::fs::write(t.path().join("outside/secret"), "s3cret").unwrap();
        let roots = Roots::new([("proj".to_string(), t.path().join("proj"))]);
        (t, roots)
    }

    #[test]
    fn inside_paths_resolve() {
        let (t, r) = setup();
        let real = t.path().join("proj/src/lib.rs").canonicalize().unwrap();
        assert_eq!(r.existing("src/lib.rs").unwrap(), real);
        assert_eq!(r.existing(real.to_str().unwrap()).unwrap(), real);
        assert_eq!(r.existing("src/../src/lib.rs").unwrap(), real);
        assert_eq!(
            r.existing(".").unwrap(),
            real.parent().unwrap().parent().unwrap()
        );
    }

    #[test]
    fn dot_dot_and_absolute_outside_are_denied() {
        let (t, r) = setup();
        let e = r.existing("../outside/secret").unwrap_err();
        assert_eq!(e.kind, ErrKind::Denied);
        let abs = t.path().join("outside/secret");
        assert_eq!(
            r.existing(abs.to_str().unwrap()).unwrap_err().kind,
            ErrKind::Denied
        );
        assert_eq!(
            r.existing("/etc/hostname").unwrap_err().kind,
            ErrKind::Denied
        );
        assert_eq!(
            r.for_write("../outside/new").unwrap_err().kind,
            ErrKind::Denied
        );
        assert_eq!(
            r.for_write("/tmp/x-vett").unwrap_err().kind,
            ErrKind::Denied
        );
    }

    #[test]
    fn symlink_escapes_are_denied() {
        let (t, r) = setup();
        symlink(t.path().join("outside/secret"), t.path().join("proj/link")).unwrap();
        symlink(t.path().join("outside"), t.path().join("proj/dirlink")).unwrap();
        assert_eq!(r.existing("link").unwrap_err().kind, ErrKind::Denied);
        assert_eq!(
            r.existing("dirlink/secret").unwrap_err().kind,
            ErrKind::Denied
        );
        assert_eq!(r.for_write("link").unwrap_err().kind, ErrKind::Denied);
        assert_eq!(
            r.for_write("dirlink/new").unwrap_err().kind,
            ErrKind::Denied
        );
        // A link that stays inside is fine.
        symlink(t.path().join("proj/src"), t.path().join("proj/srclink")).unwrap();
        assert!(r.existing("srclink/lib.rs").is_ok());
    }

    #[test]
    fn missing_and_odd_paths() {
        let (_t, r) = setup();
        assert_eq!(r.existing("nope").unwrap_err().kind, ErrKind::NotFound);
        assert_eq!(r.existing("").unwrap_err().kind, ErrKind::InvalidArgs);
        assert_eq!(r.existing("a\0b").unwrap_err().kind, ErrKind::InvalidArgs);
        assert_eq!(
            r.for_write("no/such/dir/f").unwrap_err().kind,
            ErrKind::NotFound
        );
        let w = r.for_write("src/new.rs").unwrap();
        assert!(w.ends_with("proj/src/new.rs"));
    }

    #[test]
    fn no_roots_means_nothing_is_reachable() {
        let r = Roots::new(Vec::<(String, PathBuf)>::new());
        assert!(r.is_empty());
        assert_eq!(r.existing("x").unwrap_err().kind, ErrKind::NotFound);
        assert_eq!(
            r.existing("/etc/hostname").unwrap_err().kind,
            ErrKind::Denied
        );
    }

    #[test]
    fn nested_roots_pick_the_deepest() {
        let (t, _) = setup();
        let r = Roots::new([
            ("outer".to_string(), t.path().join("proj")),
            ("inner".to_string(), t.path().join("proj/src")),
        ]);
        let p = r.existing("src/lib.rs").unwrap();
        assert_eq!(r.containing(&p).unwrap().name, "inner");
    }
}
