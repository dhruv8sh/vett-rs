//! Wire types between the vett daemon and its frontends: model snapshots, actions, events.
//!
//! The daemon runs tab *models* and pushes their data ([`ModelSnapshot`], [`ModelDelta`]);
//! each frontend runs tab *views* for its surface and sends [`ActionRequest`]s back. This
//! crate is transport-agnostic: it defines the messages ([`ClientMsg`], [`ServerMsg`]), the
//! version handshake ([`Hello`], [`Welcome`]), newline-delimited JSON framing
//! ([`framing`]) and the pure delta logic ([`ModelSnapshot::apply`], [`diff`]).
//!
//! # Wire conventions
//!
//! - Every message is one JSON object. Enums are tagged with `snake_case` names: messages by
//!   `"type"`, row operations by `"op"`, action outcomes by `"outcome"`, cell values by
//!   `"type"` + `"value"`.
//! - **Unknown fields are ignored on read, everywhere.** No type uses
//!   `deny_unknown_fields`, so a peer may add fields in a minor revision. New fields must
//!   be optional (`#[serde(default)]`) so older peers' messages still decode.
//! - **Unknown message types** decode as [`ClientMsg::Unknown`] / [`ServerMsg::Unknown`]
//!   rather than failing, so a newer peer can send messages an older one skips. Unknown
//!   [`Tone`]s decode as [`Tone::Neutral`], unknown [`Severity`]s as [`Severity::Info`],
//!   unknown [`ValueKind`]s as [`ValueKind::Other`] and unknown cell types as
//!   [`Value::Unsupported`]: one new cell type never breaks a whole snapshot.
//! - Other enums ([`RowOp`], [`ActionOutcome`], [`ErrorCode`] excepted, which has
//!   [`ErrorCode::Other`]) are strict: an unknown variant is a decode error, because
//!   ignoring it would silently corrupt state. Changing them needs a
//!   [`PROTOCOL_VERSION`] bump.

#![warn(missing_docs)]

mod action;
mod catalogue;
mod delta;
mod diagnostic;
pub mod framing;
mod message;
mod model;
mod schema;
mod value;
mod version;

pub use action::{ActionOutcome, ActionRequest, ActionResponse, Confirm, ConfirmToken, RequestId};
pub use catalogue::{Catalogue, TabInfo};
pub use delta::{DeltaError, ModelDelta, RowOp, diff};
pub use diagnostic::{Diagnostic, Severity};
pub use message::{ClientMsg, ErrorCode, ProtocolError, ServerMsg};
pub use model::{CellStyle, ModelError, ModelSnapshot, Row, RowId, RuleTag, TabId};
pub use schema::{Field, FieldKind, Schema, is_key};
pub use value::{Column, Tone, Value, ValueKind};
pub use version::{
    ClientInfo, Hello, Incompatible, MIN_SUPPORTED_VERSION, PROTOCOL_VERSION, SessionId, Surface,
    Welcome,
};

/// Re-exported from `vett-engine` so the wire and the engine share one error shape.
pub use vett_engine::{Caps, ErrKind, PrimError};
