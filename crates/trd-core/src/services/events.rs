use std::sync::Arc;

use crate::error::CoreResult;
use crate::event::{Event, NewEvent};
use crate::ports::{Clock, Publisher, Store};

/// Persists events, then hands them to the publisher (the daemon's broadcast bus).
pub struct EventLog {
    store: Arc<dyn Store>,
    clock: Arc<dyn Clock>,
    publisher: Arc<dyn Publisher>,
    /// Held from append to publish, so subscribers receive events in `seq` order.
    order: futures::lock::Mutex<()>,
}

impl EventLog {
    pub fn new(
        store: Arc<dyn Store>,
        clock: Arc<dyn Clock>,
        publisher: Arc<dyn Publisher>,
    ) -> Self {
        Self {
            store,
            clock,
            publisher,
            order: futures::lock::Mutex::new(()),
        }
    }

    pub async fn emit(&self, event: NewEvent) -> CoreResult<Event> {
        let _order = self.order.lock().await;
        let stored = self.store.append_event(self.clock.now(), &event).await?;
        self.publisher.publish(&stored);
        Ok(stored)
    }

    pub async fn since(&self, after_seq: u64, limit: u32) -> CoreResult<Vec<Event>> {
        Ok(self.store.events_since(after_seq, limit).await?)
    }
}
