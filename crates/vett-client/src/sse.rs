use std::pin::Pin;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::{Stream, StreamExt};
use hyper::body::Frame;
use serde::de::DeserializeOwned;
use vett_api::EventDto;
use vett_api::routes::SHUTDOWN_EVENT;
use vett_api::trace::{TraceKind, TraceSource};

use crate::{Client, ClientError};

pub type EventStream = Pin<Box<dyn Stream<Item = Result<EventDto, ClientError>> + Send>>;
pub(crate) type Frames = Pin<Box<dyn Stream<Item = Result<Frame<Bytes>, hyper::Error>> + Send>>;
pub(crate) type Blocks = Pin<Box<dyn Stream<Item = Block> + Send>>;

/// Where an event stream starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    /// Only events newer than the newest one when the stream opens.
    Now,
    /// Events with a `seq` greater than this.
    After(u64),
}

/// How long a resuming stream keeps trying to reconnect without making progress.
const RESUME_BUDGET: Duration = Duration::from_secs(5);
const FIRST_BACKOFF: Duration = Duration::from_millis(100);
const MAX_BACKOFF: Duration = Duration::from_secs(1);

/// One parsed SSE block.
pub(crate) enum Block {
    Event(EventDto),
    /// An `id:`-only block: where a `tail` stream starts.
    Id(u64),
    /// The daemon is shutting down; do not resume.
    Shutdown,
    Bad(ClientError),
}

/// Parses SSE blocks. Ends at end of body or on a transport error (both mean "resume").
pub(crate) fn blocks(frames: Frames) -> Blocks {
    Box::pin(futures::stream::unfold(
        (frames, Vec::<u8>::new()),
        |(mut frames, mut buf)| async move {
            loop {
                if let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
                    let block: Vec<u8> = buf.drain(..end + 2).collect();
                    if let Some(item) = parse_block(&String::from_utf8_lossy(&block)) {
                        return Some((item, (frames, buf)));
                    }
                    continue;
                }
                match frames.next().await {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            buf.extend_from_slice(&data);
                        }
                    }
                    Some(Err(_)) | None => return None,
                }
            }
        },
    ))
}

/// Parses SSE blocks into typed JSON payloads `T`, ignoring comment-only/keepalive frames.
pub(crate) fn json_blocks<T: DeserializeOwned + Send + 'static>(
    frames: Frames,
) -> Pin<Box<dyn Stream<Item = Result<T, ClientError>> + Send>> {
    Box::pin(futures::stream::unfold(
        (frames, Vec::<u8>::new()),
        |(mut frames, mut buf)| async move {
            loop {
                if let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
                    let block: Vec<u8> = buf.drain(..end + 2).collect();
                    let text = String::from_utf8_lossy(&block);
                    let data: Vec<&str> = field(&text, "data").collect();
                    if data.is_empty() {
                        continue;
                    }
                    let item = serde_json::from_str::<T>(&data.join("\n"))
                        .map_err(|e| ClientError::Protocol(format!("bad stream frame: {e}")));
                    return Some((item, (frames, buf)));
                }
                match frames.next().await {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            buf.extend_from_slice(&data);
                        }
                    }
                    Some(Err(e)) => {
                        return Some((
                            Err(ClientError::Protocol(format!("stream read error: {e}"))),
                            (frames, buf),
                        ));
                    }
                    None => return None,
                }
            }
        },
    ))
}

/// Returns `None` for blocks that carry nothing (comments such as keep-alives).
fn parse_block(block: &str) -> Option<Block> {
    let field = |name: &'static str| field(block, name);
    if field("event").any(|e| e == SHUTDOWN_EVENT) {
        return Some(Block::Shutdown);
    }
    let data: Vec<&str> = field("data").collect();
    if data.is_empty() {
        return field("id").last()?.trim().parse().ok().map(Block::Id);
    }
    Some(match serde_json::from_str(&data.join("\n")) {
        Ok(event) => Block::Event(event),
        Err(e) => Block::Bad(ClientError::Protocol(format!("bad event: {e}"))),
    })
}

/// Values of SSE field `name` in `block`, in order.
fn field<'a>(block: &'a str, name: &'static str) -> impl Iterator<Item = &'a str> {
    block
        .lines()
        .filter_map(move |l| l.strip_prefix(name)?.strip_prefix(':'))
        .map(|v| v.strip_prefix(' ').unwrap_or(v))
}

struct Resume {
    client: Client,
    current: Option<Blocks>,
    /// The newest `seq` seen (or the start position); reconnects continue after it.
    last: Option<u64>,
    /// Set while reconnecting without progress; giving up once it passes.
    give_up_at: Option<Instant>,
    /// Delay before the next reconnect; zero right after progress.
    backoff: Duration,
    done: bool,
}

/// Events from `first`, reconnecting through `client` (which must not autostart a daemon)
/// whenever the stream ends without the daemon's shutdown frame. Duplicates are dropped by
/// `seq`. Ends after the shutdown frame, or with `DaemonUnavailable` once reconnecting has
/// made no progress for [`RESUME_BUDGET`].
pub(crate) fn resuming(client: Client, first: Blocks, since: Since) -> EventStream {
    let state = Resume {
        client,
        current: Some(first),
        last: match since {
            Since::Now => None,
            Since::After(seq) => Some(seq),
        },
        give_up_at: None,
        backoff: Duration::ZERO,
        done: false,
    };
    Box::pin(futures::stream::unfold(state, |mut s| async move {
        loop {
            if s.done {
                return None;
            }
            let Some(current) = s.current.as_mut() else {
                match reconnect(&mut s).await {
                    Ok(blocks) => s.current = Some(blocks),
                    Err(e) => {
                        s.done = true;
                        return Some((Err(e), s));
                    }
                }
                continue;
            };
            match current.next().await {
                Some(Block::Event(event)) => {
                    if s.last.is_some_and(|last| event.seq <= last) {
                        continue;
                    }
                    s.last = Some(event.seq);
                    s.give_up_at = None;
                    s.backoff = Duration::ZERO;
                    s.client.record_trace(
                        TraceSource::Sse,
                        TraceKind::Sse {
                            event: event.kind.clone(),
                            detail: Some(format!("seq={}", event.seq)),
                        },
                    );
                    return Some((Ok(event), s));
                }
                Some(Block::Id(seq)) => {
                    s.last = Some(s.last.map_or(seq, |last| last.max(seq)));
                }
                Some(Block::Shutdown) => return None,
                Some(Block::Bad(e)) => return Some((Err(e), s)),
                None => s.current = None,
            }
        }
    }))
}

/// Reopens the stream after `s.last`. The first attempt after progress is immediate; later
/// ones back off, and all of them stop at `give_up_at`.
async fn reconnect(s: &mut Resume) -> Result<Blocks, ClientError> {
    let give_up_at = *s
        .give_up_at
        .get_or_insert_with(|| Instant::now() + RESUME_BUDGET);
    let mut last_err = None;
    loop {
        if !s.backoff.is_zero() {
            if Instant::now() + s.backoff >= give_up_at {
                return Err(last_err.unwrap_or_else(|| {
                    s.client
                        .unavailable("the event stream keeps ending without delivering events")
                }));
            }
            tokio::time::sleep(s.backoff).await;
        }
        s.backoff = (s.backoff * 2).clamp(FIRST_BACKOFF, MAX_BACKOFF);
        match s
            .client
            .open_events(s.last.map_or(Since::Now, Since::After))
            .await
        {
            Ok(blocks) => return Ok(blocks),
            Err(e) => last_err = Some(e),
        }
    }
}
