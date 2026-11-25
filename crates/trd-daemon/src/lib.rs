//! The trd daemon: composition root, HTTP API, event bus.

pub mod bus;
pub mod config;
mod convert;
mod error;
pub mod lock;
mod routes;
pub mod state;

pub use routes::app;
