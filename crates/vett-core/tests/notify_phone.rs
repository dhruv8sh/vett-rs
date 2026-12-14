//! Notifications reach paired phones as `notification.sent` events.

use std::sync::{Arc, Mutex};

use serde_json::json;
use vett_core::error::PortError;
use vett_core::event::{Event, EventKind};
use vett_core::notify::Notification;
use vett_core::ports::Notifier;
use vett_core::services::events::EventLog;
use vett_core::services::notify::NotifyService;
use vett_core::services::settings::SettingsService;
use vett_core::settings::Scope;
use vett_testkit::fakes::{FakeSelectionFiles, FixedClock, MemStore, RecordingPublisher};

#[derive(Default)]
struct Shown(Mutex<Vec<String>>);

impl Notifier for Shown {
    fn notify(&self, n: &Notification) -> Result<(), PortError> {
        self.0.lock().unwrap().push(n.title.clone());
        Ok(())
    }
}

struct World {
    shown: Arc<Shown>,
    settings: Arc<SettingsService>,
    events: Arc<EventLog>,
    notify: NotifyService,
}

async fn world(settings: &[(&str, serde_json::Value)]) -> World {
    let store = Arc::new(MemStore::default());
    let clock = Arc::new(FixedClock::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        Arc::new(RecordingPublisher::default()),
    ));
    let svc = Arc::new(SettingsService::new(
        store.clone(),
        Arc::new(FakeSelectionFiles::default()),
    ));
    svc.set(Scope::Global, "notifications.enabled", json!(true))
        .await
        .unwrap();
    for (key, value) in settings {
        svc.set(Scope::Global, key, value.clone()).await.unwrap();
    }
    let shown = Arc::new(Shown::default());
    let notify = NotifyService::new(shown.clone(), svc.clone(), store, clock, events.clone());
    World {
        shown,
        settings: svc,
        events,
        notify,
    }
}

fn failed_build() -> Event {
    Event {
        seq: 1,
        at: vett_core::Timestamp::UNIX_EPOCH,
        kind: EventKind::BuildFailed,
        project: None,
        payload: json!({"id": "b1", "command": "make", "task": "t"}),
    }
}

async fn sent(w: &World) -> Vec<Event> {
    w.events
        .since(0, 100)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::NotificationSent)
        .collect()
}

#[tokio::test]
async fn a_notification_goes_to_the_desktop_and_to_phones() {
    let w = world(&[]).await;
    assert_eq!(w.notify.on_event(&failed_build()).await, 1);
    assert_eq!(w.shown.0.lock().unwrap().len(), 1);
    let sent = sent(&w).await;
    assert_eq!(sent.len(), 1);
    let p = &sent[0].payload;
    assert_eq!(p["tag"], "build.failed");
    assert_eq!(p["target"], json!({"kind": "build", "id": "b1"}));
    assert!(p["title"].as_str().unwrap().starts_with("vett: "));
    // The phone event is not itself notified.
    assert_eq!(w.notify.on_event(&sent[0]).await, 0);
    let _ = &w.settings;
}

#[tokio::test]
async fn phone_and_desktop_have_their_own_switches() {
    let w = world(&[("notifications.phone", json!(false))]).await;
    assert_eq!(w.notify.on_event(&failed_build()).await, 1);
    assert_eq!(sent(&w).await.len(), 0);

    let w = world(&[("notifications.desktop", json!(false))]).await;
    assert_eq!(w.notify.on_event(&failed_build()).await, 1);
    assert_eq!(w.shown.0.lock().unwrap().len(), 0);
    assert_eq!(sent(&w).await.len(), 1);
}

#[tokio::test]
async fn the_master_switch_still_rules_both() {
    let w = world(&[("notifications.enabled", json!(false))]).await;
    assert_eq!(w.notify.on_event(&failed_build()).await, 0);
    assert_eq!(sent(&w).await.len(), 0);
}
