//! `ReleaseSource` implemented with `git ls-remote --tags`: no checkout, no GitHub token.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use vett_core::error::PortError;
use vett_core::ports::ReleaseSource;
use vett_proc::Cmd;

use crate::{GIT_REPO_ENV, MISSING_HINT};

/// Listing the tags talks to the network.
const LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(60);

/// The tags of the repository at `url`.
pub struct GitReleases {
    bin: PathBuf,
    url: String,
}

impl GitReleases {
    pub fn new(bin: impl Into<PathBuf>, url: impl Into<String>) -> Self {
        Self {
            bin: bin.into(),
            url: url.into(),
        }
    }
}

/// The tag names of `git ls-remote --tags --refs` output.
pub fn parse_ls_remote_tags(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .filter_map(|r| r.strip_prefix("refs/tags/"))
        .map(|t| t.trim_end_matches("^{}").to_string())
        .collect()
}

#[async_trait]
impl ReleaseSource for GitReleases {
    async fn release_tags(&self) -> Result<Vec<String>, PortError> {
        let out = GIT_REPO_ENV
            .iter()
            .fold(Cmd::new(&self.bin), Cmd::env_remove)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["ls-remote", "--tags", "--refs", &self.url])
            .timeout(LS_REMOTE_TIMEOUT)
            .missing_hint(MISSING_HINT)
            .output()
            .await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git ls-remote {} failed: {}",
                self.url,
                out.stderr.trim()
            )));
        }
        Ok(parse_ls_remote_tags(&out.stdout))
    }
}

#[cfg(test)]
mod tests {
    use super::parse_ls_remote_tags;

    #[test]
    fn tag_names_come_from_the_refs() {
        let out = "abc\trefs/tags/v0.4.0\ndef\trefs/tags/v0.4.1\n123\trefs/heads/main\n";
        assert_eq!(parse_ls_remote_tags(out), ["v0.4.0", "v0.4.1"]);
    }
}
