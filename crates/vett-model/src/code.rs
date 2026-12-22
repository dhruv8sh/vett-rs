//! The seam between the model runtime and whatever runs a package's tab.
//!
//! A package host describes each tab as a [`TabDecl`]: the declaration (see
//! [`spec`](crate::spec)) as JSON and the [`TabCode`] behind it.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value as Json;
use vett_engine::{CallOpts, PrimError};

/// The answer of a call that always produces a value.
pub type CodeFuture<'a> = Pin<Box<dyn Future<Output = Result<Json, PrimError>> + Send + 'a>>;

/// The answer of an optional hook: `None` when the tab does not have it.
pub type HookFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<Json>, PrimError>> + Send + 'a>>;

fn absent<'a>() -> HookFuture<'a> {
    Box::pin(std::future::ready(Ok(None)))
}

/// The code of one tab.
///
/// Every primitive a call makes must run under its [`CallOpts`] (initiator, mode and trace,
/// recorded in the daemon's journal): that is what keeps refreshes read-only, previews
/// harmless and destructive actions behind a confirmation. The runtime awaits every call,
/// so an implementation must bound each one.
pub trait TabCode: Send + Sync {
    /// The tab's data: a list of row objects.
    fn source(&self, opts: CallOpts) -> CodeFuture<'_>;

    /// Reshapes the rows `source` returned, once per refresh.
    fn map(&self, _rows: Json, _opts: CallOpts) -> HookFuture<'_> {
        absent()
    }

    /// Data beside the rows (totals, queues) from the rows shown.
    fn summary(&self, _rows: Json, _opts: CallOpts) -> HookFuture<'_> {
        absent()
    }

    /// Runs the action `name` on `input`: `{ tab, rows, args, dry_run }`.
    fn action<'a>(&'a self, name: &'a str, input: Json, opts: CallOpts) -> CodeFuture<'a>;
}

/// One tab a package provides.
#[derive(Clone)]
pub struct TabDecl {
    /// The tab's id.
    pub name: String,
    /// The package providing it.
    pub package: String,
    /// The declaration, a [`TabSpec`](crate::TabSpec) as JSON.
    pub spec: Json,
    pub code: Arc<dyn TabCode>,
}

impl fmt::Debug for TabDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabDecl")
            .field("name", &self.name)
            .field("package", &self.package)
            .finish_non_exhaustive()
    }
}
