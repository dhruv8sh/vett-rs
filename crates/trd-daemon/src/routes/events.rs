use std::convert::Infallible;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures::Stream;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use trd_api::EventsParams;
use trd_core::event::Event;

use crate::convert;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::state::AppState;

const REPLAY_LIMIT: u32 = 1000;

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
    let live = BroadcastStream::new(s.bus.subscribe());
    let backlog = s.events.since(after, REPLAY_LIMIT).await?;
    let replayed_up_to = backlog.last().map_or(after, |e| e.seq);

    let live = live.filter_map(move |item| item.ok().filter(|e: &Event| e.seq > replayed_up_to));
    let events = tokio_stream::iter(backlog)
        .chain(live)
        .map(|e| Ok(frame(&e)));
    let events = futures::StreamExt::take_until(events, s.shutdown_requested());
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

fn frame(e: &Event) -> SseEvent {
    SseEvent::default()
        .id(e.seq.to_string())
        .event(e.kind.as_str())
        .json_data(convert::event(e))
        .expect("EventDto serializes")
}
