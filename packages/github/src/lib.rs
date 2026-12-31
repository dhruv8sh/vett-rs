//! GitHub: open pull requests with their stacks and merge train, the reviews that wait for you
//! with their agents' runs, issues and boards, CI, and milestones with their issues and releases.

mod board;
mod ci;
mod filters;
mod issue_text;
mod issues;
mod merge_method;
mod milestones;
mod notes;
mod prs;
mod releases;
mod reviews;
mod stacks;
mod tasks;
mod train;

pub use board::Board;
pub use ci::Ci;
pub use issues::Issues;
pub use milestones::Milestones;
pub use prs::Prs;
pub use releases::Releases;
pub use reviews::{DRAFTS, REQUESTS, RUNS, Reviews};
pub use stacks::Stacks;
use std::path::PathBuf;
use std::sync::Arc;

use vett_sdk::Parts;

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub fn package() -> Parts {
    package_in(std::env::var_os("VETT_PACKAGE_DIR").map(PathBuf::from))
}

/// [`package`] with its directory, where the merge train's order is saved.
pub fn package_in(dir: Option<PathBuf>) -> Parts {
    let train = Arc::new(train::Store::new(dir));
    Parts::new()
        .with(&["prs"], &[], Prs::new(train.clone()))
        .with(
            &[REQUESTS, RUNS, DRAFTS],
            &["start_reviews", "set_review_guide", "forget_review_guide"],
            Reviews::default(),
        )
        .with(
            &["milestones", "items"],
            &["new_milestone", "new_issue", "draft_issue"],
            Milestones::default(),
        )
        .with(&["stacks"], &[], Stacks::default())
        .with(&["train"], &[], train::Train::new(train))
        .with(&["issues"], &[], Issues::default())
        .with(&["board"], &[], Board::default())
        .with(&["ci"], &[], Ci)
        .with(&["releases"], &[], Releases)
}
