use std::pin::Pin;

use bytes::Bytes;
use futures::{Stream, StreamExt};
use hyper::body::Frame;
use trd_api::EventDto;

use crate::ClientError;

pub type EventStream = Pin<Box<dyn Stream<Item = Result<EventDto, ClientError>> + Send>>;
type Frames = Pin<Box<dyn Stream<Item = Result<Frame<Bytes>, hyper::Error>> + Send>>;

pub(crate) fn events(frames: Frames) -> EventStream {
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
                    Some(Err(e)) => {
                        return Some((Err(ClientError::Protocol(e.to_string())), (frames, buf)));
                    }
                    None => return None,
                }
            }
        },
    ))
}

/// Returns `None` for blocks without data (comments such as keep-alives).
fn parse_block(block: &str) -> Option<Result<EventDto, ClientError>> {
    let data: Vec<&str> = block
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(|l| l.strip_prefix(' ').unwrap_or(l))
        .collect();
    if data.is_empty() {
        return None;
    }
    Some(
        serde_json::from_str(&data.join("\n"))
            .map_err(|e| ClientError::Protocol(format!("bad event: {e}"))),
    )
}
