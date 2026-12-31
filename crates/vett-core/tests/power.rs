use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use vett_core::Timestamp;
use vett_core::event::EventKind;
use vett_core::power::{
    ALWAYS_REASON, Action, Busy, BusyCounter, KeepAwake, KeepAwakeMode, RELEASE_DEBOUNCE,
};
use vett_core::services::events::EventLog;
use vett_core::services::power::KeepAwakeService;
use vett_core::services::settings::SettingsService;
use vett_core::settings::Scope;
use vett_testkit::fakes::{
    FakeInhibitor, FakeSelectionFiles, FixedClock, MemStore, RecordingPublisher,
};

fn at(secs: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + secs).unwrap()
}

fn reviews(n: usize) -> Busy {
    Busy {
        reviews_running: n,
        ..Busy::default()
    }
}

const IDLE: Busy = Busy {
    reviews_running: 0,
    reviews_queued: 0,
    builds_running: 0,
    builds_queued: 0,
    helpers: 0,
    agents: 0,
};

#[test]
fn while_busy_holds_one_inhibitor_while_anything_is_busy() {
    let mut k = KeepAwake::new(RELEASE_DEBOUNCE);
    let mode = KeepAwakeMode::WhileBusy;
    assert_eq!(k.step(at(0), mode, &IDLE), None);
    assert!(!k.state().active);
    assert_eq!(
        k.step(at(1), mode, &reviews(1)),
        Some(Action::Acquire("1 review running".into()))
    );
    // More work does not take a second one.
    assert_eq!(k.step(at(2), mode, &reviews(2)), None);
    let state = k.state();
    assert!(state.active);
    assert_eq!(state.reason.as_deref(), Some("2 reviews running"));
}

#[test]
fn while_busy_releases_only_after_ten_idle_seconds() {
    let mut k = KeepAwake::new(Duration::from_secs(10));
    let mode = KeepAwakeMode::WhileBusy;
    k.step(at(0), mode, &reviews(1));
    assert_eq!(k.step(at(1), mode, &IDLE), None);
    assert_eq!(k.step(at(10), mode, &IDLE), None);
    assert!(k.state().active);
    assert_eq!(k.step(at(11), mode, &IDLE), Some(Action::Release));
    assert!(!k.state().active);
    assert_eq!(k.step(at(12), mode, &IDLE), None);
}

#[test]
fn work_within_the_debounce_keeps_the_inhibitor_and_restarts_the_wait() {
    let mut k = KeepAwake::new(Duration::from_secs(10));
    let mode = KeepAwakeMode::WhileBusy;
    k.step(at(0), mode, &reviews(1));
    k.step(at(1), mode, &IDLE);
    let build = Busy {
        builds_running: 1,
        ..Busy::default()
    };
    assert_eq!(k.step(at(5), mode, &build), None);
    assert_eq!(k.step(at(6), mode, &IDLE), None);
    assert_eq!(k.step(at(15), mode, &IDLE), None);
    assert_eq!(k.step(at(16), mode, &IDLE), Some(Action::Release));
}

#[test]
fn always_holds_without_work_and_off_releases_at_once() {
    let mut k = KeepAwake::new(RELEASE_DEBOUNCE);
    assert_eq!(
        k.step(at(0), KeepAwakeMode::Always, &IDLE),
        Some(Action::Acquire(ALWAYS_REASON.into()))
    );
    assert_eq!(k.step(at(100), KeepAwakeMode::Always, &IDLE), None);
    assert_eq!(
        k.step(at(101), KeepAwakeMode::Off, &reviews(3)),
        Some(Action::Release)
    );
    assert_eq!(k.step(at(102), KeepAwakeMode::Off, &reviews(3)), None);
    let state = k.state();
    assert_eq!((state.mode, state.active), (KeepAwakeMode::Off, false));
}

#[test]
fn a_failed_acquire_leaves_it_released() {
    let mut k = KeepAwake::new(RELEASE_DEBOUNCE);
    k.step(at(0), KeepAwakeMode::WhileBusy, &reviews(1));
    k.acquire_failed();
    assert!(!k.state().active);
    assert!(matches!(
        k.step(at(1), KeepAwakeMode::WhileBusy, &reviews(1)),
        Some(Action::Acquire(_))
    ));
}

#[test]
fn the_reason_names_every_kind_of_work() {
    let busy = Busy {
        reviews_running: 1,
        reviews_queued: 3,
        builds_running: 2,
        builds_queued: 0,
        helpers: 1,
        agents: 2,
    };
    assert_eq!(busy.total(), 9);
    assert_eq!(
        busy.reason().unwrap(),
        "1 review running, 3 reviews queued, 2 builds running, 1 agent call running, \
         2 agent sessions open"
    );
    assert_eq!(IDLE.reason(), None);
}

#[test]
fn busy_tokens_count_until_dropped() {
    let counter = Arc::new(BusyCounter::default());
    let a = counter.enter();
    let b = counter.enter();
    assert_eq!(counter.count(), 2);
    drop(a);
    assert_eq!(counter.count(), 1);
    drop(b);
    assert_eq!(counter.count(), 0);
}

struct H {
    service: KeepAwakeService,
    inhibitor: Arc<FakeInhibitor>,
    clock: Arc<FixedClock>,
    publisher: Arc<RecordingPublisher>,
    settings: Arc<SettingsService>,
}

fn harness() -> H {
    let store = Arc::new(MemStore::default());
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let settings = Arc::new(SettingsService::new(
        store,
        Arc::new(FakeSelectionFiles::default()),
    ));
    let inhibitor = Arc::new(FakeInhibitor::default());
    let service = KeepAwakeService::new(
        inhibitor.clone(),
        settings.clone(),
        clock.clone(),
        events,
        RELEASE_DEBOUNCE,
    );
    H {
        service,
        inhibitor,
        clock,
        publisher,
        settings,
    }
}

#[tokio::test]
async fn the_service_takes_and_releases_the_inhibitor_and_announces_it() {
    let h = harness();
    assert_eq!(h.service.mode().await, KeepAwakeMode::WhileBusy);
    h.service.tick(reviews(1)).await.unwrap();
    assert!(h.inhibitor.held());
    let call = h.service.helper_call();
    let state = h.service.tick(reviews(1)).await.unwrap();
    assert_eq!(
        state.reason.as_deref(),
        Some("1 review running, 1 agent call running")
    );
    drop(call);
    h.service.tick(IDLE).await.unwrap();
    h.clock.advance_secs(10);
    h.service.tick(IDLE).await.unwrap();
    assert!(!h.inhibitor.held());
    assert_eq!(h.inhibitor.log(), ["acquire 1 review running", "release"]);
    let kinds: Vec<_> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [EventKind::KeepAwakeChanged, EventKind::KeepAwakeChanged]
    );
    assert_eq!(h.publisher.events()[1].payload["active"], json!(false));
}

#[tokio::test]
async fn the_service_reads_the_mode_from_the_setting() {
    let h = harness();
    h.settings
        .set(Scope::Global, "power.keep_awake", json!("off"))
        .await
        .unwrap();
    h.service.tick(reviews(2)).await.unwrap();
    assert!(!h.inhibitor.held());
    h.settings
        .set(Scope::Global, "power.keep_awake", json!("always"))
        .await
        .unwrap();
    h.service.tick(IDLE).await.unwrap();
    assert!(h.inhibitor.held());
    h.service.release().await;
    assert!(!h.inhibitor.held());
}

#[tokio::test]
async fn a_failing_inhibitor_is_reported_once_per_mode() {
    let h = harness();
    h.inhibitor
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(h.service.tick(reviews(1)).await.is_err());
    let state = h.service.tick(reviews(1)).await.unwrap();
    assert!(!state.active);
    assert_eq!(h.inhibitor.log(), Vec::<String>::new());
}
