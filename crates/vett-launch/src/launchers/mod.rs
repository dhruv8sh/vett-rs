//! Built-in plug-and-play launchers.

pub mod claude_cli;
pub mod codex_cli;
pub mod vscode;

use std::sync::Arc;

use crate::launcher::LauncherRegistry;

pub use claude_cli::ClaudeCliLauncher;
pub use codex_cli::CodexCliLauncher;
pub use vscode::{VscodeLauncher, vscode_claude, vscode_codex};

/// Builds a [`LauncherRegistry`] populated with all built-in launchers.
pub fn default_registry() -> LauncherRegistry {
    let mut reg = LauncherRegistry::new();
    reg.register(Arc::new(ClaudeCliLauncher));
    reg.register(Arc::new(CodexCliLauncher));
    reg.register(Arc::new(vscode_claude()));
    reg.register(Arc::new(vscode_codex()));
    reg
}
