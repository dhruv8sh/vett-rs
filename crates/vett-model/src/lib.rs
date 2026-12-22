//! vett's tab model runtime.
//!
//! A package declares a tab's model (see [`spec`]): typed fields, columns, a base query,
//! rules, actions and refresh triggers, with a [`TabCode`] behind it for `source`, the
//! optional `map` and `summary`, and the actions. [`Models`] loads and validates every
//! [`TabDecl`], refreshes them into protocol snapshots, publishes deltas to subscribers, and runs actions behind
//! dry runs and confirmation tokens. The daemon wires it to events, timers and clients.

mod code;
pub mod rows;
mod runtime;
pub mod spec;

pub use code::{CodeFuture, HookFuture, TabCode, TabDecl};
pub use runtime::{CONFIRM_TTL, MAX_PENDING, Models};
pub use spec::{Arity, ConfirmPolicy, Tab, TabSpec};
