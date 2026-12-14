//! Checking for new vett releases: each release is announced once, `updates.check` off stops
//! the checks, automatic installs are offered once per release.

use std::sync::Arc;

use serde_json::json;
use vett_core::event::EventKind;
use vett_core::services::events::EventLog;
use vett_core::services::settings::SettingsService;
use vett_core::services::update::{Checked, UpdateService};
use vett_core::settings::Scope;
use vett_core::update;
use vett_testkit::fakes::{
    FakeReleases, FakeSelectionFiles, FixedClock, MemStore, RecordingPublisher,
};

struct World {
    releases: Arc<FakeReleases>,
    publisher: Arc<RecordingPublisher>,
    settings: Arc<SettingsService>,
    clock: Arc<FixedClock>,
    svc: UpdateService,
}

fn world(current: &str, tags: &[&str]) -> World {
    let store = Arc::new(MemStore::default());
    let clock = Arc::new(FixedClock::default());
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
    let releases = Arc::new(FakeReleases::with_tags(tags));
    let svc = UpdateService::new(
        releases.clone(),
        settings.clone(),
        store,
        clock.clone(),
        events,
        semver::Version::parse(current).unwrap(),
    );
    World {
        releases,
        publisher,
        settings,
        clock,
        svc,
    }
}

impl World {
    fn announced(&self) -> Vec<serde_json::Value> {
        self.publisher
            .events()
            .into_iter()
            .filter(|e| e.kind == EventKind::UpdateAvailable)
            .map(|e| e.payload)
            .collect()
    }

    async fn set(&self, key: &str, value: serde_json::Value) {
        self.settings.set(Scope::Global, key, value).await.unwrap();
    }
}

#[tokio::test]
async fn a_new_release_is_announced_once() {
    let w = world("0.4.0", &["v0.3.0", "v0.4.0", "v0.4.1"]);
    let Checked::Available { info, announced } = w.svc.check(false).await.unwrap() else {
        panic!("expected a release");
    };
    assert!(announced);
    assert_eq!(info.latest, "0.4.1");
    assert_eq!(w.svc.available().await.unwrap(), Some(info.clone()));
    // Checked again: remembered, not announced again.
    assert!(matches!(
        w.svc.check(false).await.unwrap(),
        Checked::Available {
            announced: false,
            ..
        }
    ));
    let payloads = w.announced();
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["current"], "0.4.0");
    assert_eq!(payloads[0]["latest"], "0.4.1");
    assert_eq!(
        payloads[0]["notes_url"],
        "https://github.com/dhruv8sh/vett-rs/releases/tag/v0.4.1"
    );
    // A later release is announced in its turn.
    w.releases.set(&["v0.4.1", "v0.5.0"]);
    w.svc.check(false).await.unwrap();
    assert_eq!(w.announced().len(), 2);
}

#[tokio::test]
async fn up_to_date_and_prereleases() {
    let w = world("0.4.1", &["v0.4.1", "v0.5.0-rc.1"]);
    assert_eq!(w.svc.check(false).await.unwrap(), Checked::UpToDate);
    assert_eq!(w.svc.available().await.unwrap(), None);
    w.set(update::PRERELEASES_KEY, json!(true)).await;
    assert!(matches!(
        w.svc.check(false).await.unwrap(),
        Checked::Available { .. }
    ));
}

#[tokio::test]
async fn turning_checks_off_stops_them() {
    let w = world("0.4.0", &["v0.4.1"]);
    assert!(w.svc.due().await.unwrap());
    w.svc.check(false).await.unwrap();
    assert!(!w.svc.due().await.unwrap());
    w.clock.advance_secs(24 * 3600);
    assert!(w.svc.due().await.unwrap());

    w.set(update::CHECK_KEY, json!(false)).await;
    assert!(!w.svc.due().await.unwrap());
    assert_eq!(w.svc.check(false).await.unwrap(), Checked::Off);
    assert_eq!(w.releases.calls(), 1);
    assert_eq!(w.svc.available().await.unwrap(), None);
    // `vett update --check` still checks.
    assert!(matches!(
        w.svc.check(true).await.unwrap(),
        Checked::Available { .. }
    ));
}

#[tokio::test]
async fn auto_off_only_hints() {
    let w = world("0.4.0", &["v0.4.1"]);
    w.set(update::AUTO_KEY, json!("off")).await;
    assert!(matches!(
        w.svc.check(false).await.unwrap(),
        Checked::Available {
            announced: false,
            ..
        }
    ));
    assert_eq!(w.announced(), Vec::<serde_json::Value>::new());
    assert!(w.svc.available().await.unwrap().is_some());
}

#[tokio::test]
async fn automatic_installs_are_offered_once_per_release() {
    let w = world("0.4.0", &["v0.4.1"]);
    w.svc.check(false).await.unwrap();
    // `notify` (the default) never installs.
    assert_eq!(w.svc.take_auto_install().await.unwrap(), None);
    w.set(update::AUTO_KEY, json!("install")).await;
    let info = w.svc.take_auto_install().await.unwrap().unwrap();
    assert_eq!(info.tag, "v0.4.1");
    assert_eq!(w.announced()[0]["auto"], "notify");
    assert_eq!(w.svc.take_auto_install().await.unwrap(), None);
    // A failed try (the release files were not uploaded yet) is retried later, a few times.
    for _ in 1..update::AUTO_ATTEMPTS {
        w.clock.advance_secs(update::AUTO_RETRY_SECS);
        assert_eq!(
            w.svc.take_auto_install().await.unwrap().unwrap().tag,
            "v0.4.1"
        );
        assert_eq!(w.svc.take_auto_install().await.unwrap(), None);
    }
    w.clock.advance_secs(update::AUTO_RETRY_SECS);
    assert_eq!(w.svc.take_auto_install().await.unwrap(), None, "gives up");
    w.releases.set(&["v0.4.2"]);
    w.svc.check(false).await.unwrap();
    assert_eq!(
        w.svc.take_auto_install().await.unwrap().unwrap().tag,
        "v0.4.2"
    );
}

#[tokio::test]
async fn an_install_is_recorded_and_clears_the_hint() {
    let w = world("0.4.0", &["v0.4.1"]);
    w.svc.check(false).await.unwrap();
    w.svc.installed("0.4.0", "0.4.1", false).await.unwrap();
    assert_eq!(w.svc.available().await.unwrap(), None);
    let updated: Vec<_> = w
        .publisher
        .events()
        .into_iter()
        .filter(|e| e.kind == EventKind::Updated)
        .collect();
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].payload["to"], "0.4.1");
    assert_eq!(updated[0].payload["rolled_back"], false);
}

#[tokio::test]
async fn a_failed_check_reports_and_changes_nothing() {
    let w = world("0.4.0", &["v0.4.1"]);
    w.releases
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(w.svc.check(false).await.is_err());
    assert!(w.svc.due().await.unwrap());
    assert_eq!(w.announced(), Vec::<serde_json::Value>::new());
}
