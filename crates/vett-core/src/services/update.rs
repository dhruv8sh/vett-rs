//! Checking for new vett releases (see [`crate::update`]): reads the release tags through the
//! `ReleaseSource` port, remembers the newest newer one for `vett status` and the TUI, and
//! emits `vett.update_available` once per release. Installing is the CLI's `vett update`;
//! it reports back through [`UpdateService::installed`].

use std::sync::Arc;

use semver::Version;
use serde_json::{Value, json};

use crate::Timestamp;
use crate::error::CoreResult;
use crate::event::{EventKind, NewEvent};
use crate::ports::{Clock, ReleaseSource, StateStore};
use crate::services::events::EventLog;
use crate::services::settings::SettingsService;
use crate::update::{self, AutoMode, Available};

pub struct UpdateService {
    releases: Arc<dyn ReleaseSource>,
    settings: Arc<SettingsService>,
    state: Arc<dyn StateStore>,
    clock: Arc<dyn Clock>,
    events: Arc<EventLog>,
    current: Version,
}

/// What one check did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// `updates.check` is off: nothing was read, the remembered release was forgotten.
    Off,
    /// No release is newer than the running vett.
    UpToDate,
    /// A newer release; `announced` when this check emitted `vett.update_available` for it.
    Available { info: Available, announced: bool },
}

impl UpdateService {
    pub fn new(
        releases: Arc<dyn ReleaseSource>,
        settings: Arc<SettingsService>,
        state: Arc<dyn StateStore>,
        clock: Arc<dyn Clock>,
        events: Arc<EventLog>,
        current: Version,
    ) -> Self {
        Self {
            releases,
            settings,
            state,
            clock,
            events,
            current,
        }
    }

    /// The running version.
    pub fn current(&self) -> &Version {
        &self.current
    }

    /// `updates.check`.
    pub async fn enabled(&self) -> bool {
        self.settings
            .flag(None, update::CHECK_KEY)
            .await
            .unwrap_or(true)
    }

    /// `updates.auto`.
    pub async fn auto(&self) -> AutoMode {
        match self.settings.value(None, update::AUTO_KEY).await {
            Ok(r) => r
                .value
                .as_str()
                .and_then(AutoMode::parse)
                .unwrap_or_default(),
            Err(_) => AutoMode::default(),
        }
    }

    /// `updates.check_hours` (at least 1).
    pub async fn check_hours(&self) -> u64 {
        let h = self
            .settings
            .int(None, update::CHECK_HOURS_KEY)
            .await
            .unwrap_or(24);
        u64::try_from(h).unwrap_or(24).max(1)
    }

    /// When the last check ran.
    pub async fn checked_at(&self) -> CoreResult<Option<Timestamp>> {
        Ok(self
            .state
            .get_state(update::CHECKED_AT_STATE)
            .await?
            .and_then(|v| v.as_str().and_then(|s| s.parse().ok())))
    }

    /// Whether the background check is due now (`updates.check` on and the interval passed).
    pub async fn due(&self) -> CoreResult<bool> {
        if !self.enabled().await {
            return Ok(false);
        }
        let hours = self.check_hours().await;
        Ok(update::due(
            self.checked_at().await?,
            self.clock.now(),
            hours,
        ))
    }

    /// The newer release the last check found, if it is still newer than the running vett.
    pub async fn available(&self) -> CoreResult<Option<Available>> {
        let stored: Option<Available> = self
            .state
            .get_state(update::LATEST_STATE)
            .await?
            .and_then(|v| serde_json::from_value(v).ok());
        Ok(stored
            .filter(|a| update::parse_tag(&a.latest).is_some_and(|latest| latest > self.current)))
    }

    /// Reads the release tags and remembers the newest newer release. Unless `force`, does
    /// nothing while `updates.check` is off. Emits `vett.update_available` the first time a
    /// release is seen (and `updates.auto` is not `off`).
    pub async fn check(&self, force: bool) -> CoreResult<Checked> {
        if !force && !self.enabled().await {
            self.state.put_state(update::LATEST_STATE, None).await?;
            return Ok(Checked::Off);
        }
        let prereleases = self
            .settings
            .flag(None, update::PRERELEASES_KEY)
            .await
            .unwrap_or(false);
        let tags = self.releases.release_tags().await?;
        self.state
            .put_state(
                update::CHECKED_AT_STATE,
                Some(&Value::from(self.clock.now().to_string())),
            )
            .await?;
        let Some(info) =
            update::available(&self.current, tags.iter().map(String::as_str), prereleases)
        else {
            self.state.put_state(update::LATEST_STATE, None).await?;
            return Ok(Checked::UpToDate);
        };
        self.state
            .put_state(update::LATEST_STATE, Some(&json!(info)))
            .await?;
        let announced_before = self
            .state
            .get_state(update::ANNOUNCED_STATE)
            .await?
            .and_then(|v| v.as_str().map(str::to_string));
        let auto = self.auto().await;
        let announce = auto != AutoMode::Off && announced_before.as_deref() != Some(&info.latest);
        if announce {
            self.events
                .emit(NewEvent {
                    kind: EventKind::UpdateAvailable,
                    project: None,
                    payload: json!({
                        "current": info.current,
                        "latest": info.latest,
                        "tag": info.tag,
                        "notes_url": info.notes_url,
                        "auto": auto.as_str(),
                    }),
                })
                .await?;
            self.state
                .put_state(
                    update::ANNOUNCED_STATE,
                    Some(&Value::from(info.latest.clone())),
                )
                .await?;
        }
        Ok(Checked::Available {
            info,
            announced: announce,
        })
    }

    /// The release an automatic install should start for now: `updates.auto = install`, a
    /// newer release known, and fewer than [`update::AUTO_ATTEMPTS`] automatic installs of
    /// it started, the last at least [`update::AUTO_RETRY_SECS`] ago (its files may not have
    /// been uploaded yet). Records the attempt.
    pub async fn take_auto_install(&self) -> CoreResult<Option<Available>> {
        if self.auto().await != AutoMode::Install {
            return Ok(None);
        }
        let Some(info) = self.available().await? else {
            return Ok(None);
        };
        let now = self.clock.now();
        let tried = self.state.get_state(update::AUTO_TRIED_STATE).await?;
        let (attempts, last) = match &tried {
            Some(v) if v["version"].as_str() == Some(info.latest.as_str()) => (
                v["attempts"].as_u64().unwrap_or(1),
                v["at"].as_str().and_then(|s| s.parse::<Timestamp>().ok()),
            ),
            // Written by an older vett: one attempt, at an unknown time.
            Some(Value::String(v)) if *v == info.latest => (1, None),
            _ => (0, None),
        };
        let waited =
            last.is_none_or(|at| now.duration_since(at).as_secs() >= update::AUTO_RETRY_SECS);
        if attempts >= update::AUTO_ATTEMPTS || !waited {
            return Ok(None);
        }
        self.state
            .put_state(
                update::AUTO_TRIED_STATE,
                Some(&json!({
                    "version": info.latest,
                    "attempts": attempts + 1,
                    "at": now.to_string(),
                })),
            )
            .await?;
        Ok(Some(info))
    }

    /// Records that vett was replaced by version `to` (from `from`): emits `vett.updated`
    /// and forgets the release hint when `to` is at least that release.
    pub async fn installed(&self, from: &str, to: &str, rolled_back: bool) -> CoreResult<()> {
        let tag = format!("v{to}");
        if let (Some(a), Some(to_v)) = (self.available().await?, update::parse_tag(to))
            && update::parse_tag(&a.latest).is_some_and(|l| l <= to_v)
        {
            self.state.put_state(update::LATEST_STATE, None).await?;
        }
        self.events
            .emit(NewEvent {
                kind: EventKind::Updated,
                project: None,
                payload: json!({
                    "from": from,
                    "to": to,
                    "rolled_back": rolled_back,
                    "notes_url": update::notes_url(&tag),
                }),
            })
            .await?;
        Ok(())
    }
}
