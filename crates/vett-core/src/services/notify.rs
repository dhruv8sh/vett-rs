//! Desktop notifications for events (see [`crate::notify`]): gated by `notifications.enabled`
//! and each event's own toggle (resolved for the event's project), coalesced in bursts, sent
//! through the `Notifier` port. Also the review request poller: it remembers the requests it
//! has seen in the `StateStore` and emits `review.requested` for new ones.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::error::CoreResult;
use crate::event::{Event, EventKind, NewEvent};
use crate::ids::ProjectId;
use crate::notify::{self, Notification, Throttle, Urgency};
use crate::ports::{Clock, Notifier, StateStore};
use crate::services::events::EventLog;
use crate::services::forge_query::Scope;
use crate::services::reviews::ReviewService;
use crate::services::settings::SettingsService;
use crate::services::worktrees::{RemovalSuggestion, WorktreeService};
use crate::settings;

/// Show notifications on the desktop.
pub const DESKTOP_KEY: &str = "notifications.desktop";
/// Send notifications to paired phones (`notification.sent` events).
pub const PHONE_KEY: &str = "notifications.phone";

pub struct NotifyService {
    notifier: Arc<dyn Notifier>,
    settings: Arc<SettingsService>,
    state: Arc<dyn StateStore>,
    clock: Arc<dyn Clock>,
    events: Arc<EventLog>,
    throttle: Mutex<Throttle>,
}

/// What one poll of the review requests did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Polled {
    /// Notifications (or their review request toggle) are off; the seen set was forgotten.
    Off,
    /// First poll since enabling: the requests were remembered, nothing was announced.
    Seeded(usize),
    /// `review.requested` was emitted for this many new requests.
    New(usize),
}

impl NotifyService {
    pub fn new(
        notifier: Arc<dyn Notifier>,
        settings: Arc<SettingsService>,
        state: Arc<dyn StateStore>,
        clock: Arc<dyn Clock>,
        events: Arc<EventLog>,
    ) -> Self {
        Self {
            notifier,
            settings,
            state,
            clock,
            events,
            throttle: Mutex::new(Throttle::default()),
        }
    }

    /// Whether `notifications.enabled` and every key of `toggles` are on for `project`.
    pub async fn allowed(&self, project: Option<ProjectId>, toggles: &[&str]) -> bool {
        if toggles.is_empty() {
            return false;
        }
        for key in std::iter::once(&notify::ENABLED_KEY).chain(toggles) {
            if !self.settings.flag(project, key).await.unwrap_or(false) {
                return false;
            }
        }
        true
    }

    /// `apps.browser`, split; empty when it is the system default (or unusable).
    async fn browser(&self, project: Option<ProjectId>) -> Vec<String> {
        match self.settings.value(project, "apps.browser").await {
            Ok(r) => r
                .value
                .as_str()
                .and_then(|c| settings::split_command(c).ok())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// Sends `out` to the desktop (`notifications.desktop`) and to paired phones as
    /// `notification.sent` events (`notifications.phone`). Returns how many went out
    /// one way or the other.
    async fn send(&self, out: &[Notification]) -> usize {
        if out.is_empty() {
            return 0;
        }
        let desktop = self.settings.flag(None, DESKTOP_KEY).await.unwrap_or(true);
        let phone = self.settings.flag(None, PHONE_KEY).await.unwrap_or(true);
        let mut sent = 0;
        for n in out {
            // The adapter logs its own failures; a notification is never worth failing for.
            let shown = desktop && self.notifier.notify(n).is_ok();
            let queued = phone && self.to_phones(n).await;
            if shown || queued {
                sent += 1;
            }
        }
        sent
    }

    async fn to_phones(&self, n: &Notification) -> bool {
        let payload = json!({
            "title": n.title,
            "body": n.body,
            "tag": n.tag,
            "url": n.action_url,
            "target": n.target,
        });
        // Like the desktop adapter's failures, a lost phone notification fails nothing.
        self.events
            .emit(NewEvent {
                kind: EventKind::NotificationSent,
                project: None,
                payload,
            })
            .await
            .is_ok()
    }

    /// Notifies about `event` when the settings allow it. Returns how many notifications
    /// went out now (a held one goes out with [`Self::flush`]).
    pub async fn on_event(&self, event: &Event) -> usize {
        let Some(mut n) = notify::notification_for(event) else {
            return 0;
        };
        if !self
            .allowed(event.project, notify::toggles(event.kind))
            .await
        {
            return 0;
        }
        n.open_with = self.browser(event.project).await;
        n.target = notify::target_for(event);
        let out = self
            .throttle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(self.clock.now(), n);
        self.send(&out).await
    }

    /// When held notifications are due.
    pub fn due(&self) -> Option<crate::Timestamp> {
        self.throttle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .due()
    }

    /// Sends what is due now; returns how many went out.
    pub async fn flush(&self) -> usize {
        let out = self
            .throttle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flush(self.clock.now());
        self.send(&out).await
    }

    /// One test notification, whatever the settings say.
    pub async fn test(&self) -> CoreResult<()> {
        let mut n = Notification::new(
            "test",
            "vett: test notification".to_string(),
            "Desktop notifications work.".to_string(),
            Urgency::Normal,
        );
        n.open_with = self.browser(None).await;
        self.notifier.notify(&n)?;
        Ok(())
    }

    /// The poll interval, `notifications.poll_secs` (at least 60 s).
    pub async fn poll_secs(&self) -> u64 {
        let secs = self
            .settings
            .int(None, notify::POLL_SECS_KEY)
            .await
            .unwrap_or(300);
        u64::try_from(secs).unwrap_or(300).max(60)
    }

    /// Checks the review requests: the first poll after enabling remembers them, later
    /// polls emit `review.requested` for each one not seen before. While notifications or
    /// their review request toggle are off (globally), the seen set is forgotten.
    pub async fn poll_requests(&self, reviews: &ReviewService) -> CoreResult<Polled> {
        if !self.allowed(None, &[notify::REVIEW_REQUESTED_KEY]).await {
            if self
                .state
                .get_state(notify::SEEN_REQUESTS_STATE)
                .await?
                .is_some()
            {
                self.state
                    .put_state(notify::SEEN_REQUESTS_STATE, None)
                    .await?;
            }
            return Ok(Polled::Off);
        }
        let listing = reviews.requests_without_boards(None).await?;
        let current: BTreeSet<String> = listing
            .items
            .iter()
            .map(|(_, r)| notify::request_key(&r.repo.to_string(), r.number))
            .collect();
        let seen: Option<BTreeSet<String>> = self
            .state
            .get_state(notify::SEEN_REQUESTS_STATE)
            .await?
            .and_then(|v| serde_json::from_value(v).ok());
        let fresh = notify::new_requests(seen.as_ref(), &current);
        // Requests of repositories that failed to list stay seen.
        let mut remember = current.clone();
        if let Some(seen) = &seen
            && listing.warnings.iter().any(|w| !w.board)
        {
            let failed: BTreeSet<String> = listing
                .warnings
                .iter()
                .filter(|w| !w.board)
                .map(|w| w.repo.to_string())
                .collect();
            remember.extend(
                seen.iter()
                    .filter(|k| k.split('#').next().is_some_and(|r| failed.contains(r)))
                    .cloned(),
            );
        }
        for (project, r) in &listing.items {
            let key = notify::request_key(&r.repo.to_string(), r.number);
            if !fresh.contains(&key) {
                continue;
            }
            self.events
                .emit(NewEvent {
                    kind: EventKind::ReviewRequested,
                    project: Some(project.id),
                    payload: json!({
                        "repo": r.repo.to_string(),
                        "number": r.number,
                        "title": r.title,
                        "author": r.author,
                        "url": r.url,
                    }),
                })
                .await?;
        }
        self.state
            .put_state(
                notify::SEEN_REQUESTS_STATE,
                Some(&Value::from(
                    remember.into_iter().map(Value::from).collect::<Vec<_>>(),
                )),
            )
            .await?;
        Ok(match seen {
            None => Polled::Seeded(current.len()),
            Some(_) => Polled::New(fresh.len()),
        })
    }

    /// Evaluates worktrees offline and emits `worktree.removable` for newly removable ones
    /// when `notifications.enabled` and `notifications.worktree_removable` are on.
    pub async fn poll_removable_worktrees(
        &self,
        worktrees: &WorktreeService,
    ) -> CoreResult<Polled> {
        if !self.allowed(None, &[notify::WORKTREE_REMOVABLE_KEY]).await {
            if self
                .state
                .get_state(notify::SEEN_REMOVABLE_STATE)
                .await?
                .is_some()
            {
                self.state
                    .put_state(notify::SEEN_REMOVABLE_STATE, None)
                    .await?;
            }
            return Ok(Polled::Off);
        }
        let map = worktrees.map(Scope::All).await?;
        let seen: BTreeSet<String> = self
            .state
            .get_state(notify::SEEN_REMOVABLE_STATE)
            .await?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut current = BTreeSet::new();
        let mut fresh = 0usize;
        for row in &map.rows.items {
            let Some(RemovalSuggestion::Removable { reason, .. }) = &row.suggestion else {
                continue;
            };
            if !self
                .allowed(Some(row.project_id), &[notify::WORKTREE_REMOVABLE_KEY])
                .await
            {
                continue;
            }
            let path = row.entry.path.display().to_string();
            current.insert(path.clone());
            if seen.contains(&path) {
                continue;
            }
            fresh += 1;
            self.events
                .emit(NewEvent {
                    kind: EventKind::WorktreeRemovable,
                    project: Some(row.project_id),
                    payload: json!({
                        "project": row.project,
                        "path": path,
                        "branch": row.entry.branch,
                        "reason": reason,
                    }),
                })
                .await?;
        }
        self.state
            .put_state(
                notify::SEEN_REMOVABLE_STATE,
                Some(&Value::from(
                    current.into_iter().map(Value::from).collect::<Vec<_>>(),
                )),
            )
            .await?;
        Ok(Polled::New(fresh))
    }
}
