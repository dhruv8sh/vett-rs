//! Built-in plug-and-play launchers.

pub mod claude_cli;
pub mod codex_cli;
pub mod terminal_agent;
pub mod vscode;

use std::sync::Arc;

use crate::launcher::LauncherRegistry;

pub use claude_cli::CLAUDE;
pub use codex_cli::CODEX;
pub use terminal_agent::{AgentArgs, TerminalAgent};
pub use vscode::{VscodeLauncher, vscode_claude, vscode_codex};

/// The launcher when no setting names one.
pub const DEFAULT: &str = CLAUDE.agent;

/// Builds a [`LauncherRegistry`] populated with all built-in launchers.
pub fn default_registry() -> LauncherRegistry {
    let mut reg = LauncherRegistry::new();
    reg.register(Arc::new(CLAUDE));
    reg.register(Arc::new(CODEX));
    reg.register(Arc::new(vscode_claude()));
    reg.register(Arc::new(vscode_codex()));
    reg
}
