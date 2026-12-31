//! What a package's tests need: a fake host talking to the package over real pipes, the list
//! model built by vett's own row and rule code, and widget trees checked by the real TUI
//! and GUI renderers.

#![allow(
    clippy::needless_pass_by_value,
    reason = "test calls read better with owned json! values"
)]

mod host;
mod manifest;
mod phone;
mod screen;
mod states;

pub use host::{FakeHost, Primitives};
pub use manifest::{Manifest, check_package};
pub use screen::{Screen, Submitted, effects_are_known};
pub use states::check_every_state;
