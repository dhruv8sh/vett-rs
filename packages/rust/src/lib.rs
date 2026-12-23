//! Rust: the build queue, and the crates of the registered projects.

mod builds;
mod crates;

pub use builds::Builds;
pub use crates::Crates;
use vett_sdk::Parts;

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub fn package() -> Parts {
    Parts::new()
        .with(&["builds"], &["submit_build"], Builds)
        .with(&["crates"], &[], Crates)
}
