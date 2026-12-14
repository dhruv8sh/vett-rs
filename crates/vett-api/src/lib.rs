//! The daemon's HTTP contract: request/response types, error envelope, routes and exit codes.

pub mod build;
pub mod devices;
mod dto;
mod error;
mod issue_graph;
mod milestones;
pub mod posting;
pub mod routes;
mod sessions;
pub mod text;
pub mod units;

pub use devices::*;
pub use dto::*;
pub use error::*;
pub use issue_graph::*;
pub use milestones::*;
pub use sessions::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
