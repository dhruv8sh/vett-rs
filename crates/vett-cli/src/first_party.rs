//! The packages that ship with this vett.

use vett_host::first_party::FirstParty;

/// The binaries beside this executable and their manifests; `None` when the person opted
/// out (`VETT_NO_FIRST_PARTY`) or this executable cannot be located.
pub fn shipped() -> Option<FirstParty> {
    if std::env::var_os("VETT_NO_FIRST_PARTY").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    Some(FirstParty {
        bin_dir: exe.parent()?.to_path_buf(),
        manifests: vec![
            vett_pkg_builds::MANIFEST,
            vett_pkg_dashboard::MANIFEST,
            vett_pkg_milestones::MANIFEST,
            vett_pkg_prs::MANIFEST,
            vett_pkg_reviews::MANIFEST,
            vett_pkg_settings::MANIFEST,
            vett_pkg_tasks::MANIFEST,
            vett_pkg_worktrees::MANIFEST,
        ],
    })
}
