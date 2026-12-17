//! The daemon's HTTP contract: request/response types, error envelope, routes and exit codes.

pub mod build;
mod dto;
mod error;
pub mod flow;
mod issue_graph;
mod milestones;
pub mod posting;
pub mod query;
pub mod routes;
pub mod text;
pub mod trace;
pub mod units;

pub use dto::*;
pub use error::*;
pub use issue_graph::*;
pub use milestones::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
