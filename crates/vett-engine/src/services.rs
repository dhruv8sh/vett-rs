//! The services primitives use (store, forge, vcs, ...), looked up by type. The daemon fills
//! it with real adapters; tests fill it with fakes. A missing service is a typed
//! `Unavailable` error, never a panic.

use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::sync::Arc;

use crate::error::PrimError;

#[derive(Default)]
pub struct Services {
    map: HashMap<TypeId, (Arc<dyn Any + Send + Sync>, &'static str)>,
}

impl Services {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `value`, replacing any earlier service of the same type.
    #[must_use]
    pub fn with<T: Any + Send + Sync>(mut self, value: Arc<T>) -> Self {
        self.insert(value);
        self
    }

    pub fn insert<T: Any + Send + Sync>(&mut self, value: Arc<T>) {
        self.map
            .insert(TypeId::of::<T>(), (value, type_name::<T>()));
    }

    /// The service of type `T`, or `Unavailable` naming the type.
    pub fn get<T: Any + Send + Sync>(&self) -> Result<Arc<T>, PrimError> {
        self.map
            .get(&TypeId::of::<T>())
            .and_then(|(v, _)| Arc::clone(v).downcast::<T>().ok())
            .ok_or_else(|| {
                PrimError::unavailable(format!("service `{}` is not configured", type_name::<T>()))
            })
    }

    pub fn contains<T: Any + Send + Sync>(&self) -> bool {
        self.map.contains_key(&TypeId::of::<T>())
    }

    /// Names of the configured services, sorted. For `vett doctor` and errors.
    pub fn names(&self) -> Vec<&'static str> {
        let mut v: Vec<_> = self.map.values().map(|(_, n)| *n).collect();
        v.sort_unstable();
        v
    }
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services")
            .field("services", &self.names())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrKind;

    #[derive(Debug)]
    struct Forge(u8);
    #[derive(Debug)]
    struct Store;

    #[test]
    fn get_returns_what_was_inserted() {
        let s = Services::new().with(Arc::new(Forge(7)));
        assert_eq!(s.get::<Forge>().unwrap().0, 7);
        assert!(s.contains::<Forge>());
    }

    #[test]
    fn missing_service_is_unavailable_and_named() {
        let e = Services::new().get::<Store>().unwrap_err();
        assert_eq!(e.kind, ErrKind::Unavailable);
        assert!(e.message.contains("Store"), "{}", e.message);
    }

    #[test]
    fn insert_replaces() {
        let s = Services::new()
            .with(Arc::new(Forge(1)))
            .with(Arc::new(Forge(2)));
        assert_eq!(s.get::<Forge>().unwrap().0, 2);
        assert_eq!(s.names().len(), 1);
    }
}
