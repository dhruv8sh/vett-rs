use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::broadcast;
use vett_core::event::Event;
use vett_core::ports::Publisher;

/// Fans persisted events out to live subscribers (SSE clients). Slow subscribers may lag;
/// they recover through the event log using `Last-Event-ID`.
pub struct BroadcastPublisher {
    pub tx: broadcast::Sender<Event>,
    /// The highest `seq` published so far: where a `tail=true` stream starts.
    pub last_seq: Arc<AtomicU64>,
}

impl Publisher for BroadcastPublisher {
    fn publish(&self, event: &Event) {
        self.last_seq.fetch_max(event.seq, Ordering::SeqCst);
        // An error only means nobody is subscribed right now.
        let _ = self.tx.send(event.clone());
    }
}
