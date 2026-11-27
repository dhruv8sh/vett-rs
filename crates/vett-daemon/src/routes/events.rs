use std::convert::Infallible;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures::Stream;
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use vett_api::EventsParams;
use vett_core::event::Event;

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
    // Subscribe before reading the backlog (or the tail position) so nothing falls between.
    let rx = s.bus.subscribe();
    let requested = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or(params.after);
    let tail = requested.is_none() && params.tail;
    let after = requested
        .or_else(|| tail.then(|| s.last_seq()))
        .unwrap_or(0);

    let backlog = s.events.since(after, REPLAY_LIMIT).await?;
    let truncated = backlog.len() >= REPLAY_LIMIT as usize;
    // A tail stream first says where it starts, so a client can resume from there.
    let head = tail.then(|| SseEvent::default().id(after.to_string()));
    let events = tokio_stream::iter(head)
        .chain(replay_then_live(backlog, rx, after, truncated).map(|e| frame(&e)));
    let events = futures::StreamExt::take_until(events, s.shutdown_requested());
    // Ending because of shutdown is announced, so clients know not to resume.
    let stopping = s.clone();
    let last = futures::StreamExt::filter_map(futures::stream::once(async {}), move |()| {
        std::future::ready(stopping.is_shutting_down().then(shutdown_frame))
    });
    let events = futures::StreamExt::chain(events, last).map(Ok);
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

fn shutdown_frame() -> SseEvent {
    SseEvent::default()
        .event(vett_api::routes::SHUTDOWN_EVENT)
        .data("{}")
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
    use vett_core::Timestamp;
    use vett_core::event::EventKind;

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
