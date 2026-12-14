//! The vett daemon: composition root, HTTP API, event bus.

pub mod agent;
pub mod bus;
pub mod config;
mod convert;
pub mod devices;
mod disk;
mod error;
mod extract;

pub mod listener;
pub mod lock;
mod routes;
mod run;
pub mod selection_fs;
pub mod sessions;
pub mod state;

pub use error::startup_error_body;
pub use lock::LockError;
pub(crate) use routes::add_version_header;
pub use routes::app;
pub use run::{RunOptions, preflight, run};
