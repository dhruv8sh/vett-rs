//! `Forge` implemented by shelling out to the GitHub CLI.

pub mod args;
pub mod parse;

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use trd_core::error::PortError;
use trd_core::forge::{Issue, ItemState, ListQuery, PullRequest, StateFilter};
use trd_core::ports::Forge;
use trd_core::project::RepoSlug;
use trd_core::review::{PostReview, ReviewRequest};
use trd_proc::Cmd;

const MISSING_HINT: &str =
    "install the GitHub CLI from https://cli.github.com and run `gh auth login`";

pub struct GhForge {
    bin: PathBuf,
    timeout: Duration,
}

impl GhForge {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            timeout: Duration::from_secs(30),
        }
    }

    async fn gh(&self, args: Vec<String>) -> Result<String, PortError> {
        self.run(Cmd::new(&self.bin).args(args)).await
    }

    async fn run(&self, cmd: Cmd) -> Result<String, PortError> {
        let out = cmd
            .timeout(self.timeout)
            .missing_hint(MISSING_HINT)
            .output()
            .await?;
        if out.success() {
            Ok(out.stdout)
        } else {
            Err(parse::classify_failure(&out.stderr))
        }
    }
}

#[async_trait]
impl Forge for GhForge {
    async fn list_prs(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<PullRequest>, PortError> {
        let json = self.gh(args::pr_list_args(repo, query)).await?;
        let mut prs = parse::parse_prs(repo, &json)?;
        if query.state == StateFilter::Closed {
            prs.retain(|p| p.state != ItemState::Open);
        }
        Ok(prs)
    }

    async fn list_issues(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<Issue>, PortError> {
        let json = self.gh(args::issue_list_args(repo, query)).await?;
        parse::parse_issues(repo, &json)
    }

    async fn current_user(&self) -> Result<String, PortError> {
        let out = self
            .gh(vec![
                "api".into(),
                "user".into(),
                "--jq".into(),
                ".login".into(),
            ])
            .await?;
        Ok(out.trim().to_string())
    }

    async fn review_requests(&self, repo: &RepoSlug) -> Result<Vec<ReviewRequest>, PortError> {
        let json = self.gh(args::review_requests_args(repo)).await?;
        parse::parse_review_requests(repo, &json)
    }

    async fn pull_info(&self, repo: &RepoSlug, number: u64) -> Result<ReviewRequest, PortError> {
        let json = self.gh(args::pull_info_args(repo, number)).await?;
        parse::parse_pull_info(repo, &json)
    }

    async fn pr_head(&self, repo: &RepoSlug, number: u64) -> Result<String, PortError> {
        let json = self.gh(args::pr_head_args(repo, number)).await?;
        parse::parse_pr_head(&json)
    }

    async fn post_review(
        &self,
        repo: &RepoSlug,
        number: u64,
        review: &PostReview,
    ) -> Result<String, PortError> {
        let out = self
            .run(
                Cmd::new(&self.bin)
                    .args(args::post_review_args(repo, number))
                    .stdin(args::post_review_body(review)),
            )
            .await?;
        parse::parse_review_url(&out)
    }
}
