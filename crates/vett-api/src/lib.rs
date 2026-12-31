//! The daemon's HTTP contract: request/response types, error envelope, routes and exit codes.

pub mod build;
mod ci;
pub mod devices;
mod dto;
mod error;
mod issue_graph;
mod milestones;
pub mod moved;
mod packages;
mod pair_link;
pub mod posting;
pub mod routes;
mod scripts;
pub mod text;
pub mod units;
pub mod workflow;

pub use ci::*;
pub use devices::*;
pub use dto::*;
pub use error::*;
pub use issue_graph::*;
pub use milestones::*;
pub use packages::*;
pub use pair_link::PairLink;
pub use scripts::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
