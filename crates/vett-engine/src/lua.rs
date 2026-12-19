//! Luau glue: how primitives become functions scripts call. The host (`vett-lua`) decides
//! *who* is calling by installing a [`CxProvider`]; this module only converts values and
//! errors and lays the registry out as nested tables (`vett.pr.list`).

use std::sync::Arc;

use mlua::serde::SerializeOptions;
use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::cx::Cx;
use crate::error::PrimError;
use crate::gate::{Outcome, preview_json};
use crate::registry::{Entry, Registry};

/// Builds the call context for the code currently running in `lua`.
pub trait CxProvider: Send + Sync + 'static {
    fn cx(&self, lua: &Lua) -> Result<Cx, PrimError>;
}

/// Stored in the Luau state's app data.
#[derive(Clone)]
pub struct LuaCx(pub Arc<dyn CxProvider>);

/// Installs `provider` on `lua`. Primitives fail with `Internal` until one is installed.
pub fn set_cx_provider(lua: &Lua, provider: Arc<dyn CxProvider>) {
    lua.set_app_data(LuaCx(provider));
}

pub fn cx_for(lua: &Lua) -> mlua::Result<Cx> {
    let p = lua
        .app_data_ref::<LuaCx>()
        .map(|p| p.0.clone())
        .ok_or_else(|| into_lua_err(PrimError::internal("no call context provider installed")))?;
    p.cx(lua).map_err(into_lua_err)
}

pub fn into_lua_err(e: PrimError) -> mlua::Error {
    mlua::Error::external(e)
}

/// The `PrimError` inside a Luau error, if it came from a primitive.
pub fn prim_error(e: &mlua::Error) -> Option<&PrimError> {
    match e {
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => {
            prim_error(cause)
        }
        other => other.downcast_ref::<PrimError>(),
    }
}

fn options() -> SerializeOptions {
    SerializeOptions::new()
        .serialize_none_to_null(false)
        .serialize_unit_to_null(false)
}

/// Decodes a primitive's arguments. `nil` means "no arguments": it decodes as `()` or as a
/// struct whose fields are all optional.
pub fn decode<A: DeserializeOwned>(lua: &Lua, v: Value, full: &str) -> Result<A, PrimError> {
    let is_nil = v.is_nil();
    match (lua.from_value::<A>(v), is_nil) {
        (Ok(a), _) => Ok(a),
        (Err(e), true) => {
            let empty = lua
                .create_table()
                .map_err(|e| PrimError::internal(e.to_string()))?;
            lua.from_value::<A>(Value::Table(empty))
                .map_err(|_| PrimError::invalid_args(format!("`{full}`: {e}")))
        }
        (Err(e), false) => Err(PrimError::invalid_args(format!("`{full}`: {e}"))),
    }
}

pub fn encode<T: Serialize + ?Sized>(lua: &Lua, v: &T) -> mlua::Result<Value> {
    lua.to_value_with(v, options())
}

pub fn encode_outcome<R: Serialize>(lua: &Lua, out: Outcome<R>) -> mlua::Result<Value> {
    match out {
        Outcome::Done(r) => encode(lua, &r),
        Outcome::Preview(p) => encode(lua, &preview_json(p)),
    }
}

/// Puts every primitive of `registry` into `root` as nested tables: `root.pr.list`, ...
/// The namespace tables are frozen (read-only), so no script can replace a primitive.
/// Freezing `root` itself is the host's call, once it has added its own fields.
pub fn install(lua: &Lua, registry: &Registry, root: &Table) -> mlua::Result<()> {
    let mut created: Vec<Table> = Vec::new();
    for entry in registry.iter() {
        let full = entry.full();
        let (path, name) = full
            .rsplit_once('.')
            .expect("registry names have a namespace");
        let table = path
            .split('.')
            .try_fold(root.clone(), |t, seg| -> mlua::Result<Table> {
                if let Value::Table(sub) = t.raw_get::<Value>(seg)? {
                    Ok(sub)
                } else {
                    let sub = lua.create_table()?;
                    t.raw_set(seg, &sub)?;
                    created.push(sub.clone());
                    Ok(sub)
                }
            })?;
        let f = match entry {
            Entry::Static(def) => (def.bind_lua)(lua, def)?,
            Entry::Dyn(_) => {
                let reg = registry.clone();
                let full: Arc<str> = Arc::from(full);
                lua.create_async_function(move |lua, args: Value| {
                    let reg = reg.clone();
                    let full = full.clone();
                    async move {
                        let cx = cx_for(&lua)?;
                        let json: serde_json::Value = lua
                            .from_value(args)
                            .map_err(|e| into_lua_err(PrimError::invalid_args(e.to_string())))?;
                        let out = reg.call(cx, &full, json).await.map_err(into_lua_err)?;
                        encode(&lua, &out)
                    }
                })?
            }
        };
        table.raw_set(name, f)?;
    }
    for t in created {
        t.set_readonly(true);
    }
    Ok(())
}

/// `vett.err(e)`: turns an error caught with `pcall` into `{kind, message, retryable, ...}`,
/// or `nil` when it did not come from a primitive.
pub fn error_info_fn(lua: &Lua) -> mlua::Result<mlua::Function> {
    lua.create_function(|lua, v: Value| match v {
        Value::Error(e) => match prim_error(&e) {
            Some(p) => encode(lua, p),
            None => Ok(Value::Nil),
        },
        _ => Ok(Value::Nil),
    })
}
