use std::convert::Infallible;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures::Stream;
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use trd_api::EventsParams;
use trd_core::event::Event;

use crate::convert;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::state::AppState;

pub(crate) const REPLAY_LIMIT: u32 = 1000;

pub async fn stream(
    State(s): State<AppState>,
    headers: HeaderMap,
    ApiQuery(params): ApiQuery<EventsParams>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let after = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or(params.after)
        .unwrap_or(0);

    // Subscribe before reading the backlog so nothing falls between the two.
    let rx = s.bus.subscribe();
    let backlog = s.events.since(after, REPLAY_LIMIT).await?;
    let truncated = backlog.len() >= REPLAY_LIMIT as usize;
    let events = replay_then_live(backlog, rx, after, truncated).map(|e| Ok(frame(&e)));
    let events = futures::StreamExt::take_until(events, s.shutdown_requested());
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

/// The backlog, then live events. The stream ends early (so the client reconnects with its
/// `Last-Event-ID` and replays from the log) if the backlog was cut at the replay limit or
/// the subscriber lagged and lost events.
fn replay_then_live(
    backlog: Vec<Event>,
    rx: broadcast::Receiver<Event>,
    after: u64,
    truncated: bool,
) -> impl Stream<Item = Event> {
    let replayed_up_to = backlog.last().map_or(after, |e| e.seq);
    let live = (!truncated).then(|| {
        BroadcastStream::new(rx)
            .map_while(Result::ok)
            .filter(move |e: &Event| e.seq > replayed_up_to)
    });
    tokio_stream::iter(backlog).chain(futures::StreamExt::flatten(futures::stream::iter(live)))
}

fn frame(e: &Event) -> SseEvent {
    SseEvent::default()
        .id(e.seq.to_string())
        .event(e.kind.as_str())
        .json_data(convert::event(e))
        .expect("EventDto serializes")
}

#[cfg(test)]
mod tests {
    use trd_core::Timestamp;
    use trd_core::event::EventKind;

    use super::*;

    fn ev(seq: u64) -> Event {
        Event {
            seq,
            at: Timestamp::UNIX_EPOCH,
            kind: EventKind::DaemonStarted,
            project: None,
            payload: serde_json::Value::Null,
        }
    }

    #[tokio::test]
    async fn stream_ends_when_the_subscriber_lags() {
        let (tx, rx) = broadcast::channel(1);
        for n in 1..=3 {
            tx.send(ev(n)).unwrap();
        }
        let stream = replay_then_live(Vec::new(), rx, 0, false);
        let got: Vec<Event> =
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.collect())
                .await
                .expect("stream kept running after lag");
        assert!(
            got.is_empty(),
            "no events may be yielded across the gap: {got:?}"
        );
    }
}
