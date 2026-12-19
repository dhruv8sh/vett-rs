//! Out-of-process plugins over JSON-RPC whose methods become vett primitives.
//!
//! A plugin is a program speaking JSON-RPC 2.0 over stdio (see [`protocol`] for the full
//! reference for plugin authors). [`PluginHost::start`] runs it, checks its `initialize`
//! answer, and returns its methods as [`vett_engine::DynPrimitive`]s named
//! `plugin.<name>.<method>`. Merged into the registry with
//! [`vett_engine::Registry::with_dynamic`], they pass through the same gate as built-in
//! primitives: capability checks (every plugin method also needs `plugin`), dry-run
//! previews, confirmation of destructive calls, timeouts and the journal.
//!
//! ```no_run
//! # async fn demo(registry: vett_engine::Registry, cx: vett_engine::Cx) -> Result<(), Box<dyn std::error::Error>> {
//! use vett_engine::Caps;
//! use vett_plugin::{PluginHost, PluginSpec};
//!
//! let host = PluginHost::default();
//! let mut spec = PluginSpec::new("jira", vec!["vett-jira".into()], "/work/repo");
//! spec.max_caps = Caps::PLUGIN | Caps::FORGE_READ;
//! spec.env_allow = vec!["HOME".into(), "JIRA_TOKEN".into()];
//! let registry = registry.with_dynamic(host.start(spec).await?)?;
//! let _issues = registry.call(cx, "plugin.jira.search", serde_json::json!({"q": "bug"})).await?;
//! host.stop("jira").await?;
//! let registry = registry.without_plugin("jira");
//! # Ok(()) }
//! ```

pub mod codec;
mod conn;
mod host;
pub mod protocol;

pub use host::{
    PluginConfig, PluginError, PluginEvent, PluginEventKind, PluginHost, PluginSpec, PluginState,
    PluginStatus, RestartPolicy,
};
pub use protocol::{HandshakeError, PROTOCOL_VERSION};
