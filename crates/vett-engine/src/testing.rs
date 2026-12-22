//! Checks every crate that defines primitives should run in its tests:
//!
//! ```ignore
//! #[test]
//! fn primitives_are_sound() { vett_engine::testing::assert_sound(crate::PRIMITIVES); }
//! ```

use std::sync::Arc;

use crate::cx::{Caller, Cx, Source};
use crate::journal::Journal;
use crate::registry::{PrimitiveDef, Registry};
use crate::services::Services;

/// Builds a registry from `defs` (all registry rules), constructs every primitive's future
/// once (which proves it fits the stack slot: the size check runs when it is built).
pub fn assert_sound(defs: &'static [PrimitiveDef]) {
    Registry::builder()
        .add_static(defs)
        .build()
        .unwrap_or_else(|e| panic!("registry rule broken: {e}"));
    let cx = Cx::new(
        Arc::new(Services::new()),
        Arc::new(Journal::new(1)),
        Caller::new("assert_sound", Source::FirstParty),
        crate::Caps::empty(),
    );
    for d in defs {
        // Built, never polled: nothing runs.
        drop((d.call)(cx.clone(), serde_json::Value::Null));
        assert!(
            d.doc.lines().next().is_some_and(|l| l.ends_with('.')),
            "{}: doc summary must be a sentence",
            d.full
        );
    }
}
