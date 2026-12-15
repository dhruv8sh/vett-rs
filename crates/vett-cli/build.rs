//! Embeds git/CI provenance at compile time so `vett doctor` and `vett gui` know whether
//! this binary is a tagged release, a `main` build, or a `beta` branch/dirty build.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    for var in ["GITHUB_REF_NAME", "GITHUB_REF_TYPE", "GITHUB_SHA"] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let git_dir = git(&["rev-parse", "--git-dir"]).map(PathBuf::from);
    if let Some(dir) = &git_dir {
        let head = dir.join("HEAD");
        if head.exists() {
            println!("cargo:rerun-if-changed={}", head.display());
            if let Ok(contents) = std::fs::read_to_string(&head)
                && let Some(rel) = contents.trim().strip_prefix("ref: ")
            {
                let ref_path = dir.join(rel);
                if ref_path.exists() {
                    println!("cargo:rerun-if-changed={}", ref_path.display());
                }
            }
        }
        let packed = dir.join("packed-refs");
        if packed.exists() {
            println!("cargo:rerun-if-changed={}", packed.display());
        }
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

    let branch = git(&["symbolic-ref", "--short", "HEAD"])
        .or_else(|| (ref_type == "branch" && !ref_name.is_empty()).then_some(ref_name.clone()))
        .unwrap_or_default();

    let tag = git(&["describe", "--tags", "--exact-match", "HEAD"])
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

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}
