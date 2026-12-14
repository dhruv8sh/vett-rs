//! Notifications for the phone: the daemon's `notification.sent` events (the same ones
//! its desktop shows, under the same settings), deduplicated by event `seq`. After time
//! away, old ones are folded into one summary instead of a burst.

use vett_api::EventDto;

use crate::Screen;

/// The event kind the daemon emits for each notification it sends.
pub const KIND: &str = "notification.sent";
/// Events older than this when they arrive are only counted in a summary.
pub const STALE_SECS: i64 = 60 * 60;

/// One notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneNotification {
    pub seq: u64,
    pub title: String,
    pub body: String,
    /// What a tap opens; `None`: the app's dashboard.
    pub open: Option<Screen>,
}

/// What to show for a batch of events.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    pub fresh: Vec<PhoneNotification>,
    /// How many stale notifications were skipped (shown as one summary when > 0).
    pub stale: usize,
}

impl Batch {
    /// The summary for the skipped ones, if any.
    #[must_use]
    pub fn summary(&self) -> Option<PhoneNotification> {
        (self.stale > 0).then(|| PhoneNotification {
            seq: 0,
            title: "vett".into(),
            body: if self.stale == 1 {
                "1 update while you were away".into()
            } else {
                format!("{} updates while you were away", self.stale)
            },
            open: None,
        })
    }
}

/// Remembers the newest notification seen, so a replayed stream is shown once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inbox {
    last_seq: u64,
}

impl Inbox {
    #[must_use]
    pub fn new(last_seq: u64) -> Self {
        Self { last_seq }
    }

    /// The newest seq taken; resume the event stream after it.
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// Takes `events` (in stream order), `now_secs` being the current Unix time.
    pub fn take(&mut self, events: &[EventDto], now_secs: i64) -> Batch {
        let mut batch = Batch::default();
        for e in events {
            if e.seq <= self.last_seq {
                continue;
            }
            self.last_seq = e.seq;
            let Some(n) = notification(e) else { continue };
            let age = unix_secs(&e.at).map_or(0, |at| now_secs - at);
            if age > STALE_SECS {
                batch.stale += 1;
            } else {
                batch.fresh.push(n);
            }
        }
        batch
    }
}

/// The notification an event carries, if it is one.
#[must_use]
pub fn notification(e: &EventDto) -> Option<PhoneNotification> {
    if e.kind != KIND {
        return None;
    }
    let p = &e.payload;
    let text = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or_default();
    let title = text("title").trim_start_matches("vett: ").to_string();
    if title.is_empty() {
        return None;
    }
    let target = p.get("target");
    let kind = target.and_then(|t| t.get("kind")).and_then(|v| v.as_str());
    let id = target
        .and_then(|t| t.get("id"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let open = match (kind, id) {
        (Some("review"), Some(id)) => Some(Screen::Review { id }),
        (Some("build"), Some(id)) => Some(Screen::Build { id }),
        (Some("session"), Some(id)) => Some(Screen::SessionLog { id }),
        (Some("task"), Some(id)) => Some(Screen::Task { id }),
        _ => None,
    };
    Some(PhoneNotification {
        seq: e.seq,
        title,
        body: text("body").to_string(),
        open,
    })
}

/// `kind:id` for what a notification opens, as Android passes it back on a tap.
#[must_use]
pub fn encode_open(screen: &Screen) -> Option<String> {
    let (kind, id) = match screen {
        Screen::Review { id } => ("review", id),
        Screen::Build { id } => ("build", id),
        Screen::SessionLog { id } => ("session", id),
        Screen::Task { id } => ("task", id),
        _ => return None,
    };
    Some(format!("{kind}:{id}"))
}

/// The screen [`encode_open`] wrote.
#[must_use]
pub fn decode_open(text: &str) -> Option<Screen> {
    let (kind, id) = text.trim().split_once(':')?;
    let id = id.to_string();
    if id.is_empty() {
        return None;
    }
    Some(match kind {
        "review" => Screen::Review { id },
        "build" => Screen::Build { id },
        "session" => Screen::SessionLog { id },
        "task" => Screen::Task { id },
        _ => return None,
    })
}

fn unix_secs(at: &str) -> Option<i64> {
    at.parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_second)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_765_000_000;

    fn at(secs_ago: i64) -> String {
        jiff::Timestamp::from_second(NOW - secs_ago)
            .unwrap()
            .to_string()
    }

    fn event(seq: u64, kind: &str, secs_ago: i64, payload: serde_json::Value) -> EventDto {
        EventDto {
            seq,
            at: at(secs_ago),
            kind: kind.into(),
            project: None,
            payload,
        }
    }

    #[allow(clippy::needless_pass_by_value)] // `json!(..)` at every call
    fn sent(seq: u64, secs_ago: i64, target: serde_json::Value) -> EventDto {
        event(
            seq,
            KIND,
            secs_ago,
            json!({"title": "vett: build failed — make", "body": "exit 2", "tag": "build.failed", "target": target}),
        )
    }

    #[test]
    fn notifications_open_what_they_are_about() {
        let n = notification(&sent(1, 0, json!({"kind": "build", "id": "b1"}))).unwrap();
        assert_eq!(n.title, "build failed — make");
        assert_eq!(n.body, "exit 2");
        assert_eq!(n.open, Some(Screen::Build { id: "b1".into() }));
        let n = notification(&sent(2, 0, json!({"kind": "session", "id": "s1"}))).unwrap();
        assert_eq!(n.open, Some(Screen::SessionLog { id: "s1".into() }));
        assert_eq!(notification(&sent(3, 0, json!(null))).unwrap().open, None);
        assert_eq!(
            notification(&event(4, "build.failed", 0, json!({"id": "b1"}))),
            None
        );
    }

    #[test]
    fn what_a_notification_opens_survives_the_trip_through_android() {
        for s in [
            Screen::Review { id: "r1".into() },
            Screen::Build { id: "b:2".into() },
            Screen::SessionLog { id: "s3".into() },
            Screen::Task { id: "t4".into() },
        ] {
            assert_eq!(decode_open(&encode_open(&s).unwrap()), Some(s));
        }
        assert_eq!(decode_open("pr:1"), None);
        assert_eq!(decode_open("review:"), None);
    }

    #[test]
    fn a_replayed_event_is_shown_once() {
        let mut inbox = Inbox::default();
        let events = [
            sent(5, 0, json!(null)),
            event(6, "task.updated", 0, json!({})),
        ];
        assert_eq!(inbox.take(&events, NOW).fresh.len(), 1);
        assert_eq!(inbox.last_seq(), 6);
        assert_eq!(inbox.take(&events, NOW), Batch::default());
    }

    #[test]
    fn old_notifications_become_one_summary() {
        let mut inbox = Inbox::new(0);
        let batch = inbox.take(
            &[
                sent(1, STALE_SECS + 10, json!(null)),
                sent(2, STALE_SECS + 5, json!(null)),
                sent(3, 30, json!(null)),
            ],
            NOW,
        );
        assert_eq!(batch.stale, 2);
        assert_eq!(batch.fresh.len(), 1);
        assert_eq!(
            batch.summary().unwrap().body,
            "2 updates while you were away"
        );
        assert_eq!(Batch::default().summary(), None);
    }
}
