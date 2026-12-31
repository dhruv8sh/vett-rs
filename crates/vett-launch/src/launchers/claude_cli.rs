//! Claude Code's command line.

use super::terminal_agent::{AgentArgs, TerminalAgent};
use crate::launcher::{LaunchInput, LauncherCapabilities};

pub const CLAUDE: TerminalAgent = TerminalAgent {
    agent: "claude",
    description: "Claude Code CLI in a new terminal window",
    install: "install Claude Code",
    capabilities: LauncherCapabilities::TERMINAL,
    args,
};

/// `[mode flags] [--effort E] [--model M] [--add-dir D]... [--append-system-prompt NOTE]
/// [--prefill PROMPT]`: an interactive session (never `-p`) with the prompt in its input, not
/// sent. `claude --help` does not list `--prefill`.
fn args(input: &LaunchInput) -> AgentArgs {
    let mut a = AgentArgs::default();
    a.args
        .extend(input.mode.claude_args().into_iter().map(Into::into));
    a.option("--effort", input.effort.as_ref());
    a.option("--model", input.model.as_ref());
    a.dirs("--add-dir", input);
    a.option("--append-system-prompt", input.note.as_ref());
    let prompt = Some(input.full_prompt()).filter(|p| !p.is_empty());
    a.option("--prefill", prompt.as_ref());
    a
}
