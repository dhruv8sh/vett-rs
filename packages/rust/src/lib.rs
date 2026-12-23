//! Rust: the build queue, test results, and the crates of the registered projects.

mod builds;
mod crates;
mod tests;

pub use builds::Builds;
pub use crates::Crates;
pub use tests::Tests;
use vett_sdk::Parts;

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub fn package() -> Parts {
    Parts::new()
        .with(&["builds"], &["submit_build"], Builds)
        .with(&["crates"], &[], Crates)
        .with(&["tests"], &[], Tests)
}
