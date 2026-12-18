//! How this vett was installed, which decides how `vett update` updates it. Pure: the facts
//! (paths, files read, the package owning the binary) are gathered by [`gather`].

use std::path::{Path, PathBuf};

/// How this vett was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// A release binary (the cargo-dist shell installer, or an archive unpacked by hand):
    /// replaced by the release archive for this target.
    Release { exe: PathBuf },
    /// Built from a clone at `repo`: rebuilt from the tag in a separate worktree. With
    /// `cargo_root`, installed by `cargo install --path` into that root; otherwise `exe`
    /// (a `target/` binary of the clone) is replaced.
    Source {
        repo: PathBuf,
        exe: PathBuf,
        cargo_root: Option<PathBuf>,
    },
    /// Managed by a package manager: only the command to run is given.
    Package { manager: String, command: String },
}

impl Install {
    pub fn describe(&self) -> String {
        match self {
            Self::Release { exe } => format!("release binary ({})", exe.display()),
            Self::Source {
                repo,
                cargo_root: Some(_),
                ..
            } => format!("cargo install --path {}", repo.display()),
            Self::Source { repo, exe, .. } => {
                format!("source checkout {} ({})", repo.display(), exe.display())
            }
            Self::Package { manager, .. } => format!("{manager} package"),
        }
    }
}

/// What [`detect`] decides from.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// The running binary, symlinks resolved.
    pub exe: PathBuf,
    /// The package owning `exe` (`pacman -Qqo`), if any.
    pub pacman_owner: Option<String>,
    /// `.crates2.json` of the cargo root `exe` is installed in (`<root>/bin/vett`).
    pub crates2: Option<String>,
    /// The directories above `exe` that hold a git checkout (`.git`) and a `Cargo.toml`.
    pub checkouts: Vec<PathBuf>,
}

/// The cargo root an `exe` at `<root>/bin/vett` belongs to.
pub fn cargo_root(exe: &Path) -> Option<&Path> {
    let bin = exe.parent()?;
    (bin.file_name()? == "bin").then_some(())?;
    bin.parent()
}

/// The `cargo install` source of vett-rs in `.crates2.json`: `path+file:///...`,
/// `registry+...`, `git+...`.
fn crates2_source(crates2: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(crates2).ok()?;
    v.get("installs")?
        .as_object()?
        .keys()
        .find(|k| k.starts_with("vett-rs "))
        .and_then(|k| {
            let open = k.find('(')?;
            Some(k[open + 1..].trim_end_matches(')').to_string())
        })
}

/// The directory of a `path+file://` source, percent-decoded (cargo writes the source as a
/// URL: a space is `%20`), without its `?query` or `#fragment`.
fn source_path(source: &str) -> Option<PathBuf> {
    let url = source.strip_prefix("path+file://")?;
    let url = url.split(['#', '?']).next().unwrap_or(url);
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(url).collect();
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(bytes))
    };
    #[cfg(not(unix))]
    let path = PathBuf::from(String::from_utf8_lossy(&bytes).into_owned());
    Some(path)
}

/// What to run to update a `cargo install` from `source` that `vett update` cannot rebuild.
/// vett-rs is not on crates.io: never suggest it.
fn cargo_command(source: &str) -> String {
    let releases = format!(
        "install a release instead: https://github.com/{}/releases",
        super::RELEASE_REPO
    );
    if let Some(url) = source.strip_prefix("git+") {
        let url = url.split(['#', '?']).next().unwrap_or(url);
        return format!("cargo install --git {url} --locked vett-rs");
    }
    if let Some(path) = source_path(source) {
        return format!(
            "the checkout it was built from ({}) is gone: clone it again and run \
             `cargo install --locked --path crates/vett-cli`, or {releases}",
            path.display()
        );
    }
    format!("vett-rs is not published to a registry; {releases}")
}

/// The nearest checkout above `start` (one of `checkouts`).
fn checkout_of(start: &Path, checkouts: &[PathBuf]) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|a| checkouts.iter().any(|c| c == a))
        .map(Path::to_path_buf)
}

pub fn is_homebrew(exe: &Path) -> bool {
    let s = exe.to_string_lossy();
    s.contains("/Cellar/") || s.starts_with("/opt/homebrew/") || s.starts_with("/home/linuxbrew/")
}

/// How the vett at `facts.exe` was installed.
pub fn detect(facts: &Facts) -> Install {
    let exe = facts.exe.clone();
    if is_homebrew(&exe) {
        return Install::Package {
            manager: "Homebrew".into(),
            command: "brew upgrade vett".into(),
        };
    }
    if let Some(pkg) = &facts.pacman_owner {
        let command = if pkg.ends_with("-git") {
            format!("rebuild the {pkg} package, e.g. `paru -Syu --devel {pkg}`")
        } else {
            format!("sudo pacman -Syu {pkg}")
        };
        return Install::Package {
            manager: "pacman".into(),
            command,
        };
    }
    if let Some(source) = facts.crates2.as_deref().and_then(crates2_source) {
        let root = cargo_root(&exe).map(Path::to_path_buf);
        if let Some(path) = source_path(&source)
            && let Some(repo) = checkout_of(&path, &facts.checkouts)
        {
            return Install::Source {
                repo,
                exe,
                cargo_root: root,
            };
        }
        return Install::Package {
            manager: "cargo".into(),
            command: cargo_command(&source),
        };
    }
    // `<repo>/target/<profile>/vett` of a clone.
    if let Some(repo) = exe
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "target"))
        .and_then(Path::parent)
        .and_then(|p| checkout_of(p, &facts.checkouts))
    {
        return Install::Source {
            repo,
            exe,
            cargo_root: None,
        };
    }
    Install::Release { exe }
}

/// The checkout directories among `candidates`.
fn checkouts_of(candidates: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    candidates
        .into_iter()
        .filter(|d| d.join(".git").exists() && d.join("Cargo.toml").is_file())
        .collect()
}

/// Gathers the facts about the binary at `exe`.
pub fn gather(exe: &Path) -> Facts {
    let exe = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let pacman_owner = if exe.starts_with("/usr") {
        which::which("pacman").ok().and_then(|pacman| {
            let out = std::process::Command::new(pacman)
                .args(["-Qqo"])
                .arg(&exe)
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        })
    } else {
        None
    };
    let crates2 =
        cargo_root(&exe).and_then(|r| std::fs::read_to_string(r.join(".crates2.json")).ok());
    let mut candidates: Vec<PathBuf> = exe.ancestors().map(Path::to_path_buf).collect();
    if let Some(path) = crates2
        .as_deref()
        .and_then(crates2_source)
        .and_then(|s| source_path(&s))
    {
        candidates.extend(path.ancestors().map(Path::to_path_buf));
    }
    Facts {
        checkouts: checkouts_of(candidates),
        exe,
        pacman_owner,
        crates2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(exe: &str) -> Facts {
        Facts {
            exe: exe.into(),
            ..Facts::default()
        }
    }

    #[test]
    fn a_plain_binary_is_a_release_install() {
        assert_eq!(
            detect(&facts("/home/me/.local/bin/vett")),
            Install::Release {
                exe: "/home/me/.local/bin/vett".into()
            }
        );
    }

    #[test]
    fn package_managers_get_their_command() {
        let mut f = facts("/usr/bin/vett");
        f.pacman_owner = Some("vett".into());
        assert_eq!(
            detect(&f),
            Install::Package {
                manager: "pacman".into(),
                command: "sudo pacman -Syu vett".into()
            }
        );
        f.pacman_owner = Some("vett-git".into());
        let Install::Package { command, .. } = detect(&f) else {
            panic!()
        };
        assert!(command.contains("paru -Syu --devel vett-git"), "{command}");
        let Install::Package { command, .. } = detect(&facts("/opt/homebrew/bin/vett")) else {
            panic!()
        };
        assert_eq!(command, "brew upgrade vett");
    }

    #[test]
    fn a_target_binary_of_a_clone_is_a_source_install() {
        let mut f = facts("/src/vett-rs/target/release/vett");
        f.checkouts = vec!["/src/vett-rs".into()];
        assert_eq!(
            detect(&f),
            Install::Source {
                repo: "/src/vett-rs".into(),
                exe: "/src/vett-rs/target/release/vett".into(),
                cargo_root: None
            }
        );
        // Not a clone: a release binary that happens to live under `target/`.
        assert!(matches!(
            detect(&facts("/tmp/target/vett")),
            Install::Release { .. }
        ));
    }

    #[test]
    fn cargo_install_path_is_a_source_install_and_crates_io_a_package() {
        let mut f = facts("/home/me/.cargo/bin/vett");
        f.crates2 = Some(
            r#"{"installs":{"vett-rs 0.4.0 (path+file:///src/vett-rs/crates/vett-cli)":{}}}"#
                .into(),
        );
        f.checkouts = vec!["/src/vett-rs".into()];
        assert_eq!(
            detect(&f),
            Install::Source {
                repo: "/src/vett-rs".into(),
                exe: "/home/me/.cargo/bin/vett".into(),
                cargo_root: Some("/home/me/.cargo".into())
            }
        );
        f.crates2 = Some(
            r#"{"installs":{"vett-rs 0.4.0 (registry+https://github.com/rust-lang/crates.io-index)":{}}}"#
                .into(),
        );
        let Install::Package { command, .. } = detect(&f) else {
            panic!()
        };
        assert!(!command.contains("cargo install vett-rs"), "{command}");
        assert!(command.contains("/releases"), "{command}");
        // A git install is updated from git.
        f.crates2 = Some(
            r#"{"installs":{"vett-rs 0.4.0 (git+https://github.com/dhruv8sh/vett-rs?branch=main#abc123)":{}}}"#
                .into(),
        );
        let Install::Package { command, .. } = detect(&f) else {
            panic!()
        };
        assert_eq!(
            command,
            "cargo install --git https://github.com/dhruv8sh/vett-rs --locked vett-rs"
        );
        // A path install whose checkout is gone says so.
        f.crates2 = Some(
            r#"{"installs":{"vett-rs 0.4.0 (path+file:///gone/vett-rs/crates/vett-cli)":{}}}"#
                .into(),
        );
        let Install::Package { command, .. } = detect(&f) else {
            panic!()
        };
        assert!(
            command.contains("/gone/vett-rs/crates/vett-cli) is gone"),
            "{command}"
        );
        // Other crates installed there do not matter.
        f.crates2 = Some(r#"{"installs":{"ripgrep 14.0.0 (registry+x)":{}}}"#.into());
        assert!(matches!(detect(&f), Install::Release { .. }));
    }

    #[test]
    fn a_path_source_with_escaped_characters_is_decoded() {
        let mut f = facts("/home/me/.cargo/bin/vett");
        f.crates2 = Some(
            r#"{"installs":{"vett-rs 0.4.0 (path+file:///home/me/My%20Projects/vett-rs/crates/vett-cli)":{}}}"#
                .into(),
        );
        f.checkouts = vec!["/home/me/My Projects/vett-rs".into()];
        assert_eq!(
            detect(&f),
            Install::Source {
                repo: "/home/me/My Projects/vett-rs".into(),
                exe: "/home/me/.cargo/bin/vett".into(),
                cargo_root: Some("/home/me/.cargo".into())
            }
        );
    }
}
