//! Actions: a frontend asks the daemon to run a model's named action.
//!
//! # Confirmation contract
//!
//! An action whose effect needs a person's consent answers
//! [`ActionOutcome::NeedsConfirmation`] with a preview and a [`ConfirmToken`]. To run it,
//! the client sends [`Confirm`] with that token. Tokens are:
//!
//! - **opaque**: clients never parse or build them;
//! - **single use**: the server forgets a token the first time it is presented, whatever
//!   the outcome, so a replayed `Confirm` answers [`ActionOutcome::Failed`] with
//!   `kind: not_found`;
//! - **bound to the session and the exact request** (tab, action, rows, args) that
//!   produced them: a token never authorises anything else;
//! - **short lived**: the server may expire them (`kind: timeout`), and drops them when the
//!   session ends.
//!
//! Dry runs (`dry_run: true`) never change anything and answer
//! [`ActionOutcome::Preview`].

use serde::{Deserialize, Serialize};
use vett_engine::PrimError;

use crate::model::{RowId, TabId};

/// A client-chosen id that the matching [`ActionResponse`] echoes. Unique per session
/// among requests in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

/// An opaque single-use confirmation token. See the [module docs](self).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConfirmToken(pub String);

/// Run a model action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionRequest {
    /// Correlates the response.
    pub id: RequestId,
    /// The tab whose model declares the action.
    pub tab: TabId,
    /// The action's name in the model.
    pub action: String,
    /// The selected rows (may be empty).
    #[serde(default)]
    pub rows: Vec<RowId>,
    /// Extra arguments; `null` when absent.
    #[serde(default)]
    pub args: serde_json::Value,
    /// Preview only; change nothing.
    #[serde(default)]
    pub dry_run: bool,
}

/// Run an action the server asked to confirm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirm {
    /// Correlates the response (a fresh id, not the original request's).
    pub id: RequestId,
    /// The token from [`ActionOutcome::NeedsConfirmation`].
    pub token: ConfirmToken,
}

/// How an action ended. Strict enum: unknown outcomes fail to decode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ActionOutcome {
    /// It ran.
    Done {
        /// The action's result.
        #[serde(default)]
        result: serde_json::Value,
    },
    /// Dry run: what it would do.
    Preview {
        /// The would-be effects.
        #[serde(default)]
        preview: serde_json::Value,
    },
    /// It needs a person's consent; send [`Confirm`] with `token` to run it.
    NeedsConfirmation {
        /// What it would do.
        #[serde(default)]
        preview: serde_json::Value,
        /// Single-use token.
        token: ConfirmToken,
    },
    /// It failed.
    Failed {
        /// Why, in the engine's error shape.
        error: PrimError,
    },
}

/// The answer to an [`ActionRequest`] or [`Confirm`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionResponse {
    /// The request's id.
    pub id: RequestId,
    /// The result. Flattened: the `outcome` tag sits next to `id`.
    #[serde(flatten)]
    pub outcome: ActionOutcome,
}
