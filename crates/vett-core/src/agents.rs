//! Every coding agent vett knows, in one table. Settings, command-line options, the
//! dependency checks, the config file's `agents` section and the detection of running
//! sessions all read it, so an agent is added here once; `docs/agents.md` has the steps.

use crate::agent_adapter::AgentCapabilities;

/// The agent that runs what no setting says otherwise.
pub const DEFAULT: &str = "claude";

/// One coding agent.
#[derive(Debug)]
pub struct AgentInfo {
    /// Its name in settings, options and `agents` in config.ron, and its program on `PATH`.
    pub name: &'static str,
    /// What people call it.
    pub title: &'static str,
    /// Where to get it.
    pub install_url: &'static str,
    /// What vett can use it for: what its adapter and launcher support. Nothing: vett only
    /// recognises its sessions.
    pub capabilities: AgentCapabilities,
    pub process: ProcessSignature,
}

/// How the processes of an agent's CLI are recognised.
#[derive(Debug)]
pub struct ProcessSignature {
    /// The launcher name when a VS Code extension spawned it; `None`: the agent's name.
    pub vscode_launcher: Option<&'static str>,
    /// Process names of the native binary.
    pub names: &'static [&'static str],
    /// Interpreters the CLI may run under (`node`, `python3`, ...).
    pub interpreters: &'static [&'static str],
    /// Under an interpreter: an argument whose file name is one of these...
    pub scripts: &'static [&'static str],
    /// ...or that ends with one of these.
    pub script_suffixes: &'static [&'static str],
}

const NOTHING: AgentCapabilities = AgentCapabilities {
    review: false,
    draft: false,
    advise: false,
    cost: false,
    interactive: false,
};

/// The agents, in the order they are listed and recognised.
pub const CATALOG: &[AgentInfo] = &[
    AgentInfo {
        name: "claude",
        title: "Claude Code",
        install_url: "https://claude.com/claude-code",
        capabilities: AgentCapabilities {
            review: true,
            draft: true,
            advise: true,
            cost: true,
            interactive: true,
        },
        process: ProcessSignature {
            vscode_launcher: Some("vscode-claude"),
            names: &["claude"],
            interpreters: &["node"],
            scripts: &["claude"],
            script_suffixes: &["claude-code/cli.js"],
        },
    },
    AgentInfo {
        name: "codex",
        title: "the Codex CLI",
        install_url: "https://github.com/openai/codex",
        capabilities: AgentCapabilities {
            draft: true,
            interactive: true,
            ..NOTHING
        },
        process: ProcessSignature {
            vscode_launcher: Some("vscode-codex"),
            names: &["codex", "codex-app-server"],
            interpreters: &["node"],
            scripts: &["codex"],
            script_suffixes: &["codex/bin/codex.js"],
        },
    },
    AgentInfo {
        name: "gemini",
        title: "the Gemini CLI",
        install_url: "https://github.com/google-gemini/gemini-cli",
        capabilities: NOTHING,
        process: ProcessSignature {
            vscode_launcher: None,
            names: &["gemini"],
            interpreters: &["node"],
            scripts: &["gemini"],
            script_suffixes: &["@google/gemini-cli/dist/index.js"],
        },
    },
    AgentInfo {
        name: "opencode",
        title: "opencode",
        install_url: "https://opencode.ai",
        capabilities: NOTHING,
        process: ProcessSignature {
            vscode_launcher: None,
            names: &["opencode"],
            interpreters: &["node", "bun"],
            scripts: &["opencode"],
            script_suffixes: &[],
        },
    },
    AgentInfo {
        name: "aider",
        title: "aider",
        install_url: "https://aider.chat",
        capabilities: NOTHING,
        process: ProcessSignature {
            vscode_launcher: None,
            names: &["aider"],
            interpreters: &["python", "python3"],
            scripts: &["aider"],
            script_suffixes: &[],
        },
    },
];

/// The agent called `name`.
pub fn find(name: &str) -> Option<&'static AgentInfo> {
    CATALOG.iter().find(|a| a.name == name)
}

/// The agents vett can run for something, not only recognise.
pub fn usable() -> impl Iterator<Item = &'static AgentInfo> {
    CATALOG.iter().filter(|a| a.capabilities.any())
}

/// A kind of work agents are chosen for, to list the ones that can do it.
#[derive(Clone, Copy)]
enum Work {
    Review,
    Draft,
    Advise,
    Interactive,
    /// All of them.
    Any,
}

const fn can(c: AgentCapabilities, work: Work) -> bool {
    match work {
        Work::Review => c.review,
        Work::Draft => c.draft,
        Work::Advise => c.advise,
        Work::Interactive => c.interactive,
        Work::Any => c.review && c.draft && c.advise && c.interactive,
    }
}

const fn count(work: Work) -> usize {
    let (mut i, mut n) = (0, 0);
    while i < CATALOG.len() {
        if can(CATALOG[i].capabilities, work) {
            n += 1;
        }
        i += 1;
    }
    n
}

const fn names<const N: usize>(work: Work) -> [&'static str; N] {
    let mut out = [""; N];
    let (mut i, mut n) = (0, 0);
    while i < CATALOG.len() {
        if can(CATALOG[i].capabilities, work) {
            out[n] = CATALOG[i].name;
            n += 1;
        }
        i += 1;
    }
    out
}

/// Can review pull requests.
pub const REVIEWERS: &[&str] = &names::<{ count(Work::Review) }>(Work::Review);
/// Can write pull request, issue and release texts.
pub const WRITERS: &[&str] = &names::<{ count(Work::Draft) }>(Work::Draft);
/// Can suggest a task's base branch and name.
pub const ADVISORS: &[&str] = &names::<{ count(Work::Advise) }>(Work::Advise);
/// Can be opened in a worktree.
pub const INTERACTIVE: &[&str] = &names::<{ count(Work::Interactive) }>(Work::Interactive);
/// Can do everything vett asks of an agent.
pub const COMPLETE: &[&str] = &names::<{ count(Work::Any) }>(Work::Any);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_is_consistent() {
        for (i, a) in CATALOG.iter().enumerate() {
            assert!(CATALOG[..i].iter().all(|b| b.name != a.name), "{}", a.name);
            assert!(!a.process.names.is_empty() && a.install_url.starts_with("https://"));
        }
        assert!(COMPLETE.contains(&DEFAULT));
        assert_eq!(WRITERS, ["claude", "codex"]);
        assert_eq!((REVIEWERS, ADVISORS), (&["claude"][..], &["claude"][..]));
        assert_eq!(INTERACTIVE, usable().map(|a| a.name).collect::<Vec<_>>());
        assert!(find("gemini").is_some() && find("nope").is_none());
    }
}
