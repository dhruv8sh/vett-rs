//! GitHub: open pull requests with their stacks and merge train, the reviews that wait for you
//! with their agents' runs, issues and boards, CI, and milestones with their issues and releases.

mod board;
mod ci;
mod issues;
mod milestones;
mod prs;
mod releases;
mod reviews;
mod stacks;
mod train;

pub use board::Board;
pub use ci::Ci;
pub use issues::Issues;
pub use milestones::Milestones;
pub use prs::Prs;
pub use releases::Releases;
pub use reviews::{DRAFTS, REQUESTS, RUNS, Reviews};
pub use stacks::Stacks;
pub use train::Train;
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
        .with(&["stacks"], &[], Stacks::default())
        .with(&["train"], &[], Train)
        .with(&["issues"], &[], Issues)
        .with(&["board"], &[], Board)
        .with(&["ci"], &[], Ci)
        .with(&["releases"], &[], Releases)
}
