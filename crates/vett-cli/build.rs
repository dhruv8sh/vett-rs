//! Embeds git/CI provenance at compile time so `vett doctor` and `vett gui` know whether
//! this binary is a tagged release, a `main` build, or a `beta` branch/dirty build.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    for var in [
        "GITHUB_REF_NAME",
        "GITHUB_REF_TYPE",
        "GITHUB_SHA",
        "VETT_BUILD_BRANCH",
        "VETT_BUILD_TAG",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let manifest_dir =
        std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from);
    emit_if_exists(&manifest_dir.join("Cargo.toml"));
    emit_if_exists(&manifest_dir.join("src"));

    // `cargo package` writes this file: a crates.io (or `cargo package`) source has no
    // checkout of its own, so neither a repository around it nor the CI job building it
    // (`cargo install vett-rs` in someone's workflow) describes this crate.
    let packaged = manifest_dir.join(".cargo_vcs_info.json").exists();
    let repo = (!packaged)
        .then(|| Repo::for_crate(&manifest_dir))
        .flatten();
    if let Some(repo) = &repo {
        repo.emit_rerun_paths();
        for input in repo.build_inputs() {
            emit_if_exists(&input.watch);
        }
    }
    let git = |args: &[&str]| repo.as_ref().and_then(|r| r.git(args));
    let ci_env = |name: &str| {
        (!packaged)
            .then(|| std::env::var(name).ok())
            .flatten()
            .unwrap_or_default()
    };

    let sha = git(&["rev-parse", "--short=12", "HEAD"])
        .or_else(|| non_empty(ci_env("GITHUB_SHA")).map(|s| s.chars().take(12).collect()))
        .unwrap_or_default();

    let ref_type = ci_env("GITHUB_REF_TYPE");
    let ref_name = ci_env("GITHUB_REF_NAME");

    let branch = non_empty_env("VETT_BUILD_BRANCH")
        .or_else(|| resolve_branch(repo.as_ref(), &ref_type, &ref_name))
        .unwrap_or_default();

    let tag = non_empty_env("VETT_BUILD_TAG")
        .or_else(|| git(&["describe", "--tags", "--exact-match", "HEAD"]))
        .or_else(|| (ref_type == "tag" && !ref_name.is_empty()).then_some(ref_name))
        .unwrap_or_default();

    // Only changes to what goes into the build count, and exactly those paths are watched,
    // so the flag follows edits and reverts alike. (Watching the whole checkout would
    // include `target/` and rebuild forever.)
    let dirty = repo.as_ref().is_some_and(|r| {
        let inputs = r.build_inputs();
        let mut args = vec!["status", "--porcelain", "--untracked-files=no", "--"];
        args.extend(inputs.iter().map(|i| i.pathspec.as_str()));
        r.git(&args).is_some()
    });

    println!("cargo:rustc-env=VETT_BUILD_SHA={sha}");
    println!("cargo:rustc-env=VETT_BUILD_BRANCH={branch}");
    println!("cargo:rustc-env=VETT_BUILD_TAG={tag}");
    println!(
        "cargo:rustc-env=VETT_BUILD_DIRTY={}",
        if dirty { "1" } else { "0" }
    );
}

/// The git checkout this crate was built from. Provenance is read only from a repository
/// that tracks this crate: git otherwise walks up to whatever `.git` encloses the source
/// (e.g. a dotfiles repo in `$HOME` around `~/.cargo/registry`) and reports its state.
struct Repo {
    dir: PathBuf,
}

impl Repo {
    fn for_crate(manifest_dir: &Path) -> Option<Self> {
        let repo = Self {
            dir: manifest_dir.to_path_buf(),
        };
        // Fails when the enclosing repository does not track this crate's manifest.
        repo.git(&["ls-files", "--error-unmatch", "--", "Cargo.toml"])?;
        Some(repo)
    }

    /// The files the build reads: this crate, the workspace's crates, and its manifest,
    /// lockfile and cargo config (vett's workspace keeps all of its members in `crates/`).
    fn build_inputs(&self) -> Vec<BuildInput> {
        // Empty (not printed by git) when this crate is the repository's root.
        let up = self.git(&["rev-parse", "--show-cdup"]).unwrap_or_default();
        let top = self.dir.join(up);
        let crate_inputs = ["Cargo.toml", "src"].map(|rel| BuildInput {
            watch: self.dir.join(rel),
            pathspec: rel.to_string(),
        });
        let workspace_inputs = ["crates", "Cargo.toml", "Cargo.lock", ".cargo"].map(|rel| {
            BuildInput {
                watch: top.join(rel),
                // `:/` makes the pathspec relative to the repository's root.
                pathspec: format!(":/{rel}"),
            }
        });
        crate_inputs.into_iter().chain(workspace_inputs).collect()
    }

    fn emit_rerun_paths(&self) {
        emit_if_exists_opt(self.git_path("HEAD"));
        emit_if_exists_opt(self.git_path("index"));
        if let Some(common) = self.path(&["rev-parse", "--git-common-dir"]) {
            emit_if_exists(&common.join("packed-refs"));
            emit_if_exists(&common.join("refs/heads"));
            emit_if_exists(&common.join("refs/tags"));
        }
        if let Some(head_path) = self.git_path("HEAD")
            && let Ok(contents) = std::fs::read_to_string(head_path)
            && let Some(rel) = contents.trim().strip_prefix("ref: ")
        {
            emit_if_exists_opt(self.git_path(rel));
        }
    }

    fn git_path(&self, rel: &str) -> Option<PathBuf> {
        self.path(&["rev-parse", "--git-path", rel])
    }

    /// Runs `git` for a path, made absolute: git prints it relative to `self.dir`.
    fn path(&self, args: &[&str]) -> Option<PathBuf> {
        self.git(args).map(|p| self.dir.join(p))
    }

    fn git(&self, args: &[&str]) -> Option<String> {
        let out = Command::new("git")
            // `git status` would otherwise refresh the index, which is watched.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

struct BuildInput {
    /// Passed to `cargo:rerun-if-changed` (a directory is watched recursively).
    watch: PathBuf,
    /// The same path for `git status`, relative to the crate's directory.
    pathspec: String,
}

fn resolve_branch(repo: Option<&Repo>, ref_type: &str, ref_name: &str) -> Option<String> {
    if let Some(repo) = repo
        && let Some(branch) = repo.git(&["symbolic-ref", "--short", "HEAD"])
    {
        // `makepkg` checks git sources out onto a local `makepkg` branch. Treat it as `main`
        // only when `HEAD` matches `origin/main`, otherwise as detached (`None`) so PR/commit
        // builds stay `beta`.
        if branch == "makepkg" {
            let head = repo.git(&["rev-parse", "HEAD"]);
            let origin_main =
                repo.git(&["rev-parse", "--verify", "-q", "refs/remotes/origin/main"]);
            if head.is_some() && head == origin_main {
                return Some("main".to_string());
            }
            return None;
        }
        return Some(branch);
    }
    (ref_type == "branch" && !ref_name.is_empty()).then(|| ref_name.to_string())
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(non_empty)
}

fn non_empty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

fn emit_if_exists(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn emit_if_exists_opt(path: Option<PathBuf>) {
    if let Some(p) = path {
        emit_if_exists(&p);
    }
}
