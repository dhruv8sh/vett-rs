//! `vett`'s terminal UI.
//!
//! Elm-style: [`app::App`] is pure state, [`app::update`] turns a [`msg::Msg`] into state
//! changes plus [`effect::Effect`]s, [`ui::draw`] renders the state, and [`runtime`] does all
//! I/O (terminal, daemon calls, event stream). The TUI talks to the daemon only through
//! [`vett_client`].

pub mod app;
pub mod effect;
pub mod fmt;
pub mod msg;
pub mod refresh;
pub mod runtime;
pub mod scripted;
pub mod terminal;
pub mod theme;
pub mod ui;
pub mod views;
pub mod widgets;

#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod testutil;

pub use runtime::{Embed, Embedded, Options, run};
pub use scripted::run_scripted;
