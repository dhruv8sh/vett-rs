//! One Luau VM per package: its own heap, memory limit, globals and module cache. The
//! `vett` table is the engine's primitives plus host fields, frozen before any package code
//! runs.
//!
//! Calls into a VM are serialized per call chain: a chain (one top-level host call and
//! everything it triggers) owns the VM while it runs, and may re-enter it (a function in
//! package A calls B which calls back into A). Each entry pushes a [`Frame`] that says who
//! started the chain, whether it is a dry-run and how deep it is; the context provider and
//! the instruction-budget interrupt read the top frame.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use mlua::{Function, Lua, LuaOptions, LuaSerdeExt, RegistryKey, StdLib, Table, Value, VmState};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::Instant;
use vett_engine::lua::{
    CxProvider, encode, error_info_fn, install, into_lua_err, prim_error, set_cx_provider,
};
use vett_engine::{
    Caller, Caps, Cx, ErrKind, Initiator, Journal, MAX_DEPTH, Mode, PrimError, Registry, Services,
    Source,
};

use crate::diag::{root_cause, split_error};
use crate::files::{ModulePath, PackageFiles, RequireError, RequireTarget, resolve_target};
use crate::host::Inner;
use crate::host::Layer;
use crate::limits::Limits;
use crate::manifest::{self, Manifest, ManifestErrors};
use crate::util::{is_ident, is_ident_dash};

/// Fields the host adds to `vett`. A primitive namespace with one of these names would be
/// shadowed, so it is refused.
pub(crate) const HOST_FIELDS: &[&str] = &["err", "fn", "hook", "package", "dry_run", "log"];

/// How the code currently running in a VM was called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Frame {
    pub initiator: Initiator,
    pub mode: Mode,
    pub depth: u8,
    pub trace: u64,
    pub deadline: Instant,
}

impl Frame {
    /// The frame for a call made from this one (a function or hook calling another).
    pub fn child(&self) -> Result<Frame, PrimError> {
        if self.depth >= MAX_DEPTH {
            return Err(PrimError::new(
                ErrKind::Budget,
                format!("call depth {MAX_DEPTH} exceeded (a hook or function calls itself?)"),
            ));
        }
        Ok(Frame {
            depth: self.depth + 1,
            ..*self
        })
    }
}

/// What a package may do; known once its manifest is checked.
struct Grant {
    declared: Caps,
    confirm_free: Arc<[Arc<str>]>,
}

#[derive(Default)]
pub(crate) struct Staged {
    /// Full names (`pkg.name`) and functions.
    pub fns: Vec<(String, RegistryKey)>,
    pub hooks: Vec<(String, RegistryKey)>,
}

/// State shared by the VM's callbacks, its interrupt and the host.
pub(crate) struct Shared {
    /// The package (directory) name.
    pub pkg: Arc<str>,
    pub limits: Limits,
    /// Capabilities a trust grant adds beyond the source ceiling.
    pub trusted: Caps,
    /// Programs the trust grant lets `vett.exec` run (project packages).
    pub exec_allow: Arc<[Arc<str>]>,
    host: Weak<Inner>,
    frames: Mutex<Vec<Frame>>,
    ticks: AtomicU64,
    /// Set when a budget runs out; every later checkpoint of the chain fails too, so a
    /// script cannot `pcall` its way past the limit.
    tripped: Mutex<Option<PrimError>>,
    loading: AtomicBool,
    grant: OnceLock<Grant>,
    staged: Mutex<Staged>,
    pub manifest: OnceLock<(Manifest, RegistryKey)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    pub fn top(&self) -> Option<Frame> {
        lock(&self.frames).last().copied()
    }

    fn current(&self) -> mlua::Result<Frame> {
        self.top()
            .ok_or_else(|| into_lua_err(PrimError::internal("no call is running in this package")))
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Acquire)
    }

    pub fn finish_loading(&self) {
        self.loading.store(false, Ordering::Release);
    }

    pub fn take_staged(&self) -> Staged {
        std::mem::take(&mut *lock(&self.staged))
    }

    fn host(&self) -> mlua::Result<Arc<Inner>> {
        self.host
            .upgrade()
            .ok_or_else(|| into_lua_err(PrimError::unavailable("the host is shutting down")))
    }

    fn on_interrupt(&self) -> mlua::Result<VmState> {
        if let Some(e) = lock(&self.tripped).clone() {
            return Err(into_lua_err(e));
        }
        let Some(deadline) = lock(&self.frames).last().map(|f| f.deadline) else {
            return Ok(VmState::Continue);
        };
        let n = self.ticks.fetch_add(1, Ordering::Relaxed) + 1;
        let err = if n > self.limits.instructions {
            Some(PrimError::new(
                ErrKind::Budget,
                format!(
                    "package `{}` ran past its instruction budget ({} checkpoints)",
                    self.pkg, self.limits.instructions
                ),
            ))
        } else if n.is_multiple_of(128) && Instant::now() >= deadline {
            Some(self.timeout_error())
        } else {
            None
        };
        match err {
            Some(e) => {
                *lock(&self.tripped) = Some(e.clone());
                Err(into_lua_err(e))
            }
            None => Ok(VmState::Continue),
        }
    }

    pub fn timeout_error(&self) -> PrimError {
        PrimError::timeout(
            &format!("call into package {}", self.pkg),
            self.limits.timeout,
        )
    }

    fn not_loading(&self, what: &str) -> mlua::Result<()> {
        if self.is_loading() {
            Ok(())
        } else {
            Err(mlua::Error::runtime(format!(
                "{what} is only allowed while the package loads (at the top level of its modules)"
            )))
        }
    }

    /// Normalizes and stages a function registration.
    fn stage_fn(&self, lua: &Lua, name: &str, f: Function) -> mlua::Result<()> {
        self.not_loading("vett.fn.register")?;
        let full = match name.split_once('.') {
            None if is_ident(name) => format!("{}.{name}", self.pkg),
            Some((ns, short)) if is_ident_dash(ns) && is_ident(short) => name.to_owned(),
            _ => {
                return Err(mlua::Error::runtime(format!(
                    "invalid function name `{name}`: use `[a-z_][a-z0-9_]*` (or `pkg.name` to override another package's function)"
                )));
            }
        };
        let mut st = lock(&self.staged);
        if st.fns.iter().any(|(n, _)| *n == full) {
            return Err(mlua::Error::runtime(format!(
                "function `{full}` is registered twice"
            )));
        }
        st.fns.push((full, lua.create_registry_value(f)?));
        Ok(())
    }

    fn stage_hook(&self, lua: &Lua, kind: &str, f: Function) -> mlua::Result<()> {
        self.not_loading("vett.hook.on")?;
        if !manifest::is_hook_kind(kind) {
            return Err(mlua::Error::runtime(format!(
                "invalid event kind `{kind}`: use `[a-z][a-z0-9_.:-]*`"
            )));
        }
        lock(&self.staged)
            .hooks
            .push((kind.to_owned(), lua.create_registry_value(f)?));
        Ok(())
    }
}

/// Builds each primitive call's context from the package and the current frame.
struct VmCx {
    shared: Arc<Shared>,
    services: Arc<Services>,
    journal: Arc<Journal>,
    caller: Caller,
}

impl CxProvider for VmCx {
    fn cx(&self, _lua: &Lua) -> Result<Cx, PrimError> {
        let frame = self
            .shared
            .top()
            .ok_or_else(|| PrimError::internal("primitive called outside a host call"))?;
        // Before the manifest is checked nothing is granted.
        let (declared, confirm_free) = self
            .shared
            .grant
            .get()
            .map_or((Caps::empty(), Arc::from([])), |g| {
                (g.declared, g.confirm_free.clone())
            });
        let left = frame.deadline.saturating_duration_since(Instant::now());
        let cx = Cx::new(
            self.services.clone(),
            self.journal.clone(),
            self.caller.clone(),
            declared,
        )
        .with_trusted_grant(declared, self.shared.trusted)
        .with_confirm_free(confirm_free)
        .with_exec_allow(self.shared.exec_allow.clone())
        .with_initiator(frame.initiator)
        .with_mode(frame.mode)
        .with_trace(frame.trace)
        .with_timeout(Some(left));
        cx.with_depth(frame.depth)
    }
}

/// The package's files and global environment, for `require`.
struct ModuleCtx {
    files: Arc<dyn PackageFiles>,
    env: RegistryKey,
    pkg: Arc<str>,
    layer: Layer,
    libs: Arc<Libraries>,
}

/// Every package's files by name and layer, for `require("@package")`.
#[derive(Default)]
pub(crate) struct Libraries(pub HashMap<String, Vec<LibEntry>>);

pub(crate) type LibEntry = (Layer, Arc<dyn PackageFiles>);

type LibLookup = Option<Result<Arc<dyn PackageFiles>, ()>>;

impl Libraries {
    /// The files of `name` a package of `layer` may require: the most trusted-to-least
    /// order is first-party, user, project, so `layer` sees its own layer and those
    /// before it; the latest such layer wins.
    fn get(&self, name: &str, layer: Layer) -> LibLookup {
        let all = self.0.get(name)?;
        Some(
            all.iter()
                .filter(|(l, _)| *l <= layer)
                .max_by_key(|(l, _)| *l)
                .map(|(_, f)| f.clone())
                .ok_or(()),
        )
    }
}

/// Resolves `spec` and loads it: a module of this package, or of a library package.
async fn require(lua: &Lua, spec: &str) -> mlua::Result<Value> {
    match resolve_target(spec).map_err(ext)? {
        RequireTarget::Own(paths) => load_module(lua, spec, &paths).await,
        RequireTarget::Lib { package, paths } => {
            let files = {
                let m = lua
                    .app_data_ref::<ModuleCtx>()
                    .expect("module context installed");
                match m.libs.get(&package, m.layer) {
                    None => {
                        return Err(ext(RequireError::NoLibrary {
                            spec: spec.to_owned(),
                            package,
                        }));
                    }
                    Some(Err(())) => {
                        return Err(ext(RequireError::LibraryNotAllowed {
                            spec: spec.to_owned(),
                            package,
                        }));
                    }
                    Some(Ok(f)) => f,
                }
            };
            load_from(lua, spec, &paths, files, Some(&package)).await
        }
    }
}

enum Slot {
    Loading,
    Loaded(RegistryKey),
}

#[derive(Default)]
struct ModuleCache(HashMap<ModulePath, Slot>);

fn ext<E: std::error::Error + Send + Sync + 'static>(e: E) -> mlua::Error {
    mlua::Error::external(e)
}

/// Loads (once) and runs a package module; later loads return the cached value.
pub(crate) async fn load_module(
    lua: &Lua,
    spec: &str,
    candidates: &[ModulePath],
) -> mlua::Result<Value> {
    let files = lua
        .app_data_ref::<ModuleCtx>()
        .expect("module context installed")
        .files
        .clone();
    load_from(lua, spec, candidates, files, None).await
}

/// Loads (once) a module of `files`: this package's (`lib` is `None`) or library `lib`'s.
/// Either way it runs in this package's environment, with its capabilities.
async fn load_from(
    lua: &Lua,
    spec: &str,
    candidates: &[ModulePath],
    files: Arc<dyn PackageFiles>,
    lib: Option<&str>,
) -> mlua::Result<Value> {
    // Cache keys: library modules are `@lib/path`, never a package path.
    let key = |c: &ModulePath| match lib {
        None => c.clone(),
        Some(l) => ModulePath(format!("@{l}/{c}")),
    };
    {
        let cache = lua
            .app_data_ref::<ModuleCache>()
            .expect("module cache installed");
        for c in candidates {
            match cache.0.get(&key(c)) {
                Some(Slot::Loaded(k)) => return lua.registry_value(k),
                Some(Slot::Loading) => return Err(ext(RequireError::Cycle(c.to_string()))),
                None => {}
            }
        }
    }
    let (pkg, env) = {
        let m = lua
            .app_data_ref::<ModuleCtx>()
            .expect("module context installed");
        (m.pkg.clone(), lua.registry_value::<Table>(&m.env)?)
    };
    let mut found = None;
    for c in candidates {
        if let Some(src) = files.read(c).map_err(ext)? {
            found = Some((key(c), src));
            break;
        }
    }
    let Some((path, src)) = found else {
        return Err(ext(RequireError::NotFound {
            spec: spec.to_owned(),
            tried: candidates
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        }));
    };
    lua.app_data_mut::<ModuleCache>()
        .expect("module cache installed")
        .0
        .insert(path.clone(), Slot::Loading);
    let run = async {
        let f = lua
            .load(src)
            .set_name(match lib {
                None => format!("@{pkg}/{path}"),
                // `path` is already `@lib/...`.
                Some(_) => path.to_string(),
            })
            .set_environment(env)
            .into_function()?;
        let v: Value = f.call_async(()).await?;
        Ok::<_, mlua::Error>(if v.is_nil() { Value::Boolean(true) } else { v })
    };
    let res = run.await;
    let mut cache = lua
        .app_data_mut::<ModuleCache>()
        .expect("module cache installed");
    match res {
        Ok(v) => {
            cache
                .0
                .insert(path, Slot::Loaded(lua.create_registry_value(&v)?));
            Ok(v)
        }
        Err(e) => {
            cache.0.remove(&path);
            Err(e)
        }
    }
}

/// Converts a Luau value to JSON. Only data crosses between packages and the host.
pub(crate) fn to_json(lua: &Lua, v: Value) -> Result<serde_json::Value, PrimError> {
    lua.from_value::<serde_json::Value>(v).map_err(|e| {
        PrimError::invalid_args(format!(
            "values crossing a package boundary must be data (nil, booleans, numbers, strings, tables): {e}"
        ))
    })
}

/// A Luau error as the typed error callers see.
pub(crate) fn to_prim(e: &mlua::Error) -> PrimError {
    if let Some(p) = prim_error(e) {
        return p.clone();
    }
    match root_cause(e) {
        mlua::Error::MemoryError(m) => {
            PrimError::new(ErrKind::Budget, format!("memory limit exceeded: {m}"))
        }
        mlua::Error::ExternalError(x)
            if x.downcast_ref::<RequireError>().is_some()
                || x.downcast_ref::<ManifestErrors>().is_some() =>
        {
            PrimError::invalid_args(x.to_string())
        }
        _ => PrimError::external(split_error(e).0).retryable(false),
    }
}

/// One package's VM.
pub(crate) struct Vm {
    pub lua: Lua,
    pub shared: Arc<Shared>,
    gate: Semaphore,
    owner: Mutex<Option<u64>>,
}

/// While held, the VM runs a call: pops the frame and frees the VM when dropped.
pub(crate) struct Entered<'a> {
    vm: &'a Vm,
    permit: Option<SemaphorePermit<'a>>,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        lock(&self.vm.shared.frames).pop();
        if self.permit.is_some() {
            *lock(&self.vm.owner) = None;
        }
    }
}

pub(crate) struct VmConfig<'a> {
    pub host: Weak<Inner>,
    pub pkg: &'a str,
    pub source: Source,
    pub trusted: Caps,
    pub exec_allow: Arc<[Arc<str>]>,
    pub files: Arc<dyn PackageFiles>,
    pub layer: Layer,
    pub libs: Arc<Libraries>,
    pub registry: &'a Registry,
    pub services: Arc<Services>,
    pub journal: Arc<Journal>,
    pub limits: Limits,
}

impl Vm {
    pub fn new(cfg: VmConfig<'_>) -> mlua::Result<Arc<Vm>> {
        let lua = Lua::new_with(StdLib::ALL_SAFE, LuaOptions::default())?;
        lua.set_memory_limit(cfg.limits.memory)?;
        let pkg: Arc<str> = Arc::from(cfg.pkg);
        let shared = Arc::new(Shared {
            pkg: pkg.clone(),
            limits: cfg.limits,
            trusted: cfg.trusted,
            exec_allow: cfg.exec_allow,
            host: cfg.host,
            frames: Mutex::new(Vec::new()),
            ticks: AtomicU64::new(0),
            tripped: Mutex::new(None),
            loading: AtomicBool::new(true),
            grant: OnceLock::new(),
            staged: Mutex::new(Staged::default()),
            manifest: OnceLock::new(),
        });
        set_cx_provider(
            &lua,
            Arc::new(VmCx {
                shared: shared.clone(),
                services: cfg.services,
                journal: cfg.journal,
                caller: Caller::new(pkg.clone(), cfg.source),
            }),
        );

        let vett = lua.create_table()?;
        install(&lua, cfg.registry, &vett)?;
        for f in HOST_FIELDS {
            if !vett.raw_get::<Value>(*f)?.is_nil() {
                return Err(into_lua_err(PrimError::internal(format!(
                    "primitive namespace `{f}` collides with the host field `vett.{f}`"
                ))));
            }
        }
        vett.raw_set("err", error_info_fn(&lua)?)?;
        vett.raw_set("package", package_fn(&lua, &shared, cfg.registry.clone())?)?;
        vett.raw_set("fn", fn_table(&lua, &shared)?)?;
        vett.raw_set("hook", hook_table(&lua, &shared)?)?;
        let sh = shared.clone();
        vett.raw_set(
            "dry_run",
            lua.create_function(move |_, ()| Ok(sh.current()?.mode == Mode::DryRun))?,
        )?;
        vett.raw_set("log", log_fn(&lua, &shared)?)?;
        vett.set_readonly(true);

        let globals = lua.globals();
        globals.raw_set("vett", vett)?;
        globals.raw_set(
            "require",
            lua.create_async_function(
                |lua, spec: String| async move { require(&lua, &spec).await },
            )?,
        )?;
        lua.sandbox(true)?;

        // One environment for all the package's modules: its own globals, falling back to
        // the frozen builtins.
        let env = lua.create_table()?;
        let meta = lua.create_table()?;
        meta.raw_set("__index", globals)?;
        meta.raw_set("__metatable", "locked")?;
        meta.set_readonly(true);
        env.set_metatable(Some(meta))?;
        lua.set_app_data(ModuleCtx {
            files: cfg.files,
            env: lua.create_registry_value(env)?,
            pkg,
            layer: cfg.layer,
            libs: cfg.libs,
        });
        lua.set_app_data(ModuleCache::default());

        let sh = shared.clone();
        lua.set_interrupt(move |_| sh.on_interrupt());

        Ok(Arc::new(Vm {
            lua,
            shared,
            gate: Semaphore::new(1),
            owner: Mutex::new(None),
        }))
    }

    /// Enters the VM for `frame`'s chain, waiting (until the frame's deadline) while another
    /// chain is using it.
    pub async fn enter(&self, frame: Frame) -> Result<Entered<'_>, PrimError> {
        let reentrant = *lock(&self.owner) == Some(frame.trace);
        let permit = if reentrant {
            None
        } else {
            let p = tokio::time::timeout_at(frame.deadline, self.gate.acquire())
                .await
                .map_err(|_| self.shared.timeout_error())?
                .map_err(|_| PrimError::internal("package VM is closed"))?;
            *lock(&self.owner) = Some(frame.trace);
            self.shared.ticks.store(0, Ordering::Relaxed);
            *lock(&self.shared.tripped) = None;
            Some(p)
        };
        lock(&self.shared.frames).push(frame);
        Ok(Entered { vm: self, permit })
    }

    /// Runs `init.luau` and returns what it returned.
    pub async fn run_init(&self, frame: Frame) -> mlua::Result<Value> {
        let deadline = frame.deadline;
        let _in = self.enter(frame).await.map_err(into_lua_err)?;
        let res = tokio::time::timeout_at(
            deadline,
            load_module(&self.lua, "./init", &[ModulePath::init()]),
        )
        .await
        .unwrap_or_else(|_| Err(into_lua_err(self.shared.timeout_error())));
        match lock(&self.shared.tripped).clone() {
            Some(t) if res.is_ok() => Err(into_lua_err(t)),
            _ => res,
        }
    }

    /// Calls the function `get` returns with JSON arguments; returns JSON.
    pub async fn call(
        &self,
        frame: Frame,
        get: impl FnOnce(&Lua) -> mlua::Result<Function>,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, PrimError> {
        self.call_many(frame, get, vec![args]).await
    }

    /// Calls with several arguments (each converted from JSON).
    pub async fn call_many(
        &self,
        frame: Frame,
        get: impl FnOnce(&Lua) -> mlua::Result<Function>,
        args: Vec<serde_json::Value>,
    ) -> Result<serde_json::Value, PrimError> {
        let deadline = frame.deadline;
        let _in = self.enter(frame).await?;
        let lua = &self.lua;
        let run = async {
            let f = get(lua)?;
            let a = args
                .iter()
                .map(|v| encode(lua, v))
                .collect::<mlua::Result<mlua::MultiValue>>()?;
            f.call_async::<Value>(a).await
        };
        let res = tokio::time::timeout_at(deadline, run).await;
        let tripped = lock(&self.shared.tripped).clone();
        match res {
            Err(_) => Err(self.shared.timeout_error()),
            Ok(Err(e)) => Err(tripped.unwrap_or_else(|| to_prim(&e))),
            Ok(Ok(v)) => match tripped {
                Some(t) => Err(t),
                None => to_json(lua, v),
            },
        }
    }

    /// The manifest table, once loaded.
    pub fn manifest_table(&self) -> mlua::Result<Table> {
        let (_, key) = self
            .shared
            .manifest
            .get()
            .ok_or_else(|| mlua::Error::runtime("package has no manifest"))?;
        self.lua.registry_value(key)
    }
}

fn package_fn(lua: &Lua, shared: &Arc<Shared>, registry: Registry) -> mlua::Result<Function> {
    let sh = shared.clone();
    lua.create_function(move |lua, t: Table| {
        sh.not_loading("vett.package")?;
        if sh.manifest.get().is_some() {
            return Err(mlua::Error::runtime(
                "vett.package was already called by this package",
            ));
        }
        let parsed = manifest::parse(&t, &sh.pkg, &registry).map_err(ext)?;
        for (name, f) in parsed.fns {
            sh.stage_fn(lua, &name, f)?;
        }
        for (kind, f) in parsed.hooks {
            sh.stage_hook(lua, &kind, f)?;
        }
        let m = parsed.manifest;
        let _ = sh.grant.set(Grant {
            declared: m.caps,
            confirm_free: m.confirm_free_names(),
        });
        t.set_readonly(true);
        let _ = sh.manifest.set((m, lua.create_registry_value(&t)?));
        Ok(t)
    })
}

fn fn_table(lua: &Lua, shared: &Arc<Shared>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let sh = shared.clone();
    t.raw_set(
        "register",
        lua.create_function(move |lua, (name, f): (String, Function)| sh.stage_fn(lua, &name, f))?,
    )?;
    let sh = shared.clone();
    t.raw_set(
        "call",
        lua.create_async_function(move |lua, (name, args): (String, Value)| {
            let sh = sh.clone();
            async move {
                let parent = sh.current()?;
                let host = sh.host()?;
                let json = to_json(&lua, args).map_err(into_lua_err)?;
                let frame = parent.child().map_err(into_lua_err)?;
                let out = host
                    .call_fn_at(frame, &name, json)
                    .await
                    .map_err(into_lua_err)?;
                encode(&lua, &out)
            }
        })?,
    )?;
    t.set_readonly(true);
    Ok(t)
}

fn hook_table(lua: &Lua, shared: &Arc<Shared>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let sh = shared.clone();
    t.raw_set(
        "on",
        lua.create_function(move |lua, (kind, f): (String, Function)| {
            sh.stage_hook(lua, &kind, f)
        })?,
    )?;
    let sh = shared.clone();
    t.raw_set(
        "emit",
        lua.create_async_function(move |lua, (kind, payload): (String, Value)| {
            let sh = sh.clone();
            async move {
                let parent = sh.current()?;
                let host = sh.host()?;
                let json = to_json(&lua, payload).map_err(into_lua_err)?;
                let frame = parent.child().map_err(into_lua_err)?;
                let outcomes = host.emit_at(Some(frame), &kind, &json, parent.mode).await;
                let list: Vec<serde_json::Value> = outcomes
                    .iter()
                    .map(crate::host::HookOutcome::to_json)
                    .collect();
                encode(&lua, &list)
            }
        })?,
    )?;
    t.set_readonly(true);
    Ok(t)
}

fn log_fn(lua: &Lua, shared: &Arc<Shared>) -> mlua::Result<Function> {
    let sh = shared.clone();
    lua.create_function(move |_, (a, b): (Value, Option<Value>)| {
        let text = |v: &Value| v.to_string().unwrap_or_else(|_| v.type_name().to_owned());
        let (level, msg) = match b {
            Some(m) => {
                let level = match &a {
                    Value::String(s) => s.to_string_lossy(),
                    other => other.type_name().to_owned(),
                };
                (level, text(&m))
            }
            None => ("info".to_owned(), text(&a)),
        };
        let level = match level.as_str() {
            "debug" | "info" | "warn" | "error" => level,
            other => {
                return Err(mlua::Error::runtime(format!(
                    "vett.log: unknown level `{other}` (use debug, info, warn or error)"
                )));
            }
        };
        if let Some(h) = sh.host.upgrade() {
            h.log(&sh.pkg, &level, msg);
        }
        Ok(())
    })
}
