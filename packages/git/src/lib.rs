//! Git: the worktrees of the registered projects.

mod worktrees;

pub use worktrees::Worktrees;

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub fn package() -> Worktrees {
    Worktrees::default()
}
