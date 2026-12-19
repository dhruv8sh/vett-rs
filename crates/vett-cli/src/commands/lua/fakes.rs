//! A registry with every daemon primitive's name, caps and effect, whose calls never reach
//! the daemon: each answers from a fake a test set (`vett.test.fake`), or fails.
//!
//! Static primitives are needed (not `DynPrimitive`): dynamic ones must live under
//! `plugin.<name>.`, and packages call `vett.pr.list`. Each fake definition copies the real
//! one's static data and swaps its entry points. The table is built once per process.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use mlua::{Function, Lua, LuaSerdeExt, Value, WeakLua};
use vett_api::ErrorBody;
use vett_engine::gate::{self, Route};
use vett_engine::lua::{cx_for, encode, into_lua_err};
use vett_engine::registry::PrimFuture;
use vett_engine::{Entry, PrimError, PrimitiveDef, Registry};

/// How one primitive answers.
#[derive(Clone)]
pub enum Fake {
    /// The same value every call.
    Value(serde_json::Value),
    /// A function of the test's VM, called with the arguments.
    Fn(Function),
}

/// The fakes of one test file's host, installed in its services.
pub struct Fakes {
    /// The VM the fake functions belong to; `None` when nothing may answer (inspection).
    test_vm: Option<WeakLua>,
    answers: Mutex<HashMap<String, Fake>>,
    calls: Mutex<HashMap<String, Vec<serde_json::Value>>>,
    /// Message for a primitive without a fake.
    unset: &'static str,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Fakes {
    /// Fakes answered by functions of `test_vm`.
    pub fn for_tests(test_vm: &Lua) -> Self {
        Fakes {
            test_vm: Some(test_vm.weak()),
            answers: Mutex::default(),
            calls: Mutex::default(),
            unset: "no fake for this primitive: set one with vett.test.fake",
        }
    }

    /// No fakes at all: every primitive fails. For reading untrusted manifests.
    pub fn inert() -> Self {
        Fakes {
            test_vm: None,
            answers: Mutex::default(),
            calls: Mutex::default(),
            unset: "primitives are not available while vett inspects a package",
        }
    }

    pub fn set(&self, name: &str, fake: Fake) {
        lock(&self.answers).insert(name.to_owned(), fake);
    }

    /// Every fake, to restore after a case.
    pub fn snapshot(&self) -> HashMap<String, Fake> {
        lock(&self.answers).clone()
    }

    pub fn restore(&self, fakes: HashMap<String, Fake>) {
        *lock(&self.answers) = fakes;
        lock(&self.calls).clear();
    }

    /// The arguments of every live call to `name`, oldest first.
    pub fn calls(&self, name: &str) -> Vec<serde_json::Value> {
        lock(&self.calls).get(name).cloned().unwrap_or_default()
    }

    fn record(&self, name: &str, args: serde_json::Value) {
        lock(&self.calls)
            .entry(name.to_owned())
            .or_default()
            .push(args);
    }

    async fn answer(
        &self,
        name: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, PrimError> {
        let fake = lock(&self.answers).get(name).cloned();
        match fake {
            None => Err(PrimError::unavailable(format!("`{name}`: {}", self.unset))),
            Some(Fake::Value(v)) => Ok(v),
            Some(Fake::Fn(f)) => {
                let lua = self
                    .test_vm
                    .as_ref()
                    .and_then(WeakLua::try_upgrade)
                    .ok_or_else(|| PrimError::internal("the test VM is gone"))?;
                let arg = lua
                    .to_value(&args)
                    .map_err(|e| PrimError::internal(format!("`{name}`: {e}")))?;
                let out: Value = f
                    .call_async(arg)
                    .await
                    .map_err(|e| PrimError::external(format!("fake `{name}` failed: {e}")))?;
                super::harness::to_json(&lua, out)
                    .map_err(|e| PrimError::internal(format!("fake `{name}` returned {e}")))
            }
        }
    }
}

/// What a fake previews in a dry run: the call it would make.
fn preview(name: &str, args: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "would_call": name, "args": args, "fake": true })
}

fn no_json_entry(_cx: vett_engine::Cx, _args: serde_json::Value) -> PrimFuture {
    PrimFuture::from(async {
        Err(PrimError::unavailable(
            "fake primitives are only callable from Luau",
        ))
    })
}

/// The Luau binding: the same gate as a real primitive (caps, dry-run, confirmation,
/// journal), then the fake instead of the daemon.
fn bind(lua: &Lua, def: &'static PrimitiveDef) -> mlua::Result<Function> {
    lua.create_async_function(move |lua, args: Value| async move {
        let cx = cx_for(&lua)?;
        let json = super::harness::to_json(&lua, args)
            .map_err(|e| into_lua_err(PrimError::invalid_args(format!("`{}`: {e}", def.full))))?;
        let fakes = cx.service::<Fakes>().map_err(into_lua_err)?;
        let meta = def.meta();
        let route = gate::gate(meta, &cx).map_err(into_lua_err)?;
        let out = if route == Route::Live {
            fakes.record(def.full, json.clone());
            gate::run_live(meta, &cx, fakes.answer(def.full, json)).await
        } else {
            let p = preview(def.full, &json);
            gate::run_preview::<serde_json::Value, _>(meta, &cx, route, async { Ok(p) }).await
        }
        .and_then(vett_engine::Outcome::into_json)
        .map_err(into_lua_err)?;
        encode(&lua, &out)
    })
}

fn defs() -> Result<&'static [PrimitiveDef], ErrorBody> {
    static DEFS: OnceLock<&'static [PrimitiveDef]> = OnceLock::new();
    if let Some(d) = DEFS.get() {
        return Ok(d);
    }
    let real = vett_daemon::prims::registry()
        .map_err(|e| ErrorBody::internal(format!("the primitive registry is invalid: {e}")))?;
    let fakes: Vec<PrimitiveDef> = real
        .iter()
        .filter_map(|e| match e {
            Entry::Static(d) => Some(PrimitiveDef {
                ns: d.ns,
                name: d.name,
                full: d.full,
                doc: d.doc,
                caps: d.caps,
                effect: d.effect,
                has_preview: true,
                boxed: true,
                args_type: d.args_type,
                ret_type: d.ret_type,
                call: no_json_entry,
                bind_lua: bind,
            }),
            Entry::Dyn(_) => None,
        })
        .collect();
    Ok(DEFS.get_or_init(|| Box::leak(fakes.into_boxed_slice())))
}

/// Every daemon primitive, answered by the host's [`Fakes`] service.
pub fn registry() -> Result<Registry, ErrorBody> {
    Registry::builder()
        .add_static(defs()?)
        .build()
        .map_err(|e| ErrorBody::internal(format!("the fake registry is invalid: {e}")))
}

/// Shares the fakes with a host.
pub fn services(fakes: &Arc<Fakes>) -> Arc<vett_engine::Services> {
    Arc::new(vett_engine::Services::new().with(fakes.clone()))
}
