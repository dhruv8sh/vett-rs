//! `Forge` implemented by shelling out to the GitHub CLI.

pub mod args;
pub mod parse;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use trd_core::error::{PortError, PortErrorKind};
use trd_core::forge::{
    ForgeItem, Issue, ItemKind, ItemState, Label, LabelEdit, LinkedPr, ListQuery, Milestone,
    ProjectItem, PullRequest, StateFilter,
};
use trd_core::ports::Forge;
use trd_core::project::RepoSlug;
use trd_core::review::{PostReview, ReviewRequest};
use trd_proc::Cmd;

const MISSING_HINT: &str =
    "install the GitHub CLI from https://cli.github.com and run `gh auth login`";

pub struct GhForge {
    bin: PathBuf,
    timeout: Duration,
    /// Creating a review is slower than a read and must not be abandoned lightly.
    post_timeout: Duration,
}

impl GhForge {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            timeout: Duration::from_secs(30),
            post_timeout: Duration::from_secs(120),
        }
    }

    /// Overrides the 120 s limit on posting a review.
    #[must_use]
    pub fn with_post_timeout(mut self, timeout: Duration) -> Self {
        self.post_timeout = timeout;
        self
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
            Err(parse::classify_output_failure(&out.stderr, &out.stdout))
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
        let cmd = Cmd::new(&self.bin)
            .args(args::post_review_args(repo, number))
            .stdin(args::post_review_body(review))
            .timeout(self.post_timeout)
            .missing_hint(MISSING_HINT);
        let out = match cmd.output().await {
            Ok(out) => out,
            // Timed out while the request may have been in flight.
            Err(e) if e.kind == PortErrorKind::Unavailable => {
                return Err(maybe_posted(repo, number, &e.message));
            }
            // Never started (gh missing, cannot run): nothing was sent.
            Err(e) => return Err(e),
        };
        if !out.success() {
            if parse::post_may_have_succeeded(&out.stderr) {
                return Err(maybe_posted(repo, number, out.stderr.trim()));
            }
            return Err(parse::classify_output_failure(&out.stderr, &out.stdout));
        }
        // GitHub answered success but not with a review we understand.
        let url = parse::parse_review_url(&out.stdout)
            .map_err(|e| maybe_posted(repo, number, &e.message))?;
        Ok(url)
    }

    async fn issue(&self, repo: &RepoSlug, number: u64) -> Result<ForgeItem, PortError> {
        let json = self.gh(args::issue_args(repo, number)).await?;
        parse::parse_issue(repo, &json)
    }

    async fn list_milestones(&self, repo: &RepoSlug) -> Result<Vec<Milestone>, PortError> {
        let json = self.gh(args::milestones_args(repo)).await?;
        parse::parse_milestones(repo, &json)
    }

    async fn milestone_items(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<ForgeItem>, PortError> {
        let json = self.gh(args::milestone_items_args(repo, number)).await?;
        parse::parse_milestone_items(repo, &json)
    }

    async fn milestone_linked_prs(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<HashMap<u64, Vec<LinkedPr>>, PortError> {
        let json = self
            .gh(args::milestone_linked_prs_args(repo, number))
            .await?;
        parse::parse_linked_prs(&json)
    }

    async fn project_items(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, Vec<ProjectItem>>, PortError> {
        let mut found = HashMap::new();
        for batch in numbers.chunks(args::PROJECT_ITEMS_BATCH) {
            let json = self.gh(args::project_items_args(repo, batch)).await?;
            found.extend(parse::parse_project_items(&json)?);
        }
        Ok(found)
    }

    async fn list_labels(&self, repo: &RepoSlug) -> Result<Vec<Label>, PortError> {
        let json = self.gh(args::labels_args(repo)).await?;
        parse::parse_labels(repo, &json)
    }

    async fn set_milestone(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        milestone: Option<&str>,
    ) -> Result<(), PortError> {
        self.gh(args::set_milestone_args(repo, kind, number, milestone))
            .await?;
        Ok(())
    }

    async fn edit_labels(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        edit: &LabelEdit,
    ) -> Result<(), PortError> {
        if let Some(name) = edit
            .add
            .iter()
            .chain(&edit.remove)
            .find(|n| n.contains(','))
        {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("cannot edit label `{name}`: gh splits label names on commas"),
            )
            .with_hint("change it on github.com instead"));
        }
        self.gh(args::edit_labels_args(repo, kind, number, edit))
            .await?;
        Ok(())
    }
}

/// An error for a post whose outcome is unknown. Kind `Unavailable`; the message starts
/// with "the review may already be posted" and the hint names the PR to check, so callers
/// and users never retry blindly.
fn maybe_posted(repo: &RepoSlug, number: u64, cause: &str) -> PortError {
    PortError::new(
        PortErrorKind::Unavailable,
        format!("the review may already be posted on GitHub ({cause})"),
    )
    .with_hint(format!(
        "check https://github.com/{repo}/pull/{number} for your review before posting again"
    ))
}
