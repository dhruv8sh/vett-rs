//! Claude Code permission modes and effort levels, and the flags they become.

use serde::Serialize;

/// The permission mode an interactive session starts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum Mode {
    /// Read-only planning until the user approves a plan.
    #[default]
    #[serde(rename = "plan")]
    Plan,
    /// Claude Code's own default: asks before edits and commands.
    #[serde(rename = "default")]
    Default,
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "dontAsk")]
    DontAsk,
    /// Runs any command without asking (`--dangerously-skip-permissions`).
    #[serde(rename = "bypassPermissions")]
    BypassPermissions,
}

impl Mode {
    pub const ALL: [Mode; 6] = [
        Self::Plan,
        Self::Default,
        Self::AcceptEdits,
        Self::Auto,
        Self::DontAsk,
        Self::BypassPermissions,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::DontAsk => "dontAsk",
            Self::BypassPermissions => "bypassPermissions",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    /// One line for pickers and help.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Plan => "plan first, change nothing until you approve",
            Self::Default => "ask before edits and commands",
            Self::AcceptEdits => "edit files without asking, ask before commands",
            Self::Auto => "let Claude Code decide what needs asking",
            Self::DontAsk => "deny anything not already allowed, never ask",
            Self::BypassPermissions => "run ANY command without asking",
        }
    }

    pub fn is_bypass(self) -> bool {
        self == Self::BypassPermissions
    }

    /// The `claude` flags for this mode. `default` passes none (Claude Code's own default);
    /// bypass is `--dangerously-skip-permissions`.
    pub fn claude_args(self) -> Vec<String> {
        match self {
            Self::Default => Vec::new(),
            Self::BypassPermissions => vec!["--dangerously-skip-permissions".to_string()],
            m => vec!["--permission-mode".to_string(), m.as_str().to_string()],
        }
    }
}

/// `claude --effort` levels.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// `Some(level)` if `s` is a known effort level.
pub fn parse_effort(s: &str) -> Option<&'static str> {
    EFFORTS.into_iter().find(|e| *e == s)
}

/// Which confirmations a launch needs, decided before anything is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confirmations {
    /// Ask "launch?" (skipped by `--yes`).
    pub launch: bool,
    /// Ask the user to type `yes` to bypass permissions.
    pub bypass: bool,
}

/// What the flag that waives the bypass question is called.
pub const BYPASS_FLAG: &str = "--i-understand-bypass";

/// The confirmation rules. On a terminal: `--yes` skips the launch question, and bypass is
/// asked separately (type `yes`) unless [`BYPASS_FLAG`] was given. Without a terminal
/// nothing can be asked: `--yes` is required, and bypass also needs [`BYPASS_FLAG`] (`--yes`
/// alone is not enough).
pub fn confirmations(
    mode: Mode,
    tty: bool,
    yes: bool,
    understand_bypass: bool,
) -> Result<Confirmations, String> {
    let bypass = mode.is_bypass() && !understand_bypass;
    if tty {
        return Ok(Confirmations {
            launch: !yes,
            bypass,
        });
    }
    if bypass {
        return Err(format!(
            "bypassPermissions lets claude run any command without asking; without a terminal to confirm on, pass {BYPASS_FLAG}"
        ));
    }
    if !yes {
        return Err("no terminal to confirm the launch on; pass --yes".to_string());
    }
    Ok(Confirmations {
        launch: false,
        bypass: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_round_trip_and_map_to_claude_flags() {
        for m in Mode::ALL {
            assert_eq!(Mode::parse(m.as_str()), Some(m));
        }
        assert_eq!(Mode::parse("bypass"), None);
        assert_eq!(Mode::Plan.claude_args(), ["--permission-mode", "plan"]);
        assert_eq!(
            Mode::AcceptEdits.claude_args(),
            ["--permission-mode", "acceptEdits"]
        );
        assert_eq!(
            Mode::DontAsk.claude_args(),
            ["--permission-mode", "dontAsk"]
        );
        assert_eq!(Mode::Auto.claude_args(), ["--permission-mode", "auto"]);
        assert_eq!(Mode::Default.claude_args(), Vec::<String>::new());
        assert_eq!(
            Mode::BypassPermissions.claude_args(),
            ["--dangerously-skip-permissions"]
        );
    }

    #[test]
    fn efforts() {
        assert_eq!(parse_effort("xhigh"), Some("xhigh"));
        assert_eq!(parse_effort("huge"), None);
    }

    #[test]
    fn confirmation_rules() {
        let c = |m, tty, yes, u| confirmations(m, tty, yes, u);
        assert_eq!(
            c(Mode::Plan, true, false, false),
            Ok(Confirmations {
                launch: true,
                bypass: false
            })
        );
        assert_eq!(
            c(Mode::Plan, true, true, false),
            Ok(Confirmations {
                launch: false,
                bypass: false
            })
        );
        // --yes never waives the bypass question on a terminal.
        assert_eq!(
            c(Mode::BypassPermissions, true, true, false),
            Ok(Confirmations {
                launch: false,
                bypass: true
            })
        );
        assert_eq!(
            c(Mode::BypassPermissions, true, true, true),
            Ok(Confirmations {
                launch: false,
                bypass: false
            })
        );
        // No terminal: --yes is needed, and is not enough for bypass.
        assert!(
            c(Mode::Plan, false, false, false)
                .unwrap_err()
                .contains("--yes")
        );
        assert!(c(Mode::Plan, false, true, false).is_ok());
        let err = c(Mode::BypassPermissions, false, true, false).unwrap_err();
        assert!(err.contains(BYPASS_FLAG), "{err}");
        assert!(c(Mode::BypassPermissions, false, true, true).is_ok());
        assert!(c(Mode::BypassPermissions, false, false, true).is_err());
    }
}
