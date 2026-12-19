//! The registry: every primitive, static (compiled in with `#[primitive]`) or dynamic
//! (registered by a plugin at runtime), under one sorted, validated table.

use std::borrow::Cow;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use stackfuture::StackFuture;

use crate::caps::{Caps, edit_distance};
use crate::cx::Cx;
use crate::effect::Effect;
use crate::error::PrimError;
use crate::gate::{self, Meta};

/// Bytes reserved on the stack for a static primitive's future. A larger future is a
/// compile error unless the primitive is marked `boxed`.
pub const FUTURE_SLOT: usize = 4096;

/// The type-erased future every static primitive's JSON entry point returns.
pub type PrimFuture = StackFuture<'static, Result<serde_json::Value, PrimError>, FUTURE_SLOT>;

/// The JSON entry point: decode, gate, run, encode.
pub type CallFn = fn(Cx, serde_json::Value) -> PrimFuture;

/// The Luau entry point: makes the function scripts call.
#[cfg(feature = "luau")]
pub type LuaBindFn = fn(&mlua::Lua, &'static PrimitiveDef) -> mlua::Result<mlua::Function>;
/// Without the `luau` feature there are no bindings.
#[cfg(not(feature = "luau"))]
pub type LuaBindFn = ();

/// A primitive compiled into vett. Plain static data: built by `#[primitive]` as a `const`.
pub struct PrimitiveDef {
    /// Namespace, e.g. `pr` or `fs`. Dotted namespaces nest (`git.remote`).
    pub ns: &'static str,
    pub name: &'static str,
    /// `ns.name`.
    pub full: &'static str,
    /// The doc comment, first line is the summary.
    pub doc: &'static str,
    pub caps: Caps,
    pub effect: Effect,
    /// Whether a preview exists (required when the effect mutates).
    pub has_preview: bool,
    /// The future is boxed instead of living in the stack slot.
    pub boxed: bool,
    pub args_type: fn() -> Cow<'static, str>,
    pub ret_type: fn() -> Cow<'static, str>,
    pub call: CallFn,
    pub bind_lua: LuaBindFn,
}

impl PrimitiveDef {
    pub fn meta(&self) -> Meta<'static> {
        Meta {
            full: self.full,
            caps: self.caps,
            effect: self.effect,
        }
    }
}

impl fmt::Debug for PrimitiveDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrimitiveDef")
            .field("full", &self.full)
            .field("caps", &self.caps)
            .field("effect", &self.effect)
            .finish_non_exhaustive()
    }
}

/// A boxed future for dynamic primitives: they cross a process boundary anyway.
pub type BoxFuture =
    Pin<Box<dyn std::future::Future<Output = Result<serde_json::Value, PrimError>> + Send>>;

/// Runs dynamic primitives (plugin methods).
pub trait DynHandler: Send + Sync {
    /// Runs `method` live, or its preview when `preview` is true.
    fn call(&self, cx: Cx, method: &str, args: serde_json::Value, preview: bool) -> BoxFuture;
}

/// A primitive registered at runtime.
pub struct DynPrimitive {
    pub full: String,
    /// The handler's own name for it (the plugin method name).
    pub method: String,
    pub doc: String,
    pub caps: Caps,
    pub effect: Effect,
    pub args_type: String,
    pub ret_type: String,
    pub handler: Arc<dyn DynHandler>,
}

impl fmt::Debug for DynPrimitive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynPrimitive")
            .field("full", &self.full)
            .field("caps", &self.caps)
            .field("effect", &self.effect)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub enum Entry {
    Static(&'static PrimitiveDef),
    Dyn(Arc<DynPrimitive>),
}

impl Entry {
    pub fn full(&self) -> &str {
        match self {
            Entry::Static(d) => d.full,
            Entry::Dyn(d) => &d.full,
        }
    }
    pub fn doc(&self) -> &str {
        match self {
            Entry::Static(d) => d.doc,
            Entry::Dyn(d) => &d.doc,
        }
    }
    pub fn caps(&self) -> Caps {
        match self {
            Entry::Static(d) => d.caps,
            Entry::Dyn(d) => d.caps,
        }
    }
    pub fn effect(&self) -> Effect {
        match self {
            Entry::Static(d) => d.effect,
            Entry::Dyn(d) => d.effect,
        }
    }
    pub fn args_type(&self) -> Cow<'_, str> {
        match self {
            Entry::Static(d) => (d.args_type)(),
            Entry::Dyn(d) => Cow::Borrowed(&d.args_type),
        }
    }
    pub fn ret_type(&self) -> Cow<'_, str> {
        match self {
            Entry::Static(d) => (d.ret_type)(),
            Entry::Dyn(d) => Cow::Borrowed(&d.ret_type),
        }
    }
    pub fn is_dynamic(&self) -> bool {
        matches!(self, Entry::Dyn(_))
    }
    pub fn meta(&self) -> Meta<'_> {
        Meta {
            full: self.full(),
            caps: self.caps(),
            effect: self.effect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("primitive `{0}` is registered twice")]
    Duplicate(String),
    #[error(
        "primitive name `{0}` is invalid: use lowercase segments `[a-z][a-z0-9_]*` joined by `.`"
    )]
    BadName(String),
    #[error("primitive `{0}` changes state but has no preview")]
    NoPreview(String),
    #[error("primitive `{0}` has no documentation")]
    NoDoc(String),
    #[error("namespace `plugin` is reserved for plugins; `{0}` is compiled in")]
    ReservedNamespace(String),
    #[error("plugin primitive `{0}` must live under `plugin.<name>.`")]
    PluginOutsideNamespace(String),
}

/// Every primitive, sorted by full name. Cheap to clone (shares its table).
#[derive(Debug, Clone, Default)]
pub struct Registry {
    entries: Arc<[Entry]>,
}

#[derive(Default)]
pub struct RegistryBuilder {
    entries: Vec<Entry>,
}

impl RegistryBuilder {
    #[must_use]
    pub fn add_static(mut self, defs: &'static [PrimitiveDef]) -> Self {
        self.entries.extend(defs.iter().map(Entry::Static));
        self
    }

    #[must_use]
    pub fn add_dyn(mut self, d: DynPrimitive) -> Self {
        self.entries.push(Entry::Dyn(Arc::new(d)));
        self
    }

    /// Validates and sorts. Every rule is checked; the first violation is returned.
    pub fn build(mut self) -> Result<Registry, RegistryError> {
        for e in &self.entries {
            validate(e)?;
        }
        self.entries.sort_by(|a, b| a.full().cmp(b.full()));
        if let Some(w) = self.entries.windows(2).find(|w| w[0].full() == w[1].full()) {
            return Err(RegistryError::Duplicate(w[0].full().to_owned()));
        }
        Ok(Registry {
            entries: self.entries.into(),
        })
    }
}

fn validate(e: &Entry) -> Result<(), RegistryError> {
    let full = e.full();
    let ok_segment = |s: &str| {
        let mut c = s.chars();
        c.next().is_some_and(|f| f.is_ascii_lowercase())
            && c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
    };
    if full.split('.').count() < 2 || !full.split('.').all(ok_segment) {
        return Err(RegistryError::BadName(full.to_owned()));
    }
    if e.doc().trim().is_empty() {
        return Err(RegistryError::NoDoc(full.to_owned()));
    }
    match e {
        Entry::Static(d) => {
            if d.ns == "plugin" || d.ns.starts_with("plugin.") {
                return Err(RegistryError::ReservedNamespace(full.to_owned()));
            }
            if d.effect.mutates() && !d.has_preview {
                return Err(RegistryError::NoPreview(full.to_owned()));
            }
        }
        Entry::Dyn(_) => {
            if !full.starts_with("plugin.") || full.split('.').count() < 3 {
                return Err(RegistryError::PluginOutsideNamespace(full.to_owned()));
            }
        }
    }
    Ok(())
}

impl Registry {
    pub fn builder() -> RegistryBuilder {
        RegistryBuilder::default()
    }

    pub fn get(&self, full: &str) -> Option<&Entry> {
        self.entries
            .binary_search_by(|e| e.full().cmp(full))
            .ok()
            .map(|i| &self.entries[i])
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use = "the registry is immutable: use the returned one"]
    /// A new registry with `extra` dynamic primitives added (plugins starting).
    pub fn with_dynamic(&self, extra: Vec<DynPrimitive>) -> Result<Registry, RegistryError> {
        let mut b = RegistryBuilder {
            entries: self.entries.to_vec(),
        };
        for d in extra {
            b = b.add_dyn(d);
        }
        b.build()
    }

    #[must_use = "the registry is immutable: use the returned one"]
    /// A new registry without the dynamic primitives under `plugin.<name>.` (plugin stopped).
    pub fn without_plugin(&self, name: &str) -> Registry {
        let prefix = format!("plugin.{name}.");
        Registry {
            entries: self
                .entries
                .iter()
                .filter(|e| !(e.is_dynamic() && e.full().starts_with(&prefix)))
                .cloned()
                .collect(),
        }
    }

    /// The nearest names, for "did you mean" on unknown primitives.
    pub fn suggest(&self, full: &str) -> Option<&str> {
        self.entries
            .iter()
            .map(|e| (e.full(), edit_distance(full, e.full())))
            .filter(|(_, d)| *d <= 3)
            .min_by_key(|(_, d)| *d)
            .map(|(n, _)| n)
    }

    /// Calls a primitive by name with JSON arguments. The same gate as the Luau path.
    pub async fn call(
        &self,
        cx: Cx,
        full: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, PrimError> {
        let entry = self.get(full).ok_or_else(|| {
            let hint = self
                .suggest(full)
                .map(|s| format!(" (did you mean `{s}`?)"))
                .unwrap_or_default();
            PrimError::not_found(format!("no primitive `{full}`{hint}"))
        })?;
        match entry {
            Entry::Static(d) => (d.call)(cx, args).await,
            Entry::Dyn(d) => call_dyn(d, cx, args).await,
        }
    }
}

async fn call_dyn(
    d: &DynPrimitive,
    cx: Cx,
    args: serde_json::Value,
) -> Result<serde_json::Value, PrimError> {
    let meta = Meta {
        full: &d.full,
        caps: d.caps,
        effect: d.effect,
    };
    match gate::gate(meta, &cx)? {
        gate::Route::Live => {
            let fut = d.handler.call(cx.clone(), &d.method, args, false);
            gate::run_live(meta, &cx, fut).await?.into_json()
        }
        route => {
            let fut = d.handler.call(cx.clone(), &d.method, args, true);
            gate::run_preview::<serde_json::Value, _>(meta, &cx, route, fut)
                .await?
                .into_json()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;
    impl DynHandler for Echo {
        fn call(&self, _cx: Cx, method: &str, args: serde_json::Value, preview: bool) -> BoxFuture {
            let m = method.to_owned();
            Box::pin(async move {
                Ok(serde_json::json!({"method": m, "args": args, "preview": preview}))
            })
        }
    }

    fn dynp(full: &str, effect: Effect) -> DynPrimitive {
        DynPrimitive {
            full: full.into(),
            method: full.rsplit('.').next().unwrap().into(),
            doc: "doc".into(),
            caps: Caps::PLUGIN,
            effect,
            args_type: "any".into(),
            ret_type: "any".into(),
            handler: Arc::new(Echo),
        }
    }

    #[test]
    fn rejects_bad_names_and_namespaces() {
        for bad in [
            "plugin",
            "plugin.x",
            "Plugin.x.y",
            "plugin.x.Y",
            "plugin..y",
            "plugin.x.1y",
        ] {
            assert!(
                Registry::builder()
                    .add_dyn(dynp(bad, Effect::Read))
                    .build()
                    .is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            Registry::builder()
                .add_dyn(dynp("pr.list", Effect::Read))
                .build()
                .unwrap_err(),
            RegistryError::PluginOutsideNamespace("pr.list".into())
        );
    }

    #[test]
    fn rejects_duplicates() {
        let e = Registry::builder()
            .add_dyn(dynp("plugin.j.a", Effect::Read))
            .add_dyn(dynp("plugin.j.a", Effect::Read))
            .build()
            .unwrap_err();
        assert_eq!(e, RegistryError::Duplicate("plugin.j.a".into()));
    }

    #[test]
    fn sorted_lookup_and_suggestions() {
        let r = Registry::builder()
            .add_dyn(dynp("plugin.j.zeta", Effect::Read))
            .add_dyn(dynp("plugin.j.alpha", Effect::Read))
            .build()
            .unwrap();
        let names: Vec<_> = r.iter().map(Entry::full).collect();
        assert_eq!(names, ["plugin.j.alpha", "plugin.j.zeta"]);
        assert!(r.get("plugin.j.alpha").is_some());
        assert!(r.get("plugin.j.beta").is_none());
        assert_eq!(r.suggest("plugin.j.alpah"), Some("plugin.j.alpha"));
        assert_eq!(r.suggest("totally.else"), None);
    }

    #[test]
    fn plugins_come_and_go() {
        let r = Registry::builder().build().unwrap();
        let r = r
            .with_dynamic(vec![
                dynp("plugin.a.x", Effect::Read),
                dynp("plugin.b.x", Effect::Read),
            ])
            .unwrap();
        assert_eq!(r.len(), 2);
        let r = r.without_plugin("a");
        assert_eq!(
            r.iter().map(Entry::full).collect::<Vec<_>>(),
            ["plugin.b.x"]
        );
        assert!(
            r.with_dynamic(vec![dynp("plugin.b.x", Effect::Read)])
                .is_err()
        );
    }
}
