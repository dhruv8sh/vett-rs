//! Cost totals (by each dimension, local days) and the daily cap: under, the 80% warning
//! (notified once a day), reached (refused unless forced).

use std::sync::Arc;

use jiff::tz::TimeZone;
use serde_json::json;
use vett_core::cost::{self, AgentUsage, CapLevel, CostEntry, CostGroup};
use vett_core::error::CoreError;
use vett_core::event::EventKind;
use vett_core::ids::ProjectId;
use vett_core::ports::Store;
use vett_core::services::costs::CostService;
use vett_core::services::events::EventLog;
use vett_core::services::settings::SettingsService;
use vett_core::settings::{AgentClass, Scope};
use vett_testkit::builders::project;
use vett_testkit::fakes::{FakeSelectionFiles, FixedClock, MemStore, RecordingPublisher};

fn usage(model: &str, micros: u64) -> AgentUsage {
    AgentUsage {
        model: Some(model.into()),
        input_tokens: Some(100),
        output_tokens: Some(10),
        cache_read_tokens: None,
        cache_write_tokens: Some(1),
        cost_micros: micros,
    }
}

fn entry(ts: &str, project: Option<ProjectId>, action: AgentClass, u: AgentUsage) -> CostEntry {
    CostEntry {
        ts: ts.parse().unwrap(),
        project,
        action,
        reference: "r".into(),
        usage: u,
    }
}

fn pid(n: u128) -> ProjectId {
    project(n, "x", "/x", "o/x").id
}

#[test]
fn totals_group_by_each_dimension() {
    let tz = TimeZone::fixed(jiff::tz::offset(-5));
    let (a, b) = (pid(1), pid(2));
    let entries = vec![
        // 2026-11-27 local (03:00Z is 22:00 the day before at -5).
        entry(
            "2026-11-28T03:00:00Z",
            Some(a),
            AgentClass::Review,
            usage("opus", 1_000_000),
        ),
        entry(
            "2026-11-28T15:00:00Z",
            Some(b),
            AgentClass::Helper,
            usage("haiku", 20_000),
        ),
        entry(
            "2026-11-28T16:00:00Z",
            Some(a),
            AgentClass::Review,
            usage("opus", 500_000),
        ),
        entry(
            "2026-11-28T17:00:00Z",
            None,
            AgentClass::PrIssue,
            usage("sonnet", 300_000),
        ),
    ];
    let name = |id: ProjectId| {
        if id == a {
            "widget".into()
        } else {
            "gadget".into()
        }
    };
    let keys = |by| {
        let (rows, total) = cost::aggregate(&entries, by, &tz, name);
        assert_eq!(total.cost_micros, 1_820_000);
        assert_eq!(total.calls, 4);
        assert_eq!(total.input_tokens, 400);
        rows.iter()
            .map(|r| (r.key.clone(), r.cost_micros))
            .collect::<Vec<_>>()
    };
    let s = |k: &str, m: u64| (k.to_string(), m);
    assert_eq!(
        keys(CostGroup::Project),
        [s("widget", 1_500_000), s("-", 300_000), s("gadget", 20_000)]
    );
    assert_eq!(
        keys(CostGroup::Action),
        [
            s("review", 1_500_000),
            s("pr_issue", 300_000),
            s("helper", 20_000)
        ]
    );
    assert_eq!(
        keys(CostGroup::Day),
        [s("2026-11-27", 1_000_000), s("2026-11-28", 820_000)]
    );
    assert_eq!(
        keys(CostGroup::Model),
        [
            s("opus", 1_500_000),
            s("sonnet", 300_000),
            s("haiku", 20_000)
        ]
    );
    let daily = cost::daily(&entries, "2026-11-28T20:00:00Z".parse().unwrap(), &tz, 3);
    assert_eq!(
        daily,
        [
            s("2026-11-26", 0),
            s("2026-11-27", 1_000_000),
            s("2026-11-28", 820_000)
        ]
    );
}

#[test]
fn since_is_today_a_duration_or_a_local_date() {
    let tz = TimeZone::fixed(jiff::tz::offset(2));
    let now = "2026-11-28T10:30:00Z".parse().unwrap();
    let at = |s: &str| cost::parse_since(s, now, &tz).unwrap().to_string();
    assert_eq!(at("today"), "2026-11-27T22:00:00Z");
    assert_eq!(at("24h"), "2026-11-27T10:30:00Z");
    assert_eq!(at("7d"), "2026-11-21T10:30:00Z");
    assert_eq!(at("2026-11-01"), "2026-10-31T22:00:00Z");
    assert!(cost::parse_since("soon", now, &tz).is_err());
    assert!(cost::parse_since("5y", now, &tz).is_err());
}

#[test]
fn cap_levels_and_the_refusal_text() {
    assert_eq!(cost::cap_level(10, None), CapLevel::Under);
    assert_eq!(cost::cap_level(799, Some(1000)), CapLevel::Under);
    assert_eq!(cost::cap_level(800, Some(1000)), CapLevel::Warn);
    assert_eq!(cost::cap_level(1000, Some(1000)), CapLevel::Reached);
    assert_eq!(
        cost::cap_message(5_000_000, 5_120_000),
        "daily cost cap $5.00 reached (spent $5.12); raise cost.daily_cap_usd or wait until midnight"
    );
}

struct H {
    costs: CostService,
    settings: Arc<SettingsService>,
    publisher: Arc<RecordingPublisher>,
    clock: Arc<FixedClock>,
    widget: ProjectId,
    gadget: ProjectId,
}

async fn harness() -> H {
    let store = Arc::new(MemStore::default());
    let widget = project(1, "widget", "/w", "acme/widget");
    let gadget = project(2, "gadget", "/g", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();
    let clock = Arc::new(FixedClock::at("2026-11-28T12:00:00Z"));
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let settings = Arc::new(SettingsService::new(
        store.clone(),
        Arc::new(FakeSelectionFiles::default()),
    ));
    let costs = CostService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        settings.clone(),
        clock.clone(),
        events,
        TimeZone::UTC,
    );
    H {
        costs,
        settings,
        publisher,
        clock,
        widget: widget.id,
        gadget: gadget.id,
    }
}

impl H {
    async fn spend(&self, project: ProjectId, micros: u64) {
        self.costs
            .record(
                Some(project),
                AgentClass::Review,
                "run",
                &usage("opus", micros),
            )
            .await
            .unwrap();
    }

    fn caps(&self) -> Vec<String> {
        self.publisher
            .events()
            .iter()
            .filter(|e| e.kind == EventKind::CostCap)
            .map(|e| e.payload["level"].as_str().unwrap().to_string())
            .collect()
    }
}

#[tokio::test]
async fn no_cap_never_refuses_or_warns() {
    let h = harness().await;
    h.spend(h.widget, 900_000_000).await;
    h.costs.gate(Some(h.widget), false).await.unwrap();
    assert_eq!(h.caps(), Vec::<String>::new());
}

#[tokio::test]
async fn the_global_cap_warns_once_at_80_percent_then_refuses_unless_forced() {
    let h = harness().await;
    h.settings
        .set(Scope::Global, cost::CAP_KEY, json!(10.0))
        .await
        .unwrap();
    h.spend(h.widget, 5_000_000).await;
    h.costs.gate(Some(h.widget), false).await.unwrap();
    assert_eq!(h.caps(), Vec::<String>::new(), "under");
    // Everyone's spending counts toward the global cap.
    h.spend(h.gadget, 3_000_000).await;
    h.spend(h.widget, 500_000).await;
    assert_eq!(h.caps(), ["warn"], "80% notifies once");
    h.costs.gate(Some(h.gadget), false).await.unwrap();
    h.spend(h.widget, 2_000_000).await;
    assert_eq!(h.caps(), ["warn", "reached"]);
    let refused = h.costs.gate(Some(h.widget), false).await.unwrap_err();
    let CoreError::Refused { message, .. } = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(
        message,
        "daily cost cap $10.00 reached (spent $10.50); raise cost.daily_cap_usd or wait until midnight"
    );
    h.costs.gate(Some(h.widget), true).await.unwrap();
    h.spend(h.widget, 100_000).await;
    assert_eq!(h.caps(), ["warn", "reached"], "once a day each");
    // A new local day starts at midnight: under again, and notified again later.
    h.clock.advance_secs(12 * 3600);
    h.costs.gate(Some(h.widget), false).await.unwrap();
    h.spend(h.widget, 9_000_000).await;
    assert_eq!(h.caps(), ["warn", "reached", "warn"]);
}

#[tokio::test]
async fn a_project_cap_counts_only_that_project() {
    let h = harness().await;
    h.settings
        .set(Scope::Project(h.widget), cost::CAP_KEY, json!("$1"))
        .await
        .unwrap();
    h.spend(h.gadget, 50_000_000).await;
    h.costs.gate(Some(h.widget), false).await.unwrap();
    h.costs.gate(Some(h.gadget), false).await.unwrap();
    h.spend(h.widget, 1_000_000).await;
    assert!(matches!(
        h.costs.gate(Some(h.widget), false).await,
        Err(CoreError::Refused { .. })
    ));
    h.costs.gate(Some(h.gadget), false).await.unwrap();
    let status = h.costs.status(Some(h.widget)).await.unwrap();
    assert!(status.project_cap);
    assert_eq!(status.spent_micros, 1_000_000);
    let report = h
        .costs
        .report(h.costs.since("today").unwrap(), &[], CostGroup::Project)
        .await
        .unwrap();
    assert_eq!(report.rows[0].key, "gadget");
    assert_eq!(report.total.cost_micros, 51_000_000);
}

#[tokio::test]
async fn reports_and_summaries_narrow_to_several_projects() {
    let h = harness().await;
    let other = pid(3);
    h.spend(h.widget, 1_000_000).await;
    h.spend(h.gadget, 2_000_000).await;
    h.spend(other, 4_000_000).await;
    let since = h.costs.since("today").unwrap();

    let one = h
        .costs
        .report(since, &[h.widget], CostGroup::Project)
        .await
        .unwrap();
    assert_eq!(one.total.cost_micros, 1_000_000);

    let two = h
        .costs
        .report(since, &[h.widget, h.gadget], CostGroup::Project)
        .await
        .unwrap();
    let keys: Vec<&str> = two.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(keys, ["gadget", "widget"]);
    assert_eq!(two.total.cost_micros, 3_000_000);

    let all = h
        .costs
        .report(since, &[], CostGroup::Project)
        .await
        .unwrap();
    assert_eq!(all.total.cost_micros, 7_000_000);

    let sum = h.costs.summary(&[h.widget, h.gadget]).await.unwrap();
    assert_eq!(sum.today_total.cost_micros, 3_000_000);
    assert_eq!(sum.week_total.cost_micros, 3_000_000);
    let sum = h.costs.summary(&[h.gadget]).await.unwrap();
    assert_eq!(sum.today_total.cost_micros, 2_000_000);
}
