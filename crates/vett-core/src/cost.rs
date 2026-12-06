//! What agent calls cost: the usage an agent reports, one recorded entry per call, totals by
//! project, action, day or model, the local-day boundaries, and the daily cap levels. Pure;
//! storage is the `CostStore` port, [`crate::services::costs`] puts it together.
//!
//! Amounts are whole micro-dollars (`1_000_000` = $1), so sums are exact.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::ids::ProjectId;
use crate::settings::AgentClass;

/// The setting that caps a day's agent cost (`""`: no cap).
pub const CAP_KEY: &str = "cost.daily_cap_usd";
/// The share of the cap that warns.
pub const WARN_PERCENT: u64 = 80;
/// Said wherever totals are shown: launched sessions report no cost to vett.
pub const UNTRACKED_NOTE: &str = "interactive sessions launched in a terminal (vett task launch) are not tracked: their cost is not reported to vett";

/// What one agent call used, as the agent reported it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUsage {
    /// The model that did (most of) the work.
    pub model: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub cost_micros: u64,
}

/// A result with the usage of the agent call that produced it (`None`: not reported).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metered<T> {
    pub value: T,
    pub usage: Option<AgentUsage>,
}

impl<T> Metered<T> {
    pub fn new(value: T, usage: Option<AgentUsage>) -> Self {
        Self { value, usage }
    }

    /// `value` without usage.
    pub fn unmetered(value: T) -> Self {
        Self { value, usage: None }
    }
}

/// Where a running review's agent leaves its usage once it has ended.
pub type UsageSlot = Arc<Mutex<Option<AgentUsage>>>;

/// A fresh, empty slot.
pub fn usage_slot() -> UsageSlot {
    Arc::new(Mutex::new(None))
}

/// One recorded agent call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostEntry {
    pub ts: Timestamp,
    pub project: Option<ProjectId>,
    pub action: AgentClass,
    /// What it was for: a review run id, a task slug, `owner/repo#N`, ...
    pub reference: String,
    pub usage: AgentUsage,
}

/// Dollars to micro-dollars (negative and non-finite amounts are 0).
pub fn micros(usd: f64) -> u64 {
    if usd.is_finite() && usd > 0.0 {
        // Rounded; amounts are far below u64::MAX micro-dollars.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let m = (usd * 1_000_000.0).round() as u64;
        m
    } else {
        0
    }
}

/// Micro-dollars to dollars.
#[allow(clippy::cast_precision_loss)]
pub fn usd(micros: u64) -> f64 {
    micros as f64 / 1_000_000.0
}

/// `12.34` (two decimals; four below a cent, so small calls do not show as 0.00).
pub fn fmt_usd(micros: u64) -> String {
    if micros > 0 && micros < 10_000 {
        format!("{:.4}", usd(micros))
    } else {
        format!("{:.2}", usd(micros))
    }
}

/// How totals are grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostGroup {
    Project,
    Action,
    Day,
    Model,
}

impl CostGroup {
    pub const ALL: [CostGroup; 4] = [Self::Project, Self::Action, Self::Day, Self::Model];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Action => "action",
            Self::Day => "day",
            Self::Model => "model",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.as_str() == s)
    }
}

/// A total: of one group, or of everything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostRow {
    pub key: String,
    pub calls: u64,
    pub cost_micros: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl CostRow {
    fn add(&mut self, u: &AgentUsage) {
        self.calls += 1;
        self.cost_micros += u.cost_micros;
        self.input_tokens += u.input_tokens.unwrap_or(0);
        self.output_tokens += u.output_tokens.unwrap_or(0);
        self.cache_read_tokens += u.cache_read_tokens.unwrap_or(0);
        self.cache_write_tokens += u.cache_write_tokens.unwrap_or(0);
    }
}

/// The local date (`2026-11-28`) of `ts` in `tz`.
pub fn local_day(ts: Timestamp, tz: &TimeZone) -> String {
    ts.to_zoned_datetime(tz.clone()).date().to_string()
}

/// The start of the local day (midnight in `tz`) that `now` is in.
pub fn day_start(now: Timestamp, tz: &TimeZone) -> Timestamp {
    now.to_zoned_datetime(tz.clone())
        .start_of_day()
        .map_or(now, |z| z.timestamp())
}

/// The start of the local day `days` days before the one `now` is in.
pub fn days_back(now: Timestamp, tz: &TimeZone, days: i64) -> Timestamp {
    let today = now.to_zoned_datetime(tz.clone());
    today
        .date()
        .checked_sub(jiff::Span::new().days(days))
        .ok()
        .and_then(|d| d.to_zoned_datetime(tz.clone()).ok())
        .map_or_else(|| day_start(now, tz), |z| z.timestamp())
}

/// `--since`: `today` (local midnight), `24h`/`90m`/`7d`/`2w` back from `now`, or a date
/// (`2026-11-01`, from its local midnight).
pub fn parse_since(text: &str, now: Timestamp, tz: &TimeZone) -> Result<Timestamp, String> {
    let t = text.trim();
    if t.is_empty() || t == "today" {
        return Ok(day_start(now, tz));
    }
    if let Ok(date) = t.parse::<jiff::civil::Date>() {
        return date
            .to_zoned_datetime(tz.clone())
            .map(|z| z.timestamp())
            .map_err(|e| format!("`{t}`: {e}"));
    }
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: i64 = num
        .parse()
        .map_err(|_| format!("`{t}` is not today, a duration like 24h, 7d or 30d, or a date"))?;
    let secs = match unit {
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 604_800,
        _ => {
            return Err(format!(
                "`{t}` is not today, a duration like 24h, 7d or 30d, or a date"
            ));
        }
    };
    now.checked_sub(SignedDuration::from_secs(n.saturating_mul(secs)))
        .map_err(|e| format!("`{t}`: {e}"))
}

/// `entries` totalled by `by` (largest cost first; days oldest first), and the grand total.
/// `name` gives a project's name (entries without a project are `-`).
pub fn aggregate(
    entries: &[CostEntry],
    by: CostGroup,
    tz: &TimeZone,
    name: impl Fn(ProjectId) -> String,
) -> (Vec<CostRow>, CostRow) {
    let mut groups: BTreeMap<String, CostRow> = BTreeMap::new();
    let mut total = CostRow {
        key: "total".to_string(),
        ..CostRow::default()
    };
    for e in entries {
        let key = match by {
            CostGroup::Project => e.project.map_or_else(|| "-".to_string(), &name),
            CostGroup::Action => e.action.as_str().to_string(),
            CostGroup::Day => local_day(e.ts, tz),
            CostGroup::Model => e.usage.model.clone().unwrap_or_else(|| "-".to_string()),
        };
        let row = groups.entry(key.clone()).or_insert_with(|| CostRow {
            key,
            ..CostRow::default()
        });
        row.add(&e.usage);
        total.add(&e.usage);
    }
    let mut rows: Vec<CostRow> = groups.into_values().collect();
    if by != CostGroup::Day {
        rows.sort_by(|a, b| b.cost_micros.cmp(&a.cost_micros).then(a.key.cmp(&b.key)));
    }
    (rows, total)
}

/// Each of the `days` local days up to today (oldest first) with its total.
pub fn daily(
    entries: &[CostEntry],
    now: Timestamp,
    tz: &TimeZone,
    days: i64,
) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = (0..days)
        .rev()
        .map(|back| (local_day(days_back(now, tz, back), tz), 0))
        .collect();
    for e in entries {
        let day = local_day(e.ts, tz);
        if let Some(slot) = out.iter_mut().find(|(d, _)| *d == day) {
            slot.1 += e.usage.cost_micros;
        }
    }
    out
}

/// How far today's spending is toward the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapLevel {
    Under,
    /// At least [`WARN_PERCENT`] of the cap.
    Warn,
    Reached,
}

impl CapLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Under => "under",
            Self::Warn => "warn",
            Self::Reached => "reached",
        }
    }
}

/// The level of `spent` against `cap` (no cap: always under).
pub fn cap_level(spent: u64, cap: Option<u64>) -> CapLevel {
    match cap {
        Some(cap) if spent >= cap => CapLevel::Reached,
        Some(cap) if spent.saturating_mul(100) >= cap.saturating_mul(WARN_PERCENT) => {
            CapLevel::Warn
        }
        _ => CapLevel::Under,
    }
}

/// Why a new background agent call is refused.
pub fn cap_message(cap: u64, spent: u64) -> String {
    format!(
        "daily cost cap ${} reached (spent ${}); raise cost.daily_cap_usd or wait until midnight",
        fmt_usd(cap),
        fmt_usd(spent)
    )
}

/// The hint that comes with [`cap_message`].
pub const CAP_HINT: &str =
    "pass --force-over-cap (CLI) or confirm in the TUI to run this one call anyway";
