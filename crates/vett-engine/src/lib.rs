//! The primitive registry: the only door from scripts and plugins into vett.
//!
//! A primitive is an `async fn(&Cx, Args) -> Result<Ret, PrimError>` marked `#[primitive]`.
//! The macro turns it into a static [`PrimitiveDef`] with a JSON entry point (plugins,
//! `vett run`, the wire) and a Luau binding. Both entry points run the same generated body,
//! which checks capabilities, dry-run and confirmation through [`gate`] before anything runs.

pub mod caps;
pub mod cx;
pub mod effect;
pub mod error;
pub mod gate;
pub mod journal;
#[cfg(feature = "luau")]
pub mod lua;
pub mod luau_type;
pub mod registry;
pub mod services;
pub mod stubs;
pub mod suggest;
pub mod testing;

pub use caps::Caps;
pub use cx::{Caller, Cx, Initiator, MAX_DEPTH, Mode, Source};
pub use effect::Effect;
pub use error::{ErrKind, PrimError};
pub use gate::{Meta, Outcome, Route};
pub use journal::{Entry as JournalEntry, Journal};
pub use luau_type::LuauType;
pub use registry::{
    DynHandler, DynPrimitive, Entry, FUTURE_SLOT, PrimitiveDef, Registry, RegistryError,
};
pub use services::Services;
pub use vett_primitive_macro::{LuauType, primitive};

/// Used by code `#[primitive]` generates. Not part of the public API.
#[doc(hidden)]
pub mod __private {
    use std::future::Future;

    pub use crate::gate::{Route, gate, run_live, run_preview, to_json};
    #[cfg(feature = "luau")]
    pub use crate::lua::{cx_for, decode, encode_outcome, into_lua_err};
    use crate::registry::{FUTURE_SLOT, PrimFuture};
    pub use crate::{Cx, Outcome, PrimError, PrimitiveDef};
    #[cfg(feature = "luau")]
    pub use mlua;
    pub use serde_json;

    /// Stores `f` in the stack slot. Too large a future fails to compile here: mark the
    /// primitive `#[primitive(boxed)]` or move large state behind an `Arc`.
    pub fn stack<F>(f: F) -> PrimFuture
    where
        F: Future<Output = Result<serde_json::Value, PrimError>> + Send + 'static,
    {
        const {
            assert!(
                std::mem::size_of::<F>() <= FUTURE_SLOT,
                "primitive future does not fit FUTURE_SLOT: mark it #[primitive(boxed)]"
            );
            assert!(
                std::mem::align_of::<F>() <= std::mem::align_of::<PrimFuture>(),
                "primitive future is over-aligned: mark it #[primitive(boxed)]"
            );
        };
        PrimFuture::from(f)
    }

    /// Decodes JSON arguments; `null` means "no arguments".
    pub fn decode_json<A: serde::de::DeserializeOwned>(
        v: serde_json::Value,
        full: &str,
    ) -> Result<A, PrimError> {
        let bad = |e: serde_json::Error| PrimError::invalid_args(format!("`{full}`: {e}"));
        if v.is_null() {
            serde_json::from_value::<A>(serde_json::Value::Null).or_else(|e| {
                serde_json::from_value::<A>(serde_json::Value::Object(serde_json::Map::new()))
                    .map_err(|_| bad(e))
            })
        } else {
            serde_json::from_value::<A>(v).map_err(bad)
        }
    }
}

/// Expands its items only when the engine is built with Luau bindings. Used by `#[primitive]`
/// output, which compiles in the caller's crate where the engine's features are not visible.
#[cfg(feature = "luau")]
#[doc(hidden)]
#[macro_export]
macro_rules! __if_luau {
    ($($t:tt)*) => { $($t)* };
}
#[cfg(not(feature = "luau"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __if_luau {
    ($($t:tt)*) => {};
}

/// The `bind_lua` field value: the binding function, or `()` without Luau.
#[cfg(feature = "luau")]
#[doc(hidden)]
#[macro_export]
macro_rules! __bind_field {
    ($f:path) => {
        $f
    };
}
#[cfg(not(feature = "luau"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __bind_field {
    ($f:path) => {
        ()
    };
}
