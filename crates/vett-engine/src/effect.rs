//! What a primitive does to the world. The effect decides dry-run and confirmation rules.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Ordered from harmless to dangerous: `Read < Write < External < Destructive`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Observes state only. Runs the same in dry-run.
    Read,
    /// Changes state that can be changed back (labels, settings, new worktrees).
    Write,
    /// Runs something outside vett (a program, a plugin, an agent).
    External,
    /// Loses work or is visible to others and hard to undo (remove a worktree, merge, post).
    Destructive,
}

impl Effect {
    /// Whether the effect changes anything: such primitives must provide a preview.
    pub const fn mutates(self) -> bool {
        !matches!(self, Effect::Read)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Effect::Read => "read",
            Effect::Write => "write",
            Effect::External => "external",
            Effect::Destructive => "destructive",
        }
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering_is_by_danger() {
        assert!(Effect::Read < Effect::Write);
        assert!(Effect::Write < Effect::External);
        assert!(Effect::External < Effect::Destructive);
    }

    #[test]
    fn only_read_does_not_mutate() {
        assert!(!Effect::Read.mutates());
        assert!(
            Effect::Write.mutates() && Effect::External.mutates() && Effect::Destructive.mutates()
        );
    }

    #[test]
    fn serde_names_match_display() {
        for e in [
            Effect::Read,
            Effect::Write,
            Effect::External,
            Effect::Destructive,
        ] {
            assert_eq!(serde_json::to_value(e).unwrap(), e.as_str());
            assert_eq!(e.to_string(), e.as_str());
        }
    }
}
