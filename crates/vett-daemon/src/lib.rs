//! The vett daemon: composition root, HTTP API, event bus.

pub mod agent;
pub mod bus;
pub mod config;
mod convert;
mod disk;
mod error;
mod extract;

pub mod executables;
pub mod listener;
pub mod lock;
pub mod models_server;
pub mod packages;
pub mod prims;
pub(crate) mod routes;
mod run;
pub mod selection_fs;
pub mod state;

pub use error::startup_error_body;
pub use lock::LockError;
pub use routes::app;
pub use run::{RunOptions, preflight, run};
