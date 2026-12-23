//! vett's package host and RON config files.
//!
//! A package is an executable built on `vett-sdk`. The [`Host`] runs one process per
//! package listed in `vett.ron` and approved by the person, supervises it, and routes
//! requests both ways. What a package asks of vett goes through a [`Backend`] (the daemon),
//! under the capabilities the person approved. See `docs/packages.md`.
//!
//! Capabilities are **not a sandbox**: a package binary runs as the person and can do
//! anything they can. See [`trust`].

pub mod bindings;
mod context;
pub mod files;
pub mod first_party;
mod host;
pub mod install;
mod layout;
mod process;
mod reference;
mod ron_edit;
mod supervisor;
pub mod trust;

pub use context::{Context, ProjectRef, scope_rows};
pub use host::{Backend, Caller, Host, Options};
pub use supervisor::Timings;
/// The protocol's error type, which every request returns.
pub use vett_sdk::protocol::Error;
