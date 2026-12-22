//! Choosing the branch a new task starts from: the context an agent gets, and how its
//! answer is checked.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::forge::{ForgeItem, LinkedPr, PullRequest};
use crate::project::RepoSlug;
use crate::review::hidden_marks;

/// At most this many remote branches go to the agent.
pub const MAX_BRANCHES: usize = 200;
/// The longest reason kept, in characters.
pub const MAX_REASON: usize = 200;

/// The issue a task is started from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueContext {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
}

/// Everything an agent sees when it picks a base branch. All of it is untrusted data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseContext {
    pub issue: Option<IssueContext>,
    /// The issue's milestone title.
    pub milestone: Option<String>,
    /// Base branches of the pull requests linked to (closing) the issue, deduplicated, in
    /// order.
    pub linked_pr_bases: Vec<String>,
    /// Base branches of the other open pull requests in the milestone, with how many PRs
    /// target each: most first, then by name.
    pub milestone_pr_bases: Vec<(String, usize)>,
    pub default_branch: String,
    /// Remote branches, most recently committed to first, at most [`MAX_BRANCHES`].
    pub branches: Vec<String>,
}

impl BaseContext {
    /// Whether `branch` is one the agent may pick: a listed branch or the default branch.
    pub fn knows(&self, branch: &str) -> bool {
        branch == self.default_branch || self.branches.iter().any(|b| b == branch)
    }
}

/// An agent's pick (or the checked result of one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseSuggestion {
    pub base: String,
    pub reason: String,
}

/// Assembles the context. `linked` are the issue's linked PRs (any state); `milestone_prs`
/// are open PRs of the repository, of which those in `milestone` (other than the linked
/// ones) count. `branches` is capped at [`MAX_BRANCHES`].
pub fn build_context(
    issue: Option<&ForgeItem>,
    linked: &[LinkedPr],
    milestone_prs: &[PullRequest],
    default_branch: &str,
    mut branches: Vec<String>,
) -> BaseContext {
    let milestone = issue.and_then(|i| i.milestone.clone());
    let mut linked_pr_bases: Vec<String> = Vec::new();
    for pr in linked {
        if !pr.base_ref.is_empty() && !linked_pr_bases.contains(&pr.base_ref) {
            linked_pr_bases.push(pr.base_ref.clone());
        }
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    if let Some(title) = milestone.as_deref() {
        for pr in milestone_prs {
            let linked_here = linked.iter().any(|l| l.number == pr.number);
            if pr.milestone.as_deref() == Some(title) && !linked_here && !pr.base_ref.is_empty() {
                *counts.entry(pr.base_ref.as_str()).or_default() += 1;
            }
        }
    }
    let mut milestone_pr_bases: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(b, n)| (b.to_string(), n))
        .collect();
    milestone_pr_bases.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    branches.truncate(MAX_BRANCHES);
    BaseContext {
        issue: issue.map(|i| IssueContext {
            repo: i.repo.clone(),
            number: i.number,
            title: i.title.clone(),
            body: i.body.clone(),
            url: i.url.clone(),
        }),
        milestone,
        linked_pr_bases,
        milestone_pr_bases,
        default_branch: default_branch.to_string(),
        branches,
    }
}

/// One line without hidden characters: whitespace runs (newlines included) become one
/// space, and the text is cut to `max` characters (the last one `…` when cut).
pub fn one_line(text: &str, max: usize) -> String {
    let cleaned: String = hidden_marks(text)
        .filter_map(|(c, hidden)| (!hidden).then_some(c))
        .collect();
    let line = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// Checks an agent's pick against `ctx`: an unknown branch becomes the default branch, and
/// the reason says so. The reason is always one clean line of at most [`MAX_REASON`]
/// characters.
pub fn validate(ctx: &BaseContext, raw: BaseSuggestion) -> BaseSuggestion {
    let BaseSuggestion { base, reason } = raw;
    let base = base.trim();
    if ctx.knows(base) {
        let reason = one_line(&reason, MAX_REASON);
        return BaseSuggestion {
            base: base.to_string(),
            reason: if reason.is_empty() {
                "no reason given".to_string()
            } else {
                reason
            },
        };
    }
    let picked = one_line(base, 60);
    BaseSuggestion {
        base: ctx.default_branch.clone(),
        reason: one_line(
            &format!(
                "the agent picked `{picked}`, which is not a known branch; using the default \
                 branch"
            ),
            MAX_REASON,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::{ItemKind, ItemState};

    fn ts() -> crate::Timestamp {
        "2026-11-01T00:00:00Z".parse().unwrap()
    }

    fn slug() -> RepoSlug {
        RepoSlug::new("acme", "widget")
    }

    fn issue(milestone: Option<&str>) -> ForgeItem {
        ForgeItem {
            repo: slug(),
            kind: ItemKind::Issue,
            number: 40,
            title: "Crash".into(),
            author: "octocat".into(),
            state: ItemState::Open,
            url: "https://github.com/acme/widget/issues/40".into(),
            milestone: milestone.map(str::to_string),
            labels: vec![],
            updated_at: ts(),
            body: "It crashes".into(),
            linked_prs: vec![],
            board_status: None,
            parent: None,
            blocked_by: Vec::new(),
        }
    }

    fn linked(number: u64, base: &str) -> LinkedPr {
        LinkedPr {
            number,
            title: format!("PR {number}"),
            author: "a".into(),
            state: ItemState::Open,
            url: String::new(),
            base_ref: base.into(),
            board_status: None,
        }
    }

    fn pr(number: u64, milestone: Option<&str>, base: &str) -> PullRequest {
        PullRequest {
            repo: slug(),
            number,
            title: String::new(),
            author: "a".into(),
            state: ItemState::Open,
            is_draft: false,
            url: String::new(),
            head_ref: format!("b{number}"),
            cross_repository: false,
            base_ref: base.into(),
            milestone: milestone.map(str::to_string),
            labels: vec![],
            updated_at: ts(),
            board_status: None,
            reviews: crate::forge::PrReviews::default(),
            mergeable: crate::forge::MergeState::Unknown,
            ci_status: None,
            unresolved_threads: None,
        }
    }

    fn ctx() -> BaseContext {
        build_context(
            None,
            &[],
            &[],
            "main",
            vec!["main".into(), "release/2.1".into()],
        )
    }

    #[test]
    fn linked_pr_bases_are_deduplicated_in_order_and_skip_unknown() {
        let c = build_context(
            Some(&issue(Some("v2.1"))),
            &[
                linked(1, "release/2.1"),
                linked(2, ""),
                linked(3, "main"),
                linked(4, "release/2.1"),
            ],
            &[],
            "main",
            vec![],
        );
        assert_eq!(c.linked_pr_bases, ["release/2.1", "main"]);
        assert_eq!(c.milestone.as_deref(), Some("v2.1"));
        let i = c.issue.unwrap();
        assert_eq!((i.number, i.body.as_str()), (40, "It crashes"));
    }

    #[test]
    fn milestone_pr_bases_count_other_prs_of_the_milestone_only() {
        let c = build_context(
            Some(&issue(Some("v2.1"))),
            &[linked(1, "release/2.1")],
            &[
                pr(1, Some("v2.1"), "release/2.1"), // the linked PR: not counted again
                pr(2, Some("v2.1"), "release/2.1"),
                pr(3, Some("v2.1"), "release/2.1"),
                pr(4, Some("v2.1"), "main"),
                pr(5, Some("v3"), "next"),
                pr(6, None, "main"),
                pr(7, Some("v2.1"), ""),
            ],
            "main",
            vec![],
        );
        assert_eq!(
            c.milestone_pr_bases,
            [("release/2.1".to_string(), 2), ("main".to_string(), 1)]
        );
        // Without an issue (or a milestone) there is nothing to count.
        let c = build_context(None, &[], &[pr(2, Some("v2.1"), "x")], "main", vec![]);
        assert!(c.milestone_pr_bases.is_empty() && c.milestone.is_none());
    }

    #[test]
    fn branches_are_capped() {
        let many: Vec<String> = (0..MAX_BRANCHES + 50).map(|i| format!("b{i}")).collect();
        let c = build_context(None, &[], &[], "main", many);
        assert_eq!(c.branches.len(), MAX_BRANCHES);
        assert_eq!(c.branches[0], "b0");
    }

    #[test]
    fn a_known_branch_is_kept_and_the_default_always_counts() {
        let s = validate(
            &ctx(),
            BaseSuggestion {
                base: " release/2.1 ".into(),
                reason: "linked PR targets it".into(),
            },
        );
        assert_eq!(s.base, "release/2.1");
        assert_eq!(s.reason, "linked PR targets it");
        let mut c = ctx();
        c.branches.clear();
        assert_eq!(
            validate(
                &c,
                BaseSuggestion {
                    base: "main".into(),
                    reason: String::new()
                }
            ),
            BaseSuggestion {
                base: "main".into(),
                reason: "no reason given".into()
            }
        );
    }

    #[test]
    fn an_unknown_branch_falls_back_to_the_default_with_a_reason() {
        let s = validate(
            &ctx(),
            BaseSuggestion {
                base: "feature/\u{1b}[31mevil".into(),
                reason: "trust me".into(),
            },
        );
        assert_eq!(s.base, "main");
        assert!(s.reason.contains("not a known branch"), "{}", s.reason);
        assert!(s.reason.contains("default branch"), "{}", s.reason);
        assert!(!s.reason.contains('\u{1b}'));
    }

    #[test]
    fn the_reason_is_one_clean_capped_line() {
        let s = validate(
            &ctx(),
            BaseSuggestion {
                base: "main".into(),
                reason: "a\u{202e}b\u{200b}c\n\nsecond\r\tline \u{1b}".into(),
            },
        );
        assert_eq!(s.reason, "abc second line");
        let s = validate(
            &ctx(),
            BaseSuggestion {
                base: "main".into(),
                reason: "x".repeat(500),
            },
        );
        assert_eq!(s.reason.chars().count(), MAX_REASON);
        assert!(s.reason.ends_with('…'));
    }
}
