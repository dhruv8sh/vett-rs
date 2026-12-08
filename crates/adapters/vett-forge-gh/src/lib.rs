//! `Forge` implemented by shelling out to the GitHub CLI.

pub mod args;
pub mod parse;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::{
    BoardInfo, BoardRef, Created, ForgeItem, Issue, IssueComment, ItemKind, ItemState, Label,
    LabelEdit, LinkedPr, ListQuery, Milestone, MilestoneEdit, NewIssue, NewLabel, NewMilestone,
    NewPr, ProjectItem, PullRequest, StateFilter,
};
use vett_core::ports::Forge;
use vett_core::project::RepoSlug;
use vett_core::review::{PostReview, ReviewRequest};
use vett_proc::Cmd;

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

    /// Overrides the 120 s limit on posting a review and fetching a project view's items.
    #[must_use]
    pub fn with_post_timeout(mut self, timeout: Duration) -> Self {
        self.post_timeout = timeout;
        self
    }

    async fn gh(&self, args: Vec<String>) -> Result<String, PortError> {
        self.run(Cmd::new(&self.bin).args(args).timeout(self.timeout))
            .await
    }

    /// Idempotent read query: retries once after a brief pause when GitHub returns a
    /// transient 502/503/504 gateway failure.
    async fn gh_read(&self, args: Vec<String>) -> Result<String, PortError> {
        match self.gh(args.clone()).await {
            Err(err) if is_transient_gateway(&err) => {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                self.gh(args).await
            }
            other => other,
        }
    }

    /// Like [`Self::gh`], with the long (`post_timeout`) limit for slow paginated reads.
    async fn gh_slow(&self, args: Vec<String>) -> Result<String, PortError> {
        self.run(Cmd::new(&self.bin).args(args).timeout(self.post_timeout))
            .await
    }

    async fn run(&self, cmd: Cmd) -> Result<String, PortError> {
        let out = cmd.missing_hint(MISSING_HINT).output().await?;
        if out.success() {
            Ok(out.stdout)
        } else {
            Err(parse::classify_output_failure(&out.stderr, &out.stdout))
        }
    }
}

fn is_transient_gateway(err: &PortError) -> bool {
    matches!(
        err.kind,
        PortErrorKind::Unavailable | PortErrorKind::Internal
    ) && {
        let message = err.message.to_ascii_lowercase();
        [
            "http 502",
            "http 503",
            "http 504",
            "bad gateway",
            "service unavailable",
            "gateway timeout",
        ]
        .iter()
        .any(|needle| message.contains(needle))
    }
}

#[async_trait]
impl Forge for GhForge {
    async fn list_prs(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<PullRequest>, PortError> {
        let json = self.gh_read(args::pr_list_args(repo, query)).await?;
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
        let json = self.gh_read(args::issue_list_args(repo, query)).await?;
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
        let json = self.gh_read(args::review_requests_args(repo)).await?;
        parse::parse_review_requests(repo, &json)
    }

    async fn review_requests_limited(
        &self,
        repo: &RepoSlug,
        limit: u32,
    ) -> Result<Vec<ReviewRequest>, PortError> {
        let json = self
            .gh_read(args::review_requests_args_with_limit(repo, limit))
            .await?;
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

    async fn issue_comments(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<IssueComment>, PortError> {
        let json = self.gh(args::issue_comments_args(repo, number)).await?;
        parse::parse_issue_comments(&json)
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
            let json = self.gh_read(args::project_items_args(repo, batch)).await?;
            found.extend(parse::parse_project_items(&json)?);
        }
        Ok(found)
    }

    async fn unresolved_threads(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, u32>, PortError> {
        let mut found = HashMap::new();
        for batch in numbers.chunks(args::PROJECT_ITEMS_BATCH) {
            let json = self.gh_read(args::review_threads_args(repo, batch)).await?;
            found.extend(parse::parse_unresolved_threads(&json)?);
        }
        Ok(found)
    }

    async fn list_labels(&self, repo: &RepoSlug) -> Result<Vec<Label>, PortError> {
        let json = self.gh(args::labels_args(repo)).await?;
        parse::parse_labels(repo, &json)
    }

    async fn create_milestone(
        &self,
        repo: &RepoSlug,
        milestone: &NewMilestone,
    ) -> Result<Milestone, PortError> {
        let out = self
            .create(
                args::milestone_write_args(repo, "POST", None),
                &args::new_milestone_body(milestone),
                repo,
                "milestone",
            )
            .await?;
        if !out.success() {
            return Err(Self::create_failure(&out, repo, "milestone"));
        }
        parse::parse_milestone(repo, &out.stdout)
    }

    async fn update_milestone(
        &self,
        repo: &RepoSlug,
        number: u64,
        edit: &MilestoneEdit,
    ) -> Result<Milestone, PortError> {
        let cmd = Cmd::new(&self.bin)
            .args(args::milestone_write_args(repo, "PATCH", Some(number)))
            .stdin(args::milestone_edit_body(edit).into_bytes())
            .timeout(self.timeout);
        let json = self.run(cmd).await?;
        parse::parse_milestone(repo, &json)
    }

    async fn delete_milestone(&self, repo: &RepoSlug, number: u64) -> Result<(), PortError> {
        self.gh(args::milestone_write_args(repo, "DELETE", Some(number)))
            .await?;
        Ok(())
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

    async fn set_pr_draft(
        &self,
        repo: &RepoSlug,
        number: u64,
        draft: bool,
    ) -> Result<(), PortError> {
        self.gh(args::set_pr_draft_args(repo, number, draft))
            .await?;
        Ok(())
    }

    async fn edit_labels(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        edit: &LabelEdit,
    ) -> Result<Vec<String>, PortError> {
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
        // `gh issue|pr edit` prints only the URL: read the labels the edit left.
        let json = self.gh(args::item_labels_args(repo, kind, number)).await?;
        parse::parse_item_labels(&json)
    }

    async fn create_label(&self, repo: &RepoSlug, label: &NewLabel) -> Result<Label, PortError> {
        let out = Cmd::new(&self.bin)
            .args(args::create_label_args(repo, label))
            .timeout(self.timeout)
            .missing_hint(MISSING_HINT)
            .output()
            .await?;
        if !out.success() {
            if parse::label_exists(&out.stdout) {
                return Err(PortError::new(
                    PortErrorKind::Conflict,
                    format!("{repo} already has label `{}`", label.name),
                ));
            }
            return Err(parse::classify_output_failure(&out.stderr, &out.stdout));
        }
        parse::parse_created_label(repo, &out.stdout)
    }

    async fn set_parent(
        &self,
        repo: &RepoSlug,
        child: u64,
        parent: Option<u64>,
    ) -> Result<(), PortError> {
        let ids = self.issue_ids(repo, child, parent).await?;
        let (mutation, issue) = match (ids.b, ids.a_parent) {
            (Some(new), current) if current.as_ref() != Some(&new) => (args::ADD_SUB_ISSUE, new),
            (None, Some(current)) => (args::REMOVE_SUB_ISSUE, current),
            // Already its parent, or unlinking an issue without one.
            _ => return Ok(()),
        };
        self.gh(args::mutation_args(
            mutation,
            &[("issue", &issue), ("sub", &ids.a)],
        ))
        .await?;
        Ok(())
    }

    async fn set_blocked_by(
        &self,
        repo: &RepoSlug,
        number: u64,
        by: u64,
        blocked: bool,
    ) -> Result<(), PortError> {
        let ids = self.issue_ids(repo, number, Some(by)).await?;
        let mutation = if blocked {
            args::ADD_BLOCKED_BY
        } else {
            args::REMOVE_BLOCKED_BY
        };
        let by = ids.b.unwrap_or_default();
        self.gh(args::mutation_args(
            mutation,
            &[("issue", &ids.a), ("by", &by)],
        ))
        .await?;
        Ok(())
    }

    async fn pr_for_head(&self, repo: &RepoSlug, head: &str) -> Result<Option<Created>, PortError> {
        let json = self.gh(args::pr_for_head_args(repo, head)).await?;
        parse::parse_pr_for_head(&json)
    }

    async fn create_pr(&self, repo: &RepoSlug, pr: &NewPr) -> Result<Created, PortError> {
        let out = self
            .create(
                args::create_pr_args(repo, pr),
                &pr.body,
                repo,
                "pull request",
            )
            .await?;
        if !out.success() {
            if let Some(url) = parse::already_exists_url(&out.stderr) {
                return Err(PortError::new(
                    PortErrorKind::Conflict,
                    format!("a pull request for {} already exists: {url}", pr.head),
                )
                .with_hint(url));
            }
            return Err(Self::create_failure(&out, repo, "pull request"));
        }
        parse::parse_created(&out.stdout, ItemKind::Pr)
    }

    async fn create_issue(&self, repo: &RepoSlug, issue: &NewIssue) -> Result<Created, PortError> {
        if let Some(name) = issue.labels.iter().find(|n| n.contains(',')) {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("cannot add label `{name}`: gh splits label names on commas"),
            ));
        }
        let out = self
            .create(
                args::create_issue_args(repo, issue),
                &issue.body,
                repo,
                "issue",
            )
            .await?;
        if !out.success() {
            return Err(Self::create_failure(&out, repo, "issue"));
        }
        parse::parse_created(&out.stdout, ItemKind::Issue)
    }

    async fn board(&self, repo: &RepoSlug, board: &BoardRef) -> Result<BoardInfo, PortError> {
        let json = self.gh(args::boards_args(repo)).await?;
        Ok(parse::parse_board(&json, repo, board)?.info)
    }

    async fn add_to_board(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
        url: &str,
        status: Option<&str>,
    ) -> Result<(), PortError> {
        let json = self.gh(args::boards_args(repo)).await?;
        let detail = parse::parse_board(&json, repo, board)?;
        // Checked before the item is added, so a bad Status adds nothing.
        let option = match status {
            None => None,
            Some(wanted) => {
                let Some((field, options)) = &detail.status_field else {
                    return Err(PortError::new(
                        PortErrorKind::Invalid,
                        format!("board {} has no Status field", detail.info.title),
                    ));
                };
                let Some((option, _)) = options.iter().find(|(_, n)| n == wanted) else {
                    return Err(PortError::new(
                        PortErrorKind::Invalid,
                        format!("board {} has no Status `{wanted}`", detail.info.title),
                    ));
                };
                Some((field.clone(), option.clone()))
            }
        };
        let added = self
            .gh(args::item_add_args(
                detail.info.number,
                &detail.info.owner,
                url,
            ))
            .await?;
        let item = parse::parse_item_add(&added)?;
        if let Some((field, option)) = option {
            self.gh(args::item_edit_args(&item, &detail.id, &field, &option))
                .await?;
        }
        Ok(())
    }

    async fn linked_boards(&self, repo: &RepoSlug) -> Result<Vec<(u64, String)>, PortError> {
        let json = self.gh(args::boards_args(repo)).await?;
        parse::parse_linked_boards(&json)
    }

    async fn project_views(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
    ) -> Result<Vec<vett_core::project_view::ProjectView>, PortError> {
        let json = self.gh(args::project_views_args(repo)).await?;
        parse::parse_project_views(&json, repo, board)
    }

    async fn project_snapshot(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
        filter: Option<&str>,
    ) -> Result<vett_core::project_view::ProjectSnapshot, PortError> {
        let detail = parse::parse_board(&self.gh(args::boards_args(repo)).await?, repo, board)?;
        let json = self
            .gh_slow(args::project_snapshot_args(
                &detail.info.owner,
                detail.owner_is_org,
                detail.info.number,
                filter,
            ))
            .await?;
        parse::parse_project_snapshot(&json)
    }
}

impl GhForge {
    /// The node ids of issues `a` (and its parent) and `b` of `repo`.
    async fn issue_ids(
        &self,
        repo: &RepoSlug,
        a: u64,
        b: Option<u64>,
    ) -> Result<parse::IssueIds, PortError> {
        let json = self.gh(args::issue_ids_args(repo, a, b)).await?;
        parse::parse_issue_ids(&json, a, b)
    }

    /// Runs a creating `gh` command with `body` on stdin. A timeout while it may have been
    /// sent is reported as maybe created.
    async fn create(
        &self,
        args: Vec<String>,
        body: &str,
        repo: &RepoSlug,
        what: &str,
    ) -> Result<vett_proc::ProcOutput, PortError> {
        let cmd = Cmd::new(&self.bin)
            .args(args)
            .stdin(body.as_bytes().to_vec())
            .timeout(self.post_timeout)
            .missing_hint(MISSING_HINT);
        match cmd.output().await {
            Ok(out) => Ok(out),
            Err(e) if e.kind == PortErrorKind::Unavailable => {
                Err(maybe_created(repo, what, &e.message))
            }
            Err(e) => Err(e),
        }
    }

    fn create_failure(out: &vett_proc::ProcOutput, repo: &RepoSlug, what: &str) -> PortError {
        if parse::post_may_have_succeeded(&out.stderr) {
            return maybe_created(repo, what, out.stderr.trim());
        }
        parse::classify_output_failure(&out.stderr, &out.stdout)
    }
}

/// An error for a creation whose outcome is unknown (kind `Unavailable`).
fn maybe_created(repo: &RepoSlug, what: &str, cause: &str) -> PortError {
    PortError::new(
        PortErrorKind::Unavailable,
        format!("the {what} may already be created on GitHub ({cause})"),
    )
    .with_hint(format!(
        "check https://github.com/{repo} before trying again"
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gateway_failures_are_transient() {
        let err = |kind, msg: &str| PortError::new(kind, msg);
        assert!(is_transient_gateway(&err(
            PortErrorKind::Unavailable,
            "gh: Bad Gateway (HTTP 502)"
        )));
        assert!(is_transient_gateway(&err(
            PortErrorKind::Internal,
            "HTTP 504: Gateway Timeout"
        )));
        // A number that merely contains 502 is not a gateway failure.
        assert!(!is_transient_gateway(&err(
            PortErrorKind::Internal,
            "could not resolve pull request #502"
        )));
        assert!(!is_transient_gateway(&err(PortErrorKind::Auth, "HTTP 502")));
    }
}
