use tokio::sync::broadcast;
use trd_core::event::Event;
use trd_core::ports::Publisher;

/// Fans persisted events out to live subscribers (SSE clients). Slow subscribers may lag;
/// they recover through the event log using `Last-Event-ID`.
pub struct BroadcastPublisher(pub broadcast::Sender<Event>);

impl Publisher for BroadcastPublisher {
    fn publish(&self, event: &Event) {
        // An error only means nobody is subscribed right now.
        let _ = self.0.send(event.clone());
    }
}
