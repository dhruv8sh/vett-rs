//! Short labels for the phone's narrow rows. Each returns text plus a [`Tone`]
//! so the view picks colours without knowing what the states mean.

use vett_api::{CiStatusDto, PullRequestDto, ReviewStatusDto};

/// How a label should look; the views map this to colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Bad,
    Waiting,
    Quiet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub text: String,
    pub tone: Tone,
}

impl Badge {
    fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }
}

/// `CI`, `CI 2/9` failing, `CI 3/9` pending (the tone tells which), or `None`
/// when the PR has no checks.
pub fn ci(status: Option<&CiStatusDto>) -> Option<Badge> {
    let status = status?;
    let state = status.state.as_deref()?;
    Some(match state {
        "success" => Badge::new("CI", Tone::Good),
        "failure" => Badge::new(
            format!("CI {}/{}", status.failed.len(), status.total),
            Tone::Bad,
        ),
        "pending" => Badge::new(
            format!("CI {}/{}", status.pending, status.total),
            Tone::Waiting,
        ),
        other => Badge::new(format!("CI {other}"), Tone::Quiet),
    })
}

/// `approved`, `changes`, `review pending`, or `None` when nothing happened yet.
pub fn review(status: Option<&ReviewStatusDto>) -> Option<Badge> {
    Some(match status?.status.as_str() {
        "approved" => Badge::new("approved", Tone::Good),
        "changes_requested" => Badge::new("changes", Tone::Bad),
        "pending" => Badge::new("review pending", Tone::Waiting),
        _ => return None,
    })
}

/// A task status as a badge.
pub fn task_status(status: &str) -> Badge {
    let tone = match status {
        "done" => Tone::Good,
        "blocked" => Tone::Bad,
        "in_progress" | "in_review" | "claimed" => Tone::Waiting,
        _ => Tone::Quiet,
    };
    Badge::new(status.replace('_', " "), tone)
}

/// A review run's state.
pub fn review_state(state: &str) -> Badge {
    let tone = match state {
        "drafted" | "running" | "queued" => Tone::Waiting,
        "posted" => Tone::Good,
        "failed" => Tone::Bad,
        _ => Tone::Quiet,
    };
    Badge::new(state, tone)
}

/// A build's state.
pub fn build_state(state: &str) -> Badge {
    let tone = match state {
        "succeeded" => Tone::Good,
        "failed" => Tone::Bad,
        "running" | "queued" => Tone::Waiting,
        _ => Tone::Quiet,
    };
    Badge::new(state, tone)
}

/// How much a PR needs the user's eye: lower sorts first.
pub(crate) fn pr_attention(pr: &PullRequestDto) -> u8 {
    let ci_failed = pr.ci_status.as_ref().and_then(|c| c.state.as_deref()) == Some("failure");
    let changes = pr.review_status.as_ref().map(|r| r.status.as_str()) == Some("changes_requested");
    let conflict = pr.mergeable == "conflicting";
    match (ci_failed || conflict, changes) {
        (true, _) => 0,
        (false, true) => 1,
        _ if pr.draft => 3,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ci_status(state: Option<&str>, failed: usize, total: u32, pending: u32) -> CiStatusDto {
        CiStatusDto {
            state: state.map(str::to_string),
            failed: (0..failed)
                .map(|i| vett_api::CiCheckDto {
                    name: format!("c{i}"),
                    state: "failure".into(),
                    detail: String::new(),
                    url: None,
                })
                .collect(),
            total,
            pending,
        }
    }

    #[test]
    fn ci_badges() {
        assert_eq!(ci(None), None);
        assert_eq!(ci(Some(&ci_status(None, 0, 0, 0))), None);
        assert_eq!(
            ci(Some(&ci_status(Some("success"), 0, 9, 0))).unwrap().text,
            "CI"
        );
        let bad = ci(Some(&ci_status(Some("failure"), 2, 9, 0))).unwrap();
        assert_eq!((bad.text.as_str(), bad.tone), ("CI 2/9", Tone::Bad));
        assert_eq!(
            ci(Some(&ci_status(Some("pending"), 0, 9, 3))).unwrap().text,
            "CI 3/9"
        );
    }

    #[test]
    fn review_badges() {
        let status = |s: &str| ReviewStatusDto {
            status: s.into(),
            comments: 0,
            changes_requested_by: vec![],
            approved_by: vec![],
            pending_from: vec![],
        };
        assert_eq!(review(Some(&status("approved"))).unwrap().tone, Tone::Good);
        assert_eq!(
            review(Some(&status("changes_requested"))).unwrap().text,
            "changes"
        );
        assert_eq!(review(Some(&status("none"))), None);
        assert_eq!(review(None), None);
    }

    #[test]
    fn run_states() {
        assert_eq!(review_state("drafted").tone, Tone::Waiting);
        assert_eq!(review_state("failed").tone, Tone::Bad);
        assert_eq!(
            build_state("cancelled"),
            Badge::new("cancelled", Tone::Quiet)
        );
        assert_eq!(build_state("succeeded").tone, Tone::Good);
    }

    #[test]
    fn task_status_reads_naturally() {
        assert_eq!(
            task_status("in_progress"),
            Badge::new("in progress", Tone::Waiting)
        );
        assert_eq!(task_status("blocked").tone, Tone::Bad);
    }
}
