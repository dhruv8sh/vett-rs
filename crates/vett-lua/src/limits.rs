//! Budgets every package runs under. Exceeding one is a typed error, never a hang.

use std::time::Duration;

/// Per-VM and per-call budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Bytes a package's VM may allocate in total (Luau heap).
    pub memory: usize,
    /// Interrupt checkpoints (loop back-edges and calls) a single call may pass before it
    /// fails with `Budget`. Roughly one per loop iteration or function call.
    pub instructions: u64,
    /// Wall-clock time a call (including everything it awaits) may take.
    pub timeout: Duration,
}

impl Limits {
    /// 64 MiB, 20 million checkpoints, 30 seconds.
    pub const DEFAULT: Limits = Limits {
        memory: 64 * 1024 * 1024,
        instructions: 20_000_000,
        timeout: Duration::from_secs(30),
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_bounded() {
        let l = Limits::default();
        assert_eq!(l, Limits::DEFAULT);
        assert_eq!(l.memory, 64 << 20);
        assert!(l.instructions > 0);
        assert_eq!(l.timeout, Duration::from_secs(30));
    }
}
