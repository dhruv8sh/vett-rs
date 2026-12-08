//! GitHub API budgets (REST and GraphQL are separate hourly budgets shared by vett and the
//! agents it runs) and the policy that slows background polling as they run low.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// Which GitHub API a budget belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Api {
    Rest,
    Graphql,
}

impl Api {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rest => "rest",
            Self::Graphql => "graphql",
        }
    }
}

/// One API's budget as GitHub last reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub limit: u64,
    pub remaining: u64,
    pub used: u64,
    /// When `remaining` goes back to `limit`.
    pub reset: Timestamp,
}

impl Budget {
    /// What is left of `limit`, capped by vett's own `cap` (`github.max_calls_per_hour`,
    /// 0 for none), as a fraction in `0.0..=1.0`. Before `reset` only; after it the budget
    /// is full again.
    pub fn left_fraction(&self, cap: u64, now: Timestamp) -> f64 {
        if now >= self.reset {
            return 1.0;
        }
        let budget = if cap == 0 {
            self.limit
        } else {
            self.limit.min(cap)
        };
        if budget == 0 {
            return 0.0;
        }
        let spent = self.limit.saturating_sub(self.remaining);
        #[allow(clippy::cast_precision_loss)]
        let left = budget.saturating_sub(spent) as f64 / budget as f64;
        left.clamp(0.0, 1.0)
    }
}

/// Both budgets, as GitHub reported them at `fetched_at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimits {
    pub rest: Budget,
    pub graphql: Budget,
    pub fetched_at: Timestamp,
}

impl RateLimits {
    pub fn budget(&self, api: Api) -> &Budget {
        match api {
            Api::Rest => &self.rest,
            Api::Graphql => &self.graphql,
        }
    }
}

/// The budget settings (`github.*`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BudgetPolicy {
    /// vett's own hourly cap per API; 0 for GitHub's limit alone.
    pub max_calls_per_hour: u64,
    /// Below this fraction of the budget, background polling pauses (the rest is kept for
    /// commands people run).
    pub floor: f64,
}

impl Default for BudgetPolicy {
    fn default() -> Self {
        Self {
            max_calls_per_hour: 0,
            floor: 0.1,
        }
    }
}

/// How much to slow polling when `left` of a budget remains: 1× from half up, 2× below
/// half, 4× below a fifth, and `None` (pause) below `floor`.
pub fn backoff_factor(left: f64, floor: f64) -> Option<u32> {
    if left < floor {
        None
    } else if left < 0.2 {
        Some(4)
    } else if left < 0.5 {
        Some(2)
    } else {
        Some(1)
    }
}

/// How long background polling of `api` waits before its next run: `base` slowed by
/// [`backoff_factor`], or, below the floor, until the budget resets (at least `base`).
/// Unknown limits (`None`) poll at `base`.
pub fn poll_delay(
    base: Duration,
    api: Api,
    limits: Option<&RateLimits>,
    policy: &BudgetPolicy,
    now: Timestamp,
) -> Duration {
    let Some(limits) = limits else {
        return base;
    };
    let budget = limits.budget(api);
    let left = budget.left_fraction(policy.max_calls_per_hour, now);
    if let Some(factor) = backoff_factor(left, policy.floor) {
        return base * factor;
    }
    Duration::try_from(budget.reset.duration_since(now))
        .unwrap_or(Duration::ZERO)
        .max(base)
}

/// Whether `api` is below the floor, so reads should go through the other API.
pub fn is_low(limits: &RateLimits, api: Api, policy: &BudgetPolicy, now: Timestamp) -> bool {
    let budget = limits.budget(api);
    budget.left_fraction(policy.max_calls_per_hour, now) < policy.floor
}

/// The API list reads go through: GraphQL, unless it is below the floor and REST is not.
pub fn read_api(limits: &RateLimits, policy: &BudgetPolicy, now: Timestamp) -> Api {
    if is_low(limits, Api::Graphql, policy, now) && !is_low(limits, Api::Rest, policy, now) {
        Api::Rest
    } else {
        Api::Graphql
    }
}

/// The budget settings: `github.max_calls_per_hour` and `github.floor_pct`.
pub fn policy_from(max_calls_per_hour: i64, floor_pct: i64) -> BudgetPolicy {
    #[allow(clippy::cast_precision_loss)]
    let floor = floor_pct.clamp(0, 100) as f64 / 100.0;
    BudgetPolicy {
        max_calls_per_hour: u64::try_from(max_calls_per_hour).unwrap_or(0),
        floor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    fn budget(remaining: u64) -> Budget {
        Budget {
            limit: 5000,
            remaining,
            used: 5000 - remaining,
            reset: at(3600),
        }
    }

    fn limits(rest: u64, graphql: u64) -> RateLimits {
        RateLimits {
            rest: budget(rest),
            graphql: budget(graphql),
            fetched_at: at(0),
        }
    }

    #[test]
    fn backoff_doubles_then_quadruples_then_pauses() {
        assert_eq!(backoff_factor(1.0, 0.1), Some(1));
        assert_eq!(backoff_factor(0.5, 0.1), Some(1));
        assert_eq!(backoff_factor(0.49, 0.1), Some(2));
        assert_eq!(backoff_factor(0.2, 0.1), Some(2));
        assert_eq!(backoff_factor(0.19, 0.1), Some(4));
        assert_eq!(backoff_factor(0.1, 0.1), Some(4));
        assert_eq!(backoff_factor(0.09, 0.1), None);
    }

    #[test]
    fn poll_delay_follows_the_polled_api() {
        let base = Duration::from_secs(300);
        let policy = BudgetPolicy::default();
        let now = at(600);
        assert_eq!(poll_delay(base, Api::Graphql, None, &policy, now), base);
        let l = limits(5000, 2000);
        assert_eq!(poll_delay(base, Api::Rest, Some(&l), &policy, now), base);
        assert_eq!(
            poll_delay(base, Api::Graphql, Some(&l), &policy, now),
            base * 2
        );
        let l = limits(5000, 600);
        assert_eq!(
            poll_delay(base, Api::Graphql, Some(&l), &policy, now),
            base * 4
        );
    }

    #[test]
    fn below_the_floor_polling_waits_for_the_reset() {
        let base = Duration::from_secs(300);
        let policy = BudgetPolicy::default();
        let l = limits(5000, 0);
        assert_eq!(
            poll_delay(base, Api::Graphql, Some(&l), &policy, at(600)),
            Duration::from_secs(3000)
        );
        // Never sooner than the base interval.
        assert_eq!(
            poll_delay(base, Api::Graphql, Some(&l), &policy, at(3500)),
            base
        );
    }

    #[test]
    fn after_the_reset_the_budget_is_full() {
        let l = limits(5000, 0);
        let policy = BudgetPolicy::default();
        assert!(is_low(&l, Api::Graphql, &policy, at(10)));
        assert!(!is_low(&l, Api::Graphql, &policy, at(3600)));
        assert!(!is_low(&l, Api::Rest, &policy, at(10)));
    }

    #[test]
    fn reads_move_to_rest_only_while_it_has_budget() {
        let policy = BudgetPolicy::default();
        let now = at(10);
        assert_eq!(read_api(&limits(5000, 5000), &policy, now), Api::Graphql);
        assert_eq!(read_api(&limits(5000, 0), &policy, now), Api::Rest);
        assert_eq!(read_api(&limits(0, 0), &policy, now), Api::Graphql);
        assert_eq!(read_api(&limits(5000, 0), &policy, at(3600)), Api::Graphql);
    }

    #[test]
    fn policy_reads_the_settings() {
        let p = policy_from(2000, 25);
        assert_eq!(p.max_calls_per_hour, 2000);
        assert!((p.floor - 0.25).abs() < 1e-9);
        assert_eq!(policy_from(-1, 500).max_calls_per_hour, 0);
        assert!((policy_from(0, 500).floor - 1.0).abs() < 1e-9);
    }

    #[test]
    fn own_cap_shrinks_the_budget() {
        // 1000 of a 5000-point budget spent: 80% left, but only 50% of a 2000 cap.
        let b = budget(4000);
        assert!((b.left_fraction(0, at(0)) - 0.8).abs() < 1e-9);
        assert!((b.left_fraction(2000, at(0)) - 0.5).abs() < 1e-9);
        assert!(b.left_fraction(800, at(0)).abs() < 1e-9);
    }
}
