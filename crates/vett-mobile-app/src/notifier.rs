//! The background notifier: what Android's foreground service runs on its own thread while
//! the app is closed. It holds the paired daemon's event stream open and hands every
//! `notification.sent` event to a [`Sink`] (on Android, the system's notifications). The
//! newest event seen is kept in `notify-seq`, so a reconnect replays what was missed.
//!
//! Files in the app's directory, shared with the Java side and the app:
//! - `background-off`: the user turned background notifications off; the loop ends.
//! - `open`: what a tapped notification opens (`kind:id`), read by the app.

// The loop itself runs only in the Android service (and the tests here).
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use vett_client::{Client, Since};
use vett_mobile::inbox::{Inbox, PhoneNotification, encode_open};

/// Where the notifications go.
pub trait Sink {
    /// One notification; `open` is `kind:id` or empty.
    fn post(&mut self, n: &PhoneNotification, open: &str);
    /// The always-on service notification's text.
    fn status(&mut self, text: &str);
}

/// The longest wait between reconnect attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

pub fn off_file(dir: &Path) -> PathBuf {
    dir.join("background-off")
}

pub fn open_file(dir: &Path) -> PathBuf {
    dir.join("open")
}

fn seq_file(dir: &Path) -> PathBuf {
    dir.join("notify-seq")
}

/// Whether the user turned background notifications off.
pub fn is_off(dir: &Path) -> bool {
    off_file(dir).exists()
}

/// Turns background notifications on or off (the service stops on its next check).
pub fn set_off(dir: &Path, off: bool) -> std::io::Result<()> {
    if off {
        std::fs::write(off_file(dir), b"")
    } else {
        match std::fs::remove_file(off_file(dir)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Takes what a tapped notification asked to open, once.
pub fn take_open(dir: &Path) -> Option<vett_mobile::Screen> {
    let path = open_file(dir);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    vett_mobile::inbox::decode_open(&text)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Runs until background notifications are turned off or there is no pairing. `name` is
/// what the status calls the computer.
pub async fn run(dir: &Path, client: Client, name: &str, sink: &mut dyn Sink) {
    let mut inbox = std::fs::read_to_string(seq_file(dir))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .map_or_else(Inbox::default, Inbox::new);
    let mut failures: u32 = 0;
    while !is_off(dir) {
        let since = match inbox.last_seq() {
            0 => Since::Now,
            seq => Since::After(seq),
        };
        match client.events(since).await {
            Ok(mut events) => {
                failures = 0;
                sink.status(&format!("Connected to vett on {name}"));
                // Check the switch now and then even when nothing happens.
                loop {
                    let next = tokio::time::timeout(Duration::from_secs(5), events.next()).await;
                    if is_off(dir) {
                        return;
                    }
                    match next {
                        Err(_) => {}
                        Ok(Some(Ok(event))) => {
                            let batch = inbox.take(std::slice::from_ref(&event), now_secs());
                            for n in batch.fresh.iter().chain(batch.summary().as_ref()) {
                                let open =
                                    n.open.as_ref().and_then(encode_open).unwrap_or_default();
                                sink.post(n, &open);
                            }
                            let _ = std::fs::write(seq_file(dir), inbox.last_seq().to_string());
                        }
                        Ok(Some(Err(_)) | None) => break,
                    }
                }
            }
            Err(_) => failures = failures.saturating_add(1),
        }
        sink.status("Reconnecting…");
        let wait = Duration::from_secs(1u64 << failures.min(6)).min(MAX_BACKOFF);
        let mut waited = Duration::ZERO;
        while waited < wait && !is_off(dir) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            waited += Duration::from_millis(250);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use axum::Router;
    use axum::routing::get;
    use vett_api::routes;

    use super::*;

    #[derive(Default)]
    struct Recorded {
        posted: Vec<(String, String)>,
        status: Vec<String>,
    }

    impl Sink for Recorded {
        fn post(&mut self, n: &PhoneNotification, open: &str) {
            self.posted.push((n.title.clone(), open.to_string()));
        }
        fn status(&mut self, text: &str) {
            self.status.push(text.to_string());
        }
    }

    fn event(seq: u64, kind: &str, payload: &str) -> String {
        let at = jiff::Timestamp::now();
        format!(
            "id: {seq}\nevent: {kind}\ndata: {{\"seq\":{seq},\"at\":\"{at}\",\"kind\":\"{kind}\",\"project\":null,\"payload\":{payload}}}\n\n"
        )
    }

    #[tokio::test]
    async fn notifications_are_posted_and_the_switch_stops_the_loop() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.path().join("d.sock");
        let body = [
            event(1, "task.updated", "{}"),
            event(
                2,
                "notification.sent",
                r#"{"title":"vett: review drafted — o/a#7","body":"approve","target":{"kind":"review","id":"r1"}}"#,
            ),
        ]
        .concat();
        let app = Router::new().route(
            routes::EVENTS,
            get(move || {
                let body = body.clone();
                async move { ([("content-type", "text/event-stream")], body) }
            }),
        );
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let state = dir.path().to_path_buf();
        let stopper = state.clone();
        // Turn it off once the notification is through.
        let seq = seq_file(&state);
        tokio::spawn(async move {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                if std::fs::read_to_string(&seq).is_ok_and(|s| s.trim() == "2") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            set_off(&stopper, true).unwrap();
        });
        let mut sink = Recorded::default();
        tokio::time::timeout(
            Duration::from_secs(20),
            run(&state, Client::new(&socket), "desk", &mut sink),
        )
        .await
        .expect("the loop stops when switched off");
        assert_eq!(
            sink.posted,
            [(
                "review drafted — o/a#7".to_string(),
                "review:r1".to_string()
            )]
        );
        assert_eq!(sink.status[0], "Connected to vett on desk");
        assert!(is_off(&state));
        set_off(&state, false).unwrap();
        assert!(!is_off(&state));
    }

    #[test]
    fn a_tap_is_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(open_file(dir.path()), "build:b7").unwrap();
        assert_eq!(
            take_open(dir.path()),
            Some(vett_mobile::Screen::Build { id: "b7".into() })
        );
        assert_eq!(take_open(dir.path()), None);
    }
}
