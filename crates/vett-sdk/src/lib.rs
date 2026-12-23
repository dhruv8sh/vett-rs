//! Write a vett package: an executable vett starts and talks to over stdin and stdout.
//!
//! Implement [`Package`] and call [`run`] from `main`. Every request from vett runs on its
//! own thread, so a slow [`Package::source`] does not delay rendering, and a function may
//! be re-entered while it waits for the host. Never write to stdout yourself; log to
//! stderr.

pub mod drawing;
mod frames;
#[cfg(feature = "egui")]
pub mod gui;
mod parts;
pub mod protocol;
mod runtime;
pub mod testing;
#[cfg(feature = "ratatui")]
pub mod tui;

#[cfg(feature = "egui")]
pub use egui;
#[cfg(feature = "ratatui")]
pub use ratatui;

pub use parts::Parts;
pub use runtime::{Host, Package, run, serve};
