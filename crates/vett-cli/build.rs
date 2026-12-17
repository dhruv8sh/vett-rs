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

    if let Some(manifest_dir) = std::env::var_os("CARGO_MANIFEST_DIR") {
        let dir = PathBuf::from(manifest_dir);
        emit_if_exists(&dir.join("Cargo.toml"));
        emit_if_exists(&dir.join("src"));
    }

    emit_if_exists_opt(git_path("HEAD"));
    emit_if_exists_opt(git_path("index"));
    if let Some(common) = git(&["rev-parse", "--git-common-dir"]).map(PathBuf::from) {
        emit_if_exists(&common.join("packed-refs"));
        emit_if_exists(&common.join("refs/heads"));
        emit_if_exists(&common.join("refs/tags"));
    }
    if let Some(head_path) = git_path("HEAD")
        && let Ok(contents) = std::fs::read_to_string(head_path)
        && let Some(rel) = contents.trim().strip_prefix("ref: ")
    {
        emit_if_exists_opt(git_path(rel));
    }

    let sha = git(&["rev-parse", "--short=12", "HEAD"])
        .or_else(|| {
            std::env::var("GITHUB_SHA")
                .ok()
                .map(|s| s.chars().take(12).collect())
        })
        .unwrap_or_default();

    let ref_type = std::env::var("GITHUB_REF_TYPE").unwrap_or_default();
    let ref_name = std::env::var("GITHUB_REF_NAME").unwrap_or_default();

    let branch = non_empty_env("VETT_BUILD_BRANCH")
        .or_else(|| resolve_branch(&ref_type, &ref_name))
        .unwrap_or_default();

    let tag = non_empty_env("VETT_BUILD_TAG")
        .or_else(|| git(&["describe", "--tags", "--exact-match", "HEAD"]))
        .or_else(|| (ref_type == "tag" && !ref_name.is_empty()).then_some(ref_name))
        .unwrap_or_default();

    let dirty =
        git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|out| !out.is_empty());

    println!("cargo:rustc-env=VETT_BUILD_SHA={sha}");
    println!("cargo:rustc-env=VETT_BUILD_BRANCH={branch}");
    println!("cargo:rustc-env=VETT_BUILD_TAG={tag}");
    println!(
        "cargo:rustc-env=VETT_BUILD_DIRTY={}",
        if dirty { "1" } else { "0" }
    );
}

fn resolve_branch(ref_type: &str, ref_name: &str) -> Option<String> {
    if let Some(branch) = git(&["symbolic-ref", "--short", "HEAD"]) {
        // `makepkg` checks git sources out onto a local `makepkg` branch. Treat it as `main`
        // only when `HEAD` matches `origin/main`, otherwise as detached (`None`) so PR/commit
        // builds stay `beta`.
        if branch == "makepkg" {
            let head = git(&["rev-parse", "HEAD"]);
            let origin_main = git(&["rev-parse", "--verify", "-q", "refs/remotes/origin/main"]);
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
    std::env::var(name).ok().filter(|v| !v.is_empty())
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

fn git_path(rel: &str) -> Option<PathBuf> {
    git(&["rev-parse", "--git-path", rel]).map(PathBuf::from)
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}
