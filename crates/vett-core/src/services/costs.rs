//! Agent cost: records every metered agent call, totals them, and enforces
//! `cost.daily_cap_usd` (see [`crate::cost`]).
//!
//! The cap resolves like any setting (project, then global). A cap set for a project is
//! compared with that project's spending today; a global cap with everyone's. A "day" is the
//! local day: it starts at midnight in the daemon's time zone. At 80% and at 100% a
//! `cost.cap` event is emitted, once per day each (remembered in the `StateStore`). Past the
//! cap new background agent calls are refused unless forced; running ones finish.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use crate::base::{BaseContext, BaseSuggestion};
use crate::cost::{
    self, AgentUsage, CAP_HINT, CAP_KEY, CapLevel, CostEntry, CostGroup, CostRow, Metered,
};
use crate::error::{CoreError, CoreResult, PortError};
use crate::event::{EventKind, NewEvent};
use crate::ids::ProjectId;
use crate::ports::{BaseAdvisor, Clock, CostStore, DraftWriter, StateStore, Store};
use crate::services::events::EventLog;
use crate::services::settings::SettingsService;
use crate::settings::{AgentClass, AgentProfile, Source};

/// Where today's spending stands against the cap that applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapStatus {
    pub cap_micros: Option<u64>,
    pub spent_micros: u64,
    pub level: CapLevel,
    /// The cap is the project's own (and `spent` is that project's).
    pub project_cap: bool,
}

/// Totals of entries since a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostReport {
    pub since: Timestamp,
    pub by: CostGroup,
    pub rows: Vec<CostRow>,
    pub total: CostRow,
}

/// Today and the last 7 local days, by action, and each day's total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostSummary {
    pub today: Vec<CostRow>,
    pub today_total: CostRow,
    pub week: Vec<CostRow>,
    pub week_total: CostRow,
    /// The last 7 local days, oldest first.
    pub daily: Vec<(String, u64)>,
    pub cap: CapStatus,
}

pub struct CostService {
    costs: Arc<dyn CostStore>,
    projects: Arc<dyn Store>,
    state: Arc<dyn StateStore>,
    settings: Arc<SettingsService>,
    clock: Arc<dyn Clock>,
    events: Arc<EventLog>,
    tz: TimeZone,
}

impl CostService {
    pub fn new(
        costs: Arc<dyn CostStore>,
        projects: Arc<dyn Store>,
        state: Arc<dyn StateStore>,
        settings: Arc<SettingsService>,
        clock: Arc<dyn Clock>,
        events: Arc<EventLog>,
        tz: TimeZone,
    ) -> Self {
        Self {
            costs,
            projects,
            state,
            settings,
            clock,
            events,
            tz,
        }
    }

    pub fn tz(&self) -> &TimeZone {
        &self.tz
    }

    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// The cap for `project` (global when `None`), and whether it is the project's own.
    async fn cap(&self, project: Option<ProjectId>) -> CoreResult<(Option<u64>, bool)> {
        let r = self.settings.value(project, CAP_KEY).await?;
        let cap = r.value.as_f64().map(cost::micros);
        Ok((cap, r.source == Source::Project))
    }

    /// What was spent today: by `project`, or by everyone.
    pub async fn spent_today(&self, project: Option<ProjectId>) -> CoreResult<u64> {
        let since = cost::day_start(self.clock.now(), &self.tz);
        Ok(self
            .costs
            .list_costs(since, project)
            .await?
            .iter()
            .map(|e| e.usage.cost_micros)
            .sum())
    }

    /// Today's spending against the cap that applies to `project`.
    pub async fn status(&self, project: Option<ProjectId>) -> CoreResult<CapStatus> {
        let (cap, project_cap) = self.cap(project).await?;
        let spent = self
            .spent_today(if project_cap { project } else { None })
            .await?;
        Ok(CapStatus {
            cap_micros: cap,
            spent_micros: spent,
            level: cost::cap_level(spent, cap),
            project_cap,
        })
    }

    /// `Refused` when the cap that applies to `project` is reached, unless `force`.
    pub async fn gate(&self, project: Option<ProjectId>, force: bool) -> CoreResult<()> {
        if force {
            return Ok(());
        }
        let status = self.status(project).await?;
        match (status.level, status.cap_micros) {
            (CapLevel::Reached, Some(cap)) => Err(CoreError::Refused {
                message: cost::cap_message(cap, status.spent_micros),
                hint: Some(CAP_HINT.to_string()),
            }),
            _ => Ok(()),
        }
    }

    /// Records one agent call, then emits `cost.cap` if it crossed 80% or 100% of the cap
    /// for the first time today.
    pub async fn record(
        &self,
        project: Option<ProjectId>,
        action: AgentClass,
        reference: &str,
        usage: &AgentUsage,
    ) -> CoreResult<()> {
        let entry = CostEntry {
            ts: self.clock.now(),
            project,
            action,
            reference: reference.to_string(),
            usage: usage.clone(),
        };
        self.costs.insert_cost(&entry).await?;
        self.check_cap(project).await
    }

    async fn check_cap(&self, project: Option<ProjectId>) -> CoreResult<()> {
        let status = self.status(project).await?;
        let Some(cap) = status.cap_micros else {
            return Ok(());
        };
        if status.level == CapLevel::Under {
            return Ok(());
        }
        let scope = match (status.project_cap, project) {
            (true, Some(id)) => id.to_string(),
            _ => "global".to_string(),
        };
        let key = format!("cost.cap_notified.{scope}.{}", status.level.as_str());
        let today = cost::local_day(self.clock.now(), &self.tz);
        if self
            .state
            .get_state(&key)
            .await?
            .as_ref()
            .and_then(Value::as_str)
            == Some(&today)
        {
            return Ok(());
        }
        self.state
            .put_state(&key, Some(&Value::from(today)))
            .await?;
        let scope_name = match (status.project_cap, project) {
            (true, Some(id)) => self
                .projects
                .get_project(id)
                .await?
                .map_or_else(|| id.to_string(), |p| p.name),
            _ => "all projects".to_string(),
        };
        self.events
            .emit(NewEvent {
                kind: EventKind::CostCap,
                project: if status.project_cap { project } else { None },
                payload: json!({
                    "level": status.level.as_str(),
                    "cap": cost::fmt_usd(cap),
                    "spent": cost::fmt_usd(status.spent_micros),
                    "cap_usd": cost::usd(cap),
                    "spent_usd": cost::usd(status.spent_micros),
                    "scope": scope_name,
                }),
            })
            .await?;
        Ok(())
    }

    /// Records `usage` when there is one; a failure to record never fails the call.
    pub async fn record_quietly(
        &self,
        project: Option<ProjectId>,
        action: AgentClass,
        reference: &str,
        usage: Option<&AgentUsage>,
    ) {
        if let Some(usage) = usage {
            let _ = self.record(project, action, reference, usage).await;
        }
    }

    async fn names(&self) -> CoreResult<HashMap<ProjectId, String>> {
        Ok(self
            .projects
            .list_projects()
            .await?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect())
    }

    /// Entries since `since` (of `projects`, when any), totalled by `by`.
    pub async fn report(
        &self,
        since: Timestamp,
        projects: &[ProjectId],
        by: CostGroup,
    ) -> CoreResult<CostReport> {
        let entries = self.entries(since, projects).await?;
        let names = self.names().await?;
        let (rows, total) = cost::aggregate(&entries, by, &self.tz, |id| {
            names.get(&id).cloned().unwrap_or_else(|| id.to_string())
        });
        Ok(CostReport {
            since,
            by,
            rows,
            total,
        })
    }

    /// Today and the last 7 days by action, each day's total, and the cap (of the one
    /// project given, else the global one), of `projects` (every project when empty).
    pub async fn summary(&self, projects: &[ProjectId]) -> CoreResult<CostSummary> {
        let now = self.clock.now();
        let today_start = cost::day_start(now, &self.tz);
        let week_start = cost::days_back(now, &self.tz, 6);
        let entries = self.entries(week_start, projects).await?;
        let today: Vec<CostEntry> = entries
            .iter()
            .filter(|e| e.ts >= today_start)
            .cloned()
            .collect();
        let no_name = |id: ProjectId| id.to_string();
        let (today_rows, today_total) =
            cost::aggregate(&today, CostGroup::Action, &self.tz, no_name);
        let (week, week_total) = cost::aggregate(&entries, CostGroup::Action, &self.tz, no_name);
        Ok(CostSummary {
            today: today_rows,
            today_total,
            week,
            week_total,
            daily: cost::daily(&entries, now, &self.tz, 7),
            cap: self.status(only(projects)).await?,
        })
    }

    /// Entries since `since` of `projects` (every project when empty).
    async fn entries(
        &self,
        since: Timestamp,
        projects: &[ProjectId],
    ) -> CoreResult<Vec<CostEntry>> {
        let mut entries = self.costs.list_costs(since, only(projects)).await?;
        if projects.len() > 1 {
            entries.retain(|e| e.project.is_some_and(|p| projects.contains(&p)));
        }
        Ok(entries)
    }

    /// `parse_since` against this service's clock and time zone.
    pub fn since(&self, text: &str) -> CoreResult<Timestamp> {
        cost::parse_since(text, self.clock.now(), &self.tz).map_err(|message| CoreError::Invalid {
            message,
            hint: Some("e.g. --since today, 24h, 7d, 30d or 2026-11-01".to_string()),
        })
    }
}

/// The one project of a filter, if it names exactly one.
pub fn only(projects: &[ProjectId]) -> Option<ProjectId> {
    match projects {
        [one] => Some(*one),
        _ => None,
    }
}

/// A `BaseAdvisor` that records what each call cost.
pub struct MeteredAdvisor {
    pub inner: Arc<dyn BaseAdvisor>,
    pub costs: Arc<CostService>,
    pub project: Option<ProjectId>,
    pub reference: String,
}

#[async_trait]
impl BaseAdvisor for MeteredAdvisor {
    async fn suggest_base(
        &self,
        ctx: &BaseContext,
        profile: &AgentProfile,
    ) -> Result<Metered<BaseSuggestion>, PortError> {
        let out = self.inner.suggest_base(ctx, profile).await?;
        self.costs
            .record_quietly(
                self.project,
                AgentClass::Helper,
                &self.reference,
                out.usage.as_ref(),
            )
            .await;
        Ok(out)
    }
}

/// A `DraftWriter` that records what each call cost.
pub struct MeteredWriter {
    pub inner: Arc<dyn DraftWriter>,
    pub costs: Arc<CostService>,
    pub project: Option<ProjectId>,
    pub reference: String,
}

#[async_trait]
impl DraftWriter for MeteredWriter {
    async fn write_draft(
        &self,
        request: &crate::authoring::DraftRequest,
        guidance: &[crate::review::ReviewGuide],
        profile: &AgentProfile,
    ) -> Result<Metered<crate::authoring::Draft>, PortError> {
        let out = self.inner.write_draft(request, guidance, profile).await?;
        self.costs
            .record_quietly(
                self.project,
                AgentClass::PrIssue,
                &self.reference,
                out.usage.as_ref(),
            )
            .await;
        Ok(out)
    }
}
