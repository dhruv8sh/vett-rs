//! vett's tab model runtime.
//!
//! A package's `tabs.<name>` export declares a model (see [`spec`]): typed fields, columns,
//! a base query, rules, a `source` function, an optional `map`, actions and refresh
//! triggers. [`Models`] loads and validates every tab of a [`vett_lua::Host`], refreshes
//! them into protocol snapshots, publishes deltas to subscribers, and runs actions behind
//! dry runs and confirmation tokens. The daemon wires it to events, timers and clients.

pub mod rows;
mod runtime;
pub mod spec;

pub use runtime::{CONFIRM_TTL, MAX_PENDING, Models};
pub use spec::{Arity, ConfirmPolicy, Tab, TabSpec};
