//! GitHub: open pull requests, the reviews that wait for you with their agents' runs, and
//! milestones with their issues.

mod milestones;
mod prs;
mod reviews;

pub use milestones::Milestones;
pub use prs::Prs;
pub use reviews::{DRAFTS, REQUESTS, RUNS, Reviews};
use vett_sdk::Parts;

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub fn package() -> Parts {
    Parts::new()
        .with(&["prs"], &[], Prs)
        .with(
            &[REQUESTS, RUNS, DRAFTS],
            &["start_reviews", "set_review_guide", "forget_review_guide"],
            Reviews,
        )
        .with(
            &["milestones", "items"],
            &["new_milestone", "new_issue", "draft_issue"],
            Milestones,
        )
}
