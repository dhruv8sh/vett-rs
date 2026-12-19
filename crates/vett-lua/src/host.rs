//! The host: loads packages from their layers, keeps the function and hook registries, and
//! runs calls with the right context and budgets.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use mlua::{Function, LuaSerdeExt, RegistryKey, Table, Value};
use serde::Serialize;
use tokio::time::Instant;
use vett_engine::{
    Caller, Caps, Cx, Initiator, Journal, Mode, PrimError, Registry, Services, Source,
};

use crate::diag::{DiagKind, Diagnostic};
use crate::files::{DirFiles, EmbeddedFiles, ModulePath, PackageFiles};
use crate::limits::Limits;
use crate::manifest::{Manifest, OverrideKind, PluginSpec, Symbol};
use crate::root::{ROOT_DIAG, ROOT_FILE, RootConfig};
use crate::trust::{PROJECT_DIR, TrustStatus, TrustStore};
use crate::vm::{Frame, Libraries, Staged, Vm, VmConfig};
use vett_engine::suggest::{hint, suggest};

/// Most diagnostics and log lines kept; older runtime entries are dropped first.
const MAX_DIAGNOSTICS: usize = 1024;
const MAX_LOGS: usize = 1024;

/// Where a package comes from, in load order. Later layers may override earlier ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    FirstParty,
    UserGlobal,
    Project,
}

impl Layer {
    pub const fn as_str(self) -> &'static str {
        match self {
            Layer::FirstParty => "first-party",
            Layer::UserGlobal => "user",
            Layer::Project => "project",
        }
    }
}

/// How a host call runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallOpts {
    pub initiator: Initiator,
    pub mode: Mode,
    /// The call chain's trace id (from [`Host::new_trace`]) so its journal entries can be
    /// found; `None` takes a fresh one.
    pub trace: Option<u64>,
}

impl Default for CallOpts {
    /// A person, live.
    fn default() -> Self {
        CallOpts {
            initiator: Initiator::Person,
            mode: Mode::Live,
            trace: None,
        }
    }
}

impl CallOpts {
    /// Nobody watching, live: package loading, timers.
    pub fn unattended() -> Self {
        CallOpts {
            initiator: Initiator::Unattended,
            ..CallOpts::default()
        }
    }
}

/// What a package exports for the host to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportKind {
    Tab,
    Command,
    View,
}

impl ExportKind {
    /// The manifest field.
    pub const fn key(self) -> &'static str {
        match self {
            ExportKind::Tab => "tabs",
            ExportKind::Command => "commands",
            ExportKind::View => "views",
        }
    }

    const fn symbol_kind(self) -> OverrideKind {
        match self {
            ExportKind::Tab => OverrideKind::Tab,
            ExportKind::Command => OverrideKind::Command,
            ExportKind::View => OverrideKind::View,
        }
    }
}

/// An export and the package that provides it (after overrides).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportRef {
    pub name: String,
    pub package: String,
}

/// A loaded package, as the host and UIs see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageInfo {
    pub name: String,
    pub version: semver::Version,
    pub description: Option<String>,
    pub layer: Layer,
    pub source: Source,
    /// Directory or `<embedded>/name`.
    pub location: String,
    /// Capabilities the manifest asks for.
    pub declared: Caps,
    /// What it actually gets after the source ceiling and trust.
    pub granted: Caps,
    pub confirm_free: Vec<String>,
    pub overrides: Vec<Symbol>,
    pub plugins: BTreeMap<String, PluginSpec>,
    /// Programs `vett.exec` may run for this package (project trust grant).
    pub exec_allow: Vec<String>,
    pub tabs: Vec<String>,
    pub commands: Vec<String>,
    pub views: Vec<String>,
}

/// One hook's result for an event.
#[derive(Debug, Clone, PartialEq)]
pub struct HookOutcome {
    pub package: String,
    pub kind: String,
    pub result: Result<serde_json::Value, PrimError>,
}

impl HookOutcome {
    /// `{package, ok, value}` or `{package, ok = false, error = {kind, message, ...}}`.
    pub fn to_json(&self) -> serde_json::Value {
        match &self.result {
            Ok(v) => serde_json::json!({"package": self.package, "ok": true, "value": v}),
            Err(e) => serde_json::json!({"package": self.package, "ok": false, "error": e}),
        }
    }
}

/// A line a package logged with `vett.log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogLine {
    pub package: String,
    pub level: String,
    pub message: String,
}

#[derive(Clone)]
struct FnEntry {
    vm: Arc<Vm>,
    key: Arc<RegistryKey>,
    package: String,
}

#[derive(Clone)]
struct HookEntry {
    kind: String,
    vm: Arc<Vm>,
    key: Arc<RegistryKey>,
    package: String,
}

#[derive(Clone)]
struct Owner {
    package: String,
    layer: Layer,
}

struct Loaded {
    vm: Arc<Vm>,
    info: PackageInfo,
}

#[derive(Default)]
struct State {
    packages: Vec<Loaded>,
    fns: HashMap<String, FnEntry>,
    hooks: Vec<HookEntry>,
    symbols: HashMap<Symbol, Owner>,
}

pub(crate) struct Inner {
    registry: Registry,
    services: Arc<Services>,
    journal: Arc<Journal>,
    limits: Limits,
    state: RwLock<State>,
    next_trace: AtomicU64,
    diags: Mutex<VecDeque<Diagnostic>>,
    logs: Mutex<VecDeque<LogLine>>,
    root_tabs: Option<Vec<String>>,
    no_root: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A package found on disk or embedded, not yet loaded.
struct Candidate {
    id: String,
    layer: Layer,
    source: Source,
    files: Arc<dyn PackageFiles>,
    trusted: Caps,
    exec: Vec<String>,
}

/// Collects package sources, then loads them all.
pub struct HostBuilder {
    registry: Registry,
    services: Arc<Services>,
    journal: Arc<Journal>,
    limits: Limits,
    candidates: Vec<Candidate>,
    diags: Vec<Diagnostic>,
    /// From the user directory's root file; `None` until [`HostBuilder::user_dir`] reads one.
    root: Option<RootConfig>,
    /// [`HostBuilder::user_dir`] found no root file.
    no_root: bool,
    /// Packages that do not load but may be required as libraries (`@name`).
    libs_only: Vec<Candidate>,
}

impl HostBuilder {
    #[must_use]
    pub fn services(mut self, s: Arc<Services>) -> Self {
        self.services = s;
        self
    }

    #[must_use]
    pub fn journal(mut self, j: Arc<Journal>) -> Self {
        self.journal = j;
        self
    }

    #[must_use]
    pub fn limits(mut self, l: Limits) -> Self {
        self.limits = l;
        self
    }

    /// First-party packages compiled into the binary.
    #[must_use]
    pub fn embedded(mut self, pkgs: impl IntoIterator<Item = EmbeddedFiles>) -> Self {
        let mut pkgs: Vec<_> = pkgs.into_iter().collect();
        pkgs.sort_by(|a, b| a.name().cmp(b.name()));
        for p in pkgs {
            self.candidates.push(Candidate {
                id: p.name().to_owned(),
                layer: Layer::FirstParty,
                source: Source::FirstParty,
                files: Arc::new(p),
                trusted: Caps::empty(),
                exec: Vec::new(),
            });
        }
        self
    }

    /// First-party packages from a directory (`<dir>/<package>/init.luau`).
    #[must_use]
    pub fn first_party_dir(self, dir: &Path) -> Self {
        self.scan(
            dir,
            Layer::FirstParty,
            &Source::FirstParty,
            true,
            Caps::empty(),
            &[],
        )
    }

    /// The person's own packages: `<config>/lua`. Its root file (`init.luau`, see
    /// [`RootConfig`]) says which of them load, in which order, which packages of any layer
    /// are excluded, and which tabs show. Without a root file none load; with an invalid one
    /// none load and the problems are diagnostics.
    #[must_use]
    pub fn user_dir(mut self, dir: &Path) -> Self {
        let root = match RootConfig::load(dir) {
            Ok(Some(r)) => r,
            Ok(None) => {
                self.no_root = true;
                self.diags.push(
                    Diagnostic::warning(
                        DiagKind::Io,
                        ROOT_DIAG,
                        format!(
                            "no packages: {} has no {ROOT_FILE}; run `vett lua sync`",
                            dir.display()
                        ),
                    )
                    .in_file(ROOT_FILE),
                );
                return self;
            }
            Err(errs) => {
                self.diags.extend(errs);
                return self;
            }
        };
        let before = self.candidates.len();
        self = self.scan(
            dir,
            Layer::UserGlobal,
            &Source::UserGlobal,
            true,
            Caps::empty(),
            &[],
        );
        let mut found: Vec<Candidate> = self.candidates.drain(before..).collect();
        for c in &found {
            // A library (`lib.luau`) need not load to be required.
            let is_lib = matches!(c.files.read(&ModulePath("lib.luau".into())), Ok(Some(_)));
            if !root.packages.contains(&c.id) && !root.exclude.contains(&c.id) && !is_lib {
                self.diags.push(
                    Diagnostic::warning(
                        DiagKind::Io,
                        &c.id,
                        format!("not loaded: `{}` is not in `packages` in {ROOT_FILE}", c.id),
                    )
                    .in_file(ROOT_FILE),
                );
            }
        }
        for name in &root.packages {
            match found.iter().position(|c| &c.id == name) {
                Some(i) => self.candidates.push(found.remove(i)),
                None => self.diags.push(
                    Diagnostic::warning(
                        DiagKind::Io,
                        ROOT_DIAG,
                        format!(
                            "`packages` lists `{name}`, but {} has no such package",
                            dir.display()
                        ),
                    )
                    .in_file(ROOT_FILE),
                ),
            }
        }
        // The rest do not load; libraries among them can still be required.
        self.libs_only.extend(found.into_iter().filter(|c| {
            !root.exclude.contains(&c.id)
                && matches!(c.files.read(&ModulePath("lib.luau".into())), Ok(Some(_)))
        }));
        self.root = Some(root);
        self
    }

    /// A project's packages in `<root>/.vett/lua`. They load only when `trust` has a grant
    /// for `root` and `.vett/` has not changed since; otherwise none of them load and each
    /// gets a diagnostic saying why.
    #[must_use]
    pub fn project(mut self, root: &Path, trust: &TrustStore) -> Self {
        let dir = root.join(PROJECT_DIR).join("lua");
        let source = Source::Project {
            root: Arc::from(root),
        };
        let before = self.candidates.len();
        // Symlinked package directories are not followed in projects: their contents
        // would not be covered by the trust hash.
        self = self.scan(&dir, Layer::Project, &source, false, Caps::empty(), &[]);
        if self.candidates.len() == before {
            return self;
        }
        let found: Vec<Candidate> = self.candidates.drain(before..).collect();
        let deny = |kind, msg: String, found: Vec<Candidate>, diags: &mut Vec<Diagnostic>| {
            for c in found {
                diags.push(Diagnostic::error(kind, c.id, msg.clone()));
            }
        };
        match trust.check(root) {
            Ok(TrustStatus::Trusted(entry)) => {
                for mut c in found {
                    c.trusted = entry.caps;
                    c.exec.clone_from(&entry.exec);
                    self.candidates.push(c);
                }
            }
            Ok(TrustStatus::Untrusted) => deny(
                DiagKind::Untrusted,
                format!(
                    "untrusted: project {} is not trusted; review .vett/ and run `vett trust`",
                    root.display()
                ),
                found,
                &mut self.diags,
            ),
            Ok(TrustStatus::Changed { .. }) => deny(
                DiagKind::ChangedSinceTrust,
                format!(
                    "changed since trust: {}/.vett changed after it was trusted; review it and run `vett trust` again",
                    root.display()
                ),
                found,
                &mut self.diags,
            ),
            Err(e) => deny(
                DiagKind::Io,
                format!("trust check failed: {e}"),
                found,
                &mut self.diags,
            ),
        }
        self
    }

    fn scan(
        mut self,
        dir: &Path,
        layer: Layer,
        source: &Source,
        follow_links: bool,
        trusted: Caps,
        exec: &[String],
    ) -> Self {
        let rd = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return self,
            Err(e) => {
                self.diags.push(Diagnostic::error(
                    DiagKind::Io,
                    dir.display().to_string(),
                    format!("cannot read package directory: {e}"),
                ));
                return self;
            }
        };
        let mut dirs: Vec<(String, PathBuf)> = Vec::new();
        for ent in rd.flatten() {
            let Ok(name) = ent.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let Ok(ft) = ent.file_type() else { continue };
            let is_dir = ft.is_dir() || (follow_links && ft.is_symlink() && ent.path().is_dir());
            if is_dir {
                dirs.push((name, ent.path()));
            } else if ft.is_symlink() && ent.path().is_dir() {
                self.diags.push(Diagnostic::error(
                    DiagKind::Io,
                    name,
                    "project package directories may not be symlinks",
                ));
            }
        }
        dirs.sort();
        for (name, path) in dirs {
            if !path.join("init.luau").exists() {
                self.diags.push(
                    Diagnostic::warning(DiagKind::Io, name, "no init.luau: not a package")
                        .in_file("init.luau"),
                );
                continue;
            }
            match DirFiles::open(&path) {
                Ok(files) => self.candidates.push(Candidate {
                    id: name,
                    layer,
                    source: source.clone(),
                    files: Arc::new(files),
                    trusted,
                    exec: exec.to_vec(),
                }),
                Err(e) => self.diags.push(Diagnostic::error(
                    DiagKind::Io,
                    name,
                    format!("cannot open package: {e}"),
                )),
            }
        }
        self
    }

    /// Loads every package, in layer order. Never fails: problems become diagnostics.
    pub async fn build(self) -> Host {
        let inner = Arc::new(Inner {
            registry: self.registry,
            services: self.services,
            journal: self.journal,
            limits: self.limits,
            state: RwLock::new(State::default()),
            next_trace: AtomicU64::new(1),
            diags: Mutex::new(self.diags.into()),
            logs: Mutex::new(VecDeque::new()),
            root_tabs: self.root.as_ref().and_then(|r| r.tabs.clone()),
            no_root: self.no_root,
        });
        let mut candidates = self.candidates;
        if let Some(root) = &self.root {
            candidates.retain(|c| !root.exclude.contains(&c.id));
        }
        // Stable: the user layer keeps the root file's order.
        candidates.sort_by_key(|c| c.layer);
        let mut libs = Libraries::default();
        for c in candidates.iter().chain(&self.libs_only) {
            libs.0
                .entry(c.id.clone())
                .or_default()
                .push((c.layer, c.files.clone()));
        }
        let libs = Arc::new(libs);
        for c in candidates {
            let id = c.id.clone();
            match inner.load(c, &libs).await {
                Ok(warnings) => warnings.into_iter().for_each(|d| inner.push_diag(d)),
                Err(errs) => {
                    for d in errs {
                        tracing::warn!(package = %id, "{d}");
                        inner.push_diag(d);
                    }
                }
            }
        }
        Host { inner }
    }
}

impl Inner {
    fn push_diag(&self, d: Diagnostic) {
        let mut q = lock(&self.diags);
        if q.len() >= MAX_DIAGNOSTICS {
            q.pop_front();
        }
        q.push_back(d);
    }

    pub(crate) fn log(&self, package: &str, level: &str, message: String) {
        match level {
            "debug" => tracing::debug!(package, "{message}"),
            "warn" => tracing::warn!(package, "{message}"),
            "error" => tracing::error!(package, "{message}"),
            _ => tracing::info!(package, "{message}"),
        }
        let mut q = lock(&self.logs);
        if q.len() >= MAX_LOGS {
            q.pop_front();
        }
        q.push_back(LogLine {
            package: package.to_owned(),
            level: level.to_owned(),
            message,
        });
    }

    fn new_trace(&self) -> u64 {
        self.next_trace.fetch_add(1, Ordering::Relaxed)
    }

    fn frame(&self, opts: CallOpts) -> Frame {
        Frame {
            initiator: opts.initiator,
            mode: opts.mode,
            depth: 0,
            trace: opts.trace.unwrap_or_else(|| self.new_trace()),
            deadline: Instant::now() + self.limits.timeout,
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, State> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Loads one package. `Ok` carries warnings; `Err` the reasons it did not load.
    async fn load(
        self: &Arc<Self>,
        c: Candidate,
        libs: &Arc<Libraries>,
    ) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
        let id = c.id.clone();
        let one = |d: Diagnostic| vec![d];
        match c.files.read(&ModulePath::init()) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(one(Diagnostic::error(
                    DiagKind::Io,
                    &id,
                    "no init.luau: not a package",
                )
                .in_file("init.luau")));
            }
            Err(e) => {
                return Err(one(Diagnostic::error(
                    DiagKind::Require,
                    &id,
                    e.to_string(),
                )
                .in_file("init.luau")));
            }
        }
        let vm = Vm::new(VmConfig {
            host: Arc::downgrade(self),
            pkg: &id,
            source: c.source.clone(),
            trusted: c.trusted,
            exec_allow: c
                .exec
                .iter()
                .map(|p| Arc::<str>::from(p.as_str()))
                .collect(),
            files: c.files.clone(),
            layer: c.layer,
            libs: libs.clone(),
            registry: &self.registry,
            services: self.services.clone(),
            journal: self.journal.clone(),
            limits: self.limits,
        })
        .map_err(|e| one(Diagnostic::from_lua(&id, &e, DiagKind::Runtime)))?;

        let frame = self.frame(CallOpts::unattended());
        let returned = vm
            .run_init(frame)
            .await
            .map_err(|e| one(Diagnostic::from_lua(&id, &e, DiagKind::Runtime)))?;
        vm.shared.finish_loading();
        let Some((manifest, key)) = vm.shared.manifest.get() else {
            return Err(one(Diagnostic::error(
                DiagKind::Manifest,
                &id,
                "init.luau must return vett.package{ ... }",
            )
            .in_file("init.luau")));
        };
        let same = match &returned {
            Value::Table(t) => vm
                .lua
                .registry_value::<Table>(key)
                .is_ok_and(|m| m.to_pointer() == t.to_pointer()),
            _ => false,
        };
        if !same {
            return Err(one(Diagnostic::error(
                DiagKind::Manifest,
                &id,
                "init.luau must return the table vett.package{ ... } returned",
            )
            .in_file("init.luau")));
        }
        let manifest = manifest.clone();
        let staged = vm.shared.take_staged();

        let granted = Cx::new(
            self.services.clone(),
            self.journal.clone(),
            Caller::new(id.as_str(), c.source.clone()),
            manifest.caps,
        )
        .with_trusted_grant(manifest.caps, c.trusted)
        .grant();
        let info = PackageInfo {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            layer: c.layer,
            source: c.source,
            location: c.files.location(),
            declared: manifest.caps,
            granted,
            confirm_free: manifest.confirm_free.clone(),
            overrides: manifest.overrides.clone(),
            plugins: manifest.plugins.clone(),
            exec_allow: c.exec,
            tabs: manifest.tabs.clone(),
            commands: manifest.commands.clone(),
            views: manifest.views.clone(),
        };

        self.commit(c.layer, vm, info, &manifest, staged)
    }

    /// Checks the package's names against what is loaded (override rules) and, when
    /// allowed, registers it. `Ok` carries warnings.
    fn commit(
        &self,
        layer: Layer,
        vm: Arc<Vm>,
        info: PackageInfo,
        manifest: &Manifest,
        staged: Staged,
    ) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
        // Every name the package defines.
        let me = manifest.name.clone();
        let fn_syms: Vec<Symbol> = staged
            .fns
            .iter()
            .map(|(n, _)| Symbol::new(OverrideKind::Fn, n.clone()))
            .collect();
        let provided: Vec<Symbol> = std::iter::once(Symbol::new(OverrideKind::Package, me.clone()))
            .chain(manifest.export_symbols())
            .chain(fn_syms)
            .collect();

        let mut st = self.write();
        let mut errors = Vec::new();
        let mut used: Vec<&Symbol> = Vec::new();
        let mut replaced: Vec<String> = Vec::new();
        let ovr = |e: String| Diagnostic::error(DiagKind::Override, &me, e).in_file("init.luau");
        for sym in &provided {
            match st.symbols.get(sym) {
                Some(owner) if replaced.contains(&owner.package) => {}
                Some(owner) => {
                    if !manifest.overrides.contains(sym) {
                        errors.push(ovr(format!(
                            "`{sym}` is already defined by package `{}` ({}); add \"{sym}\" to `overrides` to replace it",
                            owner.package,
                            owner.layer.as_str()
                        )));
                    } else if owner.layer >= layer {
                        errors.push(ovr(format!(
                            "`{sym}` is defined by package `{}` in the {} layer; only packages from earlier layers can be overridden",
                            owner.package,
                            owner.layer.as_str()
                        )));
                    } else {
                        used.push(sym);
                        if sym.kind == OverrideKind::Package {
                            replaced.push(owner.package.clone());
                        }
                    }
                }
                None => {
                    if sym.kind == OverrideKind::Fn
                        && let Some((ns, _)) = sym.name.split_once('.')
                        && ns != me
                    {
                        errors.push(ovr(format!(
                            "registers `{}` in package `{ns}`'s namespace, but no such function exists to override",
                            sym.name
                        )));
                    }
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let warnings = unused_overrides(manifest, &provided, &used);

        for r in &replaced {
            st.packages.retain(|p| p.info.name != *r);
            st.fns.retain(|_, e| e.package != *r);
            st.hooks.retain(|h| h.package != *r);
            st.symbols.retain(|_, o| o.package != *r);
        }
        for sym in provided {
            st.symbols.insert(
                sym,
                Owner {
                    package: me.clone(),
                    layer,
                },
            );
        }
        for (name, key) in staged.fns {
            st.fns.insert(
                name,
                FnEntry {
                    vm: vm.clone(),
                    key: Arc::new(key),
                    package: me.clone(),
                },
            );
        }
        for (kind, key) in staged.hooks {
            st.hooks.push(HookEntry {
                kind,
                vm: vm.clone(),
                key: Arc::new(key),
                package: me.clone(),
            });
        }
        st.packages.push(Loaded { vm, info });
        Ok(warnings)
    }

    pub(crate) async fn call_fn_at(
        &self,
        frame: Frame,
        name: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, PrimError> {
        let entry = {
            let st = self.read();
            st.fns.get(name).cloned().ok_or_else(|| {
                let s = suggest(name, st.fns.keys().map(String::as_str));
                PrimError::not_found(format!("no function `{name}`{}", hint(s)))
            })?
        };
        let key = entry.key.clone();
        entry
            .vm
            .call(frame, move |lua| lua.registry_value::<Function>(&key), args)
            .await
    }

    /// Runs every hook for `kind`, in load order. With `parent`, the hooks run as part of
    /// that chain (one level deeper); otherwise each hook is its own top-level call.
    pub(crate) async fn emit_at(
        &self,
        parent: Option<Frame>,
        kind: &str,
        payload: &serde_json::Value,
        mode: Mode,
    ) -> Vec<HookOutcome> {
        let hooks: Vec<HookEntry> = self
            .read()
            .hooks
            .iter()
            .filter(|h| h.kind == kind)
            .cloned()
            .collect();
        let mut out = Vec::with_capacity(hooks.len());
        for h in hooks {
            let frame = match parent {
                Some(p) => Frame {
                    initiator: Initiator::Hook,
                    ..p
                },
                None => self.frame(CallOpts {
                    initiator: Initiator::Hook,
                    mode,
                    trace: None,
                }),
            };
            let key = h.key.clone();
            let result =
                h.vm.call(
                    frame,
                    move |lua| lua.registry_value::<Function>(&key),
                    payload.clone(),
                )
                .await;
            if let Err(e) = &result {
                self.push_diag(Diagnostic::error(
                    DiagKind::Hook,
                    &h.package,
                    format!("hook for `{kind}` failed: {e}"),
                ));
            }
            out.push(HookOutcome {
                package: h.package,
                kind: kind.to_owned(),
                result,
            });
        }
        out
    }

    fn export_owner(&self, kind: ExportKind, name: &str) -> Result<Arc<Vm>, PrimError> {
        let st = self.read();
        let sym = Symbol::new(kind.symbol_kind(), name);
        let Some(owner) = st.symbols.get(&sym) else {
            let names = st
                .symbols
                .keys()
                .filter(|s| s.kind == kind.symbol_kind())
                .map(|s| s.name.as_str());
            return Err(PrimError::not_found(format!(
                "no {} `{name}`{}",
                kind.symbol_kind().as_str(),
                hint(suggest(name, names))
            )));
        };
        st.packages
            .iter()
            .find(|p| p.info.name == owner.package)
            .map(|p| p.vm.clone())
            .ok_or_else(|| {
                PrimError::internal(format!("package `{}` is not loaded", owner.package))
            })
    }
}

/// Warnings for `overrides` entries that replaced nothing.
fn unused_overrides(manifest: &Manifest, provided: &[Symbol], used: &[&Symbol]) -> Vec<Diagnostic> {
    manifest
        .overrides
        .iter()
        .filter(|o| !used.contains(o))
        .map(|o| {
            let why = if provided.contains(o) {
                "no earlier package defines it"
            } else {
                "this package does not define it"
            };
            Diagnostic::warning(
                DiagKind::Override,
                &manifest.name,
                format!("`overrides` lists `{o}`, but {why}"),
            )
        })
        .collect()
}

/// Walks `kind.name.path...` in a manifest table with raw gets (no metamethods run).
fn lookup(manifest: &Table, kind: ExportKind, name: &str, path: &[String]) -> mlua::Result<Value> {
    let mut v: Value = manifest.raw_get::<Table>(kind.key())?.raw_get(name)?;
    for seg in path {
        v = match v {
            Value::Table(t) => t.raw_get(seg.as_str())?,
            _ => Value::Nil,
        };
    }
    Ok(v)
}

/// The Luau host. Cheap to clone; every clone shares the loaded packages.
#[derive(Clone)]
pub struct Host {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field(
                "packages",
                &self
                    .packages()
                    .iter()
                    .map(|p| p.name.clone())
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl Host {
    /// Starts building a host whose packages can call `registry`'s primitives.
    pub fn builder(registry: Registry) -> HostBuilder {
        HostBuilder {
            registry,
            services: Arc::new(Services::new()),
            journal: Arc::new(Journal::new(1024)),
            limits: Limits::default(),
            candidates: Vec::new(),
            diags: Vec::new(),
            root: None,
            no_root: false,
            libs_only: Vec::new(),
        }
    }

    /// The root file's `tabs`: the tab ids to show, in order. `None` shows every tab.
    pub fn root_tabs(&self) -> Option<&[String]> {
        self.inner.root_tabs.as_deref()
    }

    /// The user directory had no root file, so no user packages loaded.
    pub fn no_root(&self) -> bool {
        self.inner.no_root
    }

    /// Load problems and hook failures, oldest first.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        lock(&self.inner.diags).iter().cloned().collect()
    }

    /// Lines packages logged with `vett.log`, oldest first.
    pub fn logs(&self) -> Vec<LogLine> {
        lock(&self.inner.logs).iter().cloned().collect()
    }

    /// Loaded packages in load order.
    pub fn packages(&self) -> Vec<PackageInfo> {
        self.inner
            .read()
            .packages
            .iter()
            .map(|p| p.info.clone())
            .collect()
    }

    pub fn package(&self, name: &str) -> Option<PackageInfo> {
        self.inner
            .read()
            .packages
            .iter()
            .find(|p| p.info.name == name)
            .map(|p| p.info.clone())
    }

    /// Every registered function's full name, sorted.
    pub fn fn_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.inner.read().fns.keys().cloned().collect();
        v.sort();
        v
    }

    /// `(event kind, package)` for every hook, in the order they run.
    pub fn hooks(&self) -> Vec<(String, String)> {
        self.inner
            .read()
            .hooks
            .iter()
            .map(|h| (h.kind.clone(), h.package.clone()))
            .collect()
    }

    /// A fresh trace id for [`CallOpts::trace`]: the journal entries of calls made with it
    /// are [`Journal::for_trace`](vett_engine::Journal::for_trace)`(id)`.
    pub fn new_trace(&self) -> u64 {
        self.inner.new_trace()
    }

    /// Calls the function `name` (`pkg.fn`). Arguments and the result are JSON data.
    pub async fn call_fn(
        &self,
        name: &str,
        args: serde_json::Value,
        opts: CallOpts,
    ) -> Result<serde_json::Value, PrimError> {
        let frame = self.inner.frame(opts);
        self.inner.call_fn_at(frame, name, args).await
    }

    /// Runs every hook for `kind` (live), in load order, as `Initiator::Hook`. A failing hook
    /// does not stop the others; its error is in its outcome and in the diagnostics.
    pub async fn emit(&self, kind: &str, payload: serde_json::Value) -> Vec<HookOutcome> {
        self.emit_with(kind, payload, Mode::Live).await
    }

    /// [`Host::emit`] in the given mode.
    pub async fn emit_with(
        &self,
        kind: &str,
        payload: serde_json::Value,
        mode: Mode,
    ) -> Vec<HookOutcome> {
        self.inner.emit_at(None, kind, &payload, mode).await
    }

    /// The exports of `kind` and who provides each, sorted by name.
    pub fn exports(&self, kind: ExportKind) -> Vec<ExportRef> {
        let mut v: Vec<ExportRef> = self
            .inner
            .read()
            .symbols
            .iter()
            .filter(|(s, _)| s.kind == kind.symbol_kind())
            .map(|(s, o)| ExportRef {
                name: s.name.clone(),
                package: o.package.clone(),
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// An export's data as JSON. Functions inside it are left out.
    pub fn export_json(
        &self,
        kind: ExportKind,
        name: &str,
    ) -> Result<serde_json::Value, PrimError> {
        let vm = self.inner.export_owner(kind, name)?;
        let v = vm
            .manifest_table()
            .and_then(|m| lookup(&m, kind, name, &[]))
            .map_err(|e| crate::vm::to_prim(&e))?;
        vm.lua
            .from_value_with::<serde_json::Value>(
                v,
                mlua::serde::DeserializeOptions::new().deny_unsupported_types(false),
            )
            .map_err(|e| PrimError::internal(format!("export `{name}` does not convert: {e}")))
    }

    /// Calls the function at `path` (dotted, may be empty) inside an export, e.g. a tab's
    /// `view` or `actions.refresh`.
    pub async fn call_export(
        &self,
        kind: ExportKind,
        name: &str,
        path: &str,
        args: serde_json::Value,
        opts: CallOpts,
    ) -> Result<serde_json::Value, PrimError> {
        let segs: Vec<String> = path
            .split('.')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        self.call_export_at(kind, name, &segs, vec![args], opts)
            .await
    }

    /// Like [`Host::call_export`], with the path as segments (so a segment may hold a dot,
    /// like the key `"."`) and several arguments.
    pub async fn call_export_at(
        &self,
        kind: ExportKind,
        name: &str,
        path: &[String],
        args: Vec<serde_json::Value>,
        opts: CallOpts,
    ) -> Result<serde_json::Value, PrimError> {
        let vm = self.inner.export_owner(kind, name)?;
        let frame = self.inner.frame(opts);
        let (name_s, path_v) = (name.to_owned(), path.to_vec());
        let owner = vm.clone();
        vm.call_many(
            frame,
            move |_| {
                let m = owner.manifest_table()?;
                match lookup(&m, kind, &name_s, &path_v)? {
                    Value::Function(f) => Ok(f),
                    other => Err(vett_engine::lua::into_lua_err(PrimError::not_found(
                        format!(
                            "`{}.{name_s}{}{}` is {}, not a function",
                            kind.key(),
                            if path_v.is_empty() { "" } else { "." },
                            path_v.join("."),
                            other.type_name()
                        ),
                    ))),
                }
            },
            args,
        )
        .await
    }
}
