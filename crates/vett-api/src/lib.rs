//! The daemon's HTTP contract: request/response types, error envelope, routes and exit codes.

pub mod build;
mod ci;
mod dto;
mod error;
mod issue_graph;
mod milestones;
pub mod moved;
mod packages;
pub mod posting;
pub mod routes;
mod scripts;
pub mod text;
pub mod units;

pub use ci::*;
pub use dto::*;
pub use error::*;
pub use issue_graph::*;
pub use milestones::*;
pub use packages::*;
pub use scripts::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
