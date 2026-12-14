use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::ProjectId;

/// A GitHub repository in `owner/name` form.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RepoSlug {
    pub owner: String,
    pub name: String,
}

impl RepoSlug {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            owner: owner.into(),
            name: name.into(),
        }
    }

    /// Labels a local-only project (no GitHub remote) where a slug is expected, e.g. in a
    /// warning: no owner, and it displays as just the project's name.
    pub fn local(project: impl Into<String>) -> Self {
        Self::new(String::new(), project)
    }
}

impl fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.owner.is_empty() {
            return f.write_str(&self.name);
        }
        write!(f, "{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not an `owner/name` repository")]
pub struct ParseSlugError(pub String);

impl FromStr for RepoSlug {
    type Err = ParseSlugError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.split_once('/') {
            Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/') => {
                Ok(Self::new(owner, name))
            }
            _ => Err(ParseSlugError(s.to_string())),
        }
    }
}

/// A registered local repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub root: PathBuf,
    /// GitHub `owner/name`, or `None` for a local-only repository without a GitHub remote.
    pub repo: Option<RepoSlug>,
    pub default_branch: String,
    pub registered_at: Timestamp,
}

impl Project {
    /// Returns the GitHub repository slug, or `Invalid` when the project has no GitHub remote.
    pub fn require_repo(&self) -> crate::error::CoreResult<&RepoSlug> {
        self.repo
            .as_ref()
            .ok_or_else(|| crate::error::CoreError::Invalid {
                message: format!("project `{}` has no GitHub remote configured", self.name),
                hint: Some(
                    "add one with `git remote add origin git@github.com:OWNER/REPO.git`"
                        .to_string(),
                ),
            })
    }
}
