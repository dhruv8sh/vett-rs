//! `vett`'s terminal UI: a shell around tabs defined by Luau view packages.
//!
//! [`scripted::ScriptedApp`] is the shell as a state machine, [`scripted::render`] draws a
//! view's widget tree, and [`run`] does all I/O (terminal, the daemon's model socket,
//! launches). The TUI talks to the daemon only through [`vett_client`].

pub mod scripted;
pub mod terminal;
pub mod theme;

#[cfg(test)]
mod testutil;

pub use scripted::{Options, run};
