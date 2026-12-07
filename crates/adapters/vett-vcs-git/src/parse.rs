use std::path::PathBuf;

use vett_core::project::RepoSlug;
use vett_core::vcs::WorktreeEntry;

/// A remote URL reduced to the host it talks to and the repository path on that host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAddr {
    pub host: String,
    pub path: String,
    /// Reached over SSH, so `host` may be an alias from the SSH configuration.
    pub ssh: bool,
}

/// Splits the URL forms git accepts for a network remote: `scheme://[user@]host[:port]/path`
/// and the scp-like `[user@]host:path`. Local paths and `file://` URLs give `None`.
pub fn split_remote(url: &str) -> Option<RemoteAddr> {
    let url = url.trim();
    if let Some((scheme, rest)) = url.split_once("://") {
        let ssh = match scheme.to_ascii_lowercase().as_str() {
            "ssh" | "git+ssh" | "ssh+git" => true,
            "https" | "http" | "git" => false,
            _ => return None,
        };
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = host.split_once(':').map_or(host, |(h, _)| h);
        return addr(host, path, ssh);
    }
    // git treats `host:path` as scp-like only when no slash comes before the first colon.
    let (before, path) = url.split_once(':')?;
    if before.contains('/') {
        return None;
    }
    let host = before.rsplit_once('@').map_or(before, |(_, h)| h);
    addr(host, path, true)
}

fn addr(host: &str, path: &str, ssh: bool) -> Option<RemoteAddr> {
    // A host starting with `-` would be read as an option by `ssh -G`.
    if host.is_empty() || host.starts_with('-') {
        return None;
    }
    Some(RemoteAddr {
        host: host.to_string(),
        path: path.to_string(),
        ssh,
    })
}

pub fn is_github_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("github.com") || host.eq_ignore_ascii_case("www.github.com")
}

/// `owner/name` from a repository path such as `/owner/name.git/`.
pub fn slug_from_path(path: &str) -> Option<RepoSlug> {
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    path.parse().ok()
}

/// The GitHub repository `url` names when its host is literally GitHub.
pub fn parse_github_remote(url: &str) -> Option<RepoSlug> {
    let addr = split_remote(url)?;
    is_github_host(&addr.host)
        .then(|| slug_from_path(&addr.path))
        .flatten()
}

/// The `hostname` line of `ssh -G` output: the host an SSH alias really connects to.
pub fn ssh_hostname(ssh_g: &str) -> Option<&str> {
    ssh_g
        .lines()
        .find_map(|line| line.strip_prefix("hostname "))
        .map(str::trim)
}

pub fn parse_worktree_porcelain(text: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.extend(current.take());
            current = Some(WorktreeEntry {
                path: PathBuf::from(path),
                branch: None,
                head: String::new(),
                detached: false,
                bare: false,
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        if let Some(head) = line.strip_prefix("HEAD ") {
            entry.head = head.to_string();
        } else if let Some(branch) = line.strip_prefix("branch ") {
            entry.branch = Some(
                branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_string(),
            );
        } else if line == "detached" {
            entry.detached = true;
        } else if line == "bare" {
            entry.bare = true;
        }
    }
    entries.extend(current);
    entries
}
