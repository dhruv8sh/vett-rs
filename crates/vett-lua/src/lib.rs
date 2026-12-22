//! Luau host: sandboxed packages, trust, functions, hooks and budgets.
//!
//! vett's tabs, commands and hooks are Luau packages. Each package runs in its own Luau VM
//! (own heap and memory limit, sandboxed standard library, frozen `vett` table) and can reach
//! the world only through the engine's primitives, under the capabilities its manifest
//! declares, clamped by its source and, for project packages, by `vett trust`.
//!
//! ```text
//! Host::builder(registry)
//!     .embedded(first_party)          // or .first_party_dir(dir)
//!     .user_dir(&config.join("lua"))
//!     .project(&repo, &trust_store)   // loads only if trusted and unchanged
//!     .build().await                  // never fails; see Host::diagnostics()
//! ```
//!
//! Inside a package:
//!
//! - `vett.package{ name, version, caps, confirm_free, overrides, plugins, tabs, commands,
//!   views, fns, hooks }` declares the package; `init.luau` must return its result.
//! - `vett.fn.register(name, f)` / `vett.fn.call("pkg.name", args)`: functions callable from
//!   other packages and the host; values cross as data (JSON), never as shared references.
//! - `vett.hook.on(kind, f)` / `vett.hook.emit(kind, payload)`: event hooks, run with
//!   `Initiator::Hook`.
//! - `vett.dry_run()`, `vett.log([level,] message)`, `vett.err(e)`.
//! - `require("./module")` loads `<package>/module.luau` (or `module/init.luau`) once.
//!
//! # Views
//!
//! `views` maps `"<tab>.<surface>"` (one dot; surfaces are `tui`, `gui`, `mobile`, ...) to
//! a view table that frontends run locally (see the `vett-view` crate), in a host with no
//! daemon primitives:
//!
//! ```luau
//! views = { ["items.tui"] = require("./tui") }
//! -- tui.luau
//! return {
//!   init = function(tab_info) return { --[[ state ]] } end,         -- optional
//!   render = function(model, state) return --[[ widget tree ]] end, -- required
//!   keys = { ["d"] = { short = "delete", help = "delete the selected rows", -- optional
//!     run = function(model, state) return { action = "delete" } end } },
//! }
//! ```
//!
//! Each key has two names: `short` (one or two words) for the hint bar, and `help` (a full
//! description) for the help screen and the GUI's key list. Without `short`, the hint bar
//! shows the first word of `help`. Built-in keys have short names too (`down`, `select`).
//! A key's `scope` says what it acts on, and frontends place it by that: `"item"` (the
//! highlighted row) or `"package"` (the tab as a whole; the default). The shell's own and
//! the built-in list keys are global and not declared. The TUI gives each level its own
//! hint line and help section; the GUI also lists item keys in a row's right-click menu.
//! Hint bars never overflow: what does not fit ends in `… ? more` (TUI; `?` lists every
//! key) or moves into a `⋯` menu (GUI); a help longer than two lines there is cut with `…`.
//!
//! `model` holds the tab's filtered rows and list state (`rows`, `cursor`, `selected`,
//! `focused`, `query`, `focus`, ...); the state is also at `model.state`. `render` returns a
//! tree of the surface's widgets. A key handler returns a table of effects, any of:
//! `state` (the new state), `action` (with optional `args`, `rows`, `dry_run`; rows default
//! to the selection, else the focused row), `query`, `open_tab`, `notify`, `copy`,
//! `open_url`, `pass` (also run the built-in on the key; with no built-in and no other
//! effect, the frontend gets the key, e.g. a digit switching tabs). Unknown effect keys are
//! errors.

mod check;
mod diag;
mod files;
mod host;
mod limits;
mod manifest;
mod root;
pub mod trust;
mod util;
mod vm;

pub use check::{check_files, check_package};
pub use diag::{DiagKind, Diagnostic, Severity};
pub use files::{
    DirFiles, EmbeddedFiles, MAX_FILE_BYTES, ModulePath, PackageFiles, RequireError, RequireTarget,
    resolve_require, resolve_target,
};
pub use host::{
    CallOpts, ExportKind, ExportRef, HookOutcome, Host, HostBuilder, Layer, LogLine, PackageInfo,
};
pub use limits::Limits;
pub use manifest::{Manifest, ManifestError, ManifestErrors, OverrideKind, PluginSpec, Symbol};
pub use root::{ROOT_DIAG, ROOT_FILE, RootConfig, rooted};
pub use trust::{TrustEntry, TrustError, TrustStatus, TrustStore, tree_hash};

#[cfg(test)]
mod tests {
    /// The host is shared across tasks.
    #[test]
    fn host_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<super::Host>();
    }
}
