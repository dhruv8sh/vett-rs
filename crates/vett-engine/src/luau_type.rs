//! Luau type names for Rust types, so the registry can write `vett.d.luau` stubs that match
//! what primitives really take and return. `#[derive(LuauType)]` covers structs and
//! unit-variant enums; these impls cover the standard types.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub trait LuauType {
    /// The Luau type, e.g. `number`, `{ string }`, `{ id: number, title: string? }`.
    fn luau_type() -> Cow<'static, str>;
    /// Whether the type is optional in Luau (`T?`). Struct fields of such types may be omitted.
    fn optional() -> bool {
        false
    }
}

macro_rules! simple {
    ($t:literal: $($ty:ty),*) => {$(
        impl LuauType for $ty { fn luau_type() -> Cow<'static, str> { Cow::Borrowed($t) } }
    )*};
}
simple!("number": i8, i16, i32, i64, u8, u16, u32, u64, usize, isize, f32, f64);
simple!("string": String, str, std::path::PathBuf, char);
simple!("boolean": bool);
simple!("nil": ());
simple!("any": serde_json::Value);

impl<T: LuauType + ?Sized> LuauType for &T {
    fn luau_type() -> Cow<'static, str> {
        T::luau_type()
    }
}
impl<T: LuauType + ?Sized> LuauType for Box<T> {
    fn luau_type() -> Cow<'static, str> {
        T::luau_type()
    }
}
impl<T: LuauType + ?Sized> LuauType for std::sync::Arc<T> {
    fn luau_type() -> Cow<'static, str> {
        T::luau_type()
    }
}
impl<T: LuauType> LuauType for Option<T> {
    fn luau_type() -> Cow<'static, str> {
        let inner = T::luau_type();
        if T::optional() {
            inner
        } else {
            Cow::Owned(format!("{}?", paren(&inner)))
        }
    }
    fn optional() -> bool {
        true
    }
}
impl<T: LuauType> LuauType for Vec<T> {
    fn luau_type() -> Cow<'static, str> {
        Cow::Owned(format!("{{ {} }}", T::luau_type()))
    }
}
impl<T: LuauType> LuauType for [T] {
    fn luau_type() -> Cow<'static, str> {
        Vec::<T>::luau_type()
    }
}
impl<K: LuauType, V: LuauType, S> LuauType for HashMap<K, V, S> {
    fn luau_type() -> Cow<'static, str> {
        Cow::Owned(format!("{{ [{}]: {} }}", K::luau_type(), V::luau_type()))
    }
}
impl<K: LuauType, V: LuauType> LuauType for BTreeMap<K, V> {
    fn luau_type() -> Cow<'static, str> {
        HashMap::<K, V, std::collections::hash_map::RandomState>::luau_type()
    }
}

impl<T: LuauType, S> LuauType for HashSet<T, S> {
    fn luau_type() -> Cow<'static, str> {
        Vec::<T>::luau_type()
    }
}
impl<T: LuauType> LuauType for BTreeSet<T> {
    fn luau_type() -> Cow<'static, str> {
        Vec::<T>::luau_type()
    }
}
impl<T: LuauType, const N: usize> LuauType for [T; N] {
    fn luau_type() -> Cow<'static, str> {
        Vec::<T>::luau_type()
    }
}
impl<T: LuauType + ToOwned + ?Sized> LuauType for Cow<'_, T> {
    fn luau_type() -> Cow<'static, str> {
        T::luau_type()
    }
}

/// Wraps unions and function types in parentheses before a `?`.
fn paren(t: &str) -> Cow<'_, str> {
    if t.contains('|') || t.contains('&') || t.contains("->") {
        Cow::Owned(format!("({t})"))
    } else {
        Cow::Borrowed(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn std_types() {
        assert_eq!(u32::luau_type(), "number");
        assert_eq!(String::luau_type(), "string");
        assert_eq!(Option::<bool>::luau_type(), "boolean?");
        assert_eq!(Vec::<String>::luau_type(), "{ string }");
        assert_eq!(
            HashMap::<String, Vec<u8>>::luau_type(),
            "{ [string]: { number } }"
        );
        assert_eq!(<()>::luau_type(), "nil");
    }

    #[test]
    fn nested_options_do_not_double_mark() {
        assert_eq!(Option::<Option<u8>>::luau_type(), "number?");
    }

    #[test]
    fn unions_are_parenthesised_before_optional() {
        assert_eq!(paren("\"a\" | \"b\""), "(\"a\" | \"b\")");
        assert_eq!(paren("number"), "number");
    }
}
