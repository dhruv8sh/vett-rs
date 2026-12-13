//! Holds the sleep inhibitor as the work and the `power.keep_awake` setting say (see
//! [`crate::power`]). The daemon calls [`KeepAwakeService::tick`] about once a second with
//! the queue counts; helper calls are counted with [`KeepAwakeService::helpers`].

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::error::CoreResult;
use crate::event::{EventKind, NewEvent};
use crate::ports::{Clock, InhibitGuard, SleepInhibitor};
use crate::power::{
    Action, Busy, BusyCounter, BusyToken, KEEP_AWAKE_KEY, KeepAwake, KeepAwakeMode, KeepAwakeState,
};
use crate::services::events::EventLog;
use crate::services::settings::SettingsService;

struct Held {
    machine: KeepAwake,
    guard: Option<Box<dyn InhibitGuard>>,
    /// The mode an acquire failed in: not retried until the mode changes.
    failed_in: Option<KeepAwakeMode>,
    /// The state last announced with an event.
    announced: KeepAwakeState,
}

pub struct KeepAwakeService {
    inhibitor: Arc<dyn SleepInhibitor>,
    settings: Arc<SettingsService>,
    clock: Arc<dyn Clock>,
    events: Arc<EventLog>,
    helpers: Arc<BusyCounter>,
    held: futures::lock::Mutex<Held>,
}

impl KeepAwakeService {
    pub fn new(
        inhibitor: Arc<dyn SleepInhibitor>,
        settings: Arc<SettingsService>,
        clock: Arc<dyn Clock>,
        events: Arc<EventLog>,
        debounce: Duration,
    ) -> Self {
        let machine = KeepAwake::new(debounce);
        let announced = machine.state();
        Self {
            inhibitor,
            settings,
            clock,
            events,
            helpers: Arc::new(BusyCounter::default()),
            held: futures::lock::Mutex::new(Held {
                machine,
                guard: None,
                failed_in: None,
                announced,
            }),
        }
    }

    /// Counts one agent helper call as busy work until the token is dropped.
    /// Agent helper calls in flight.
    pub fn helper_count(&self) -> usize {
        self.helpers.count()
    }

    pub fn helper_call(&self) -> BusyToken {
        self.helpers.enter()
    }

    /// The configured mode; the default when it cannot be read.
    pub async fn mode(&self) -> KeepAwakeMode {
        self.settings
            .value(None, KEEP_AWAKE_KEY)
            .await
            .ok()
            .and_then(|r| r.value.as_str().and_then(KeepAwakeMode::parse))
            .unwrap_or_default()
    }

    pub async fn state(&self) -> KeepAwakeState {
        self.held.lock().await.machine.state()
    }

    /// Advances with the queue counts in `busy` (helper calls are added here), takes or
    /// releases the inhibitor and emits `power.keep_awake` when it was taken or released.
    /// `Err` when the inhibitor could not be taken (reported once per mode) or the event not
    /// stored; the state is updated either way.
    pub async fn tick(&self, mut busy: Busy) -> CoreResult<KeepAwakeState> {
        busy.helpers = self.helpers.count();
        let mode = self.mode().await;
        let mut held = self.held.lock().await;
        if held.failed_in.is_some_and(|m| m != mode) {
            held.failed_in = None;
        }
        let mut error = None;
        if held.failed_in.is_none() {
            match held.machine.step(self.clock.now(), mode, &busy) {
                Some(Action::Acquire(reason)) => match self.inhibitor.acquire(&reason) {
                    Ok(guard) => held.guard = Some(guard),
                    Err(e) => {
                        held.machine.acquire_failed();
                        held.failed_in = Some(mode);
                        error = Some(e.into());
                    }
                },
                Some(Action::Release) => {
                    if let Some(guard) = held.guard.take() {
                        guard.release();
                    }
                }
                None => {}
            }
        }
        let state = held.machine.state();
        let changed = state.active != held.announced.active || state.mode != held.announced.mode;
        if changed {
            held.announced = state.clone();
        }
        drop(held);
        if changed {
            self.events
                .emit(NewEvent {
                    kind: EventKind::KeepAwakeChanged,
                    project: None,
                    payload: json!({
                        "mode": state.mode.as_str(),
                        "active": state.active,
                        "reason": state.reason,
                    }),
                })
                .await?;
        }
        match error {
            Some(e) => Err(e),
            None => Ok(state),
        }
    }

    /// Releases the inhibitor (the daemon is stopping).
    pub async fn release(&self) {
        let mut held = self.held.lock().await;
        if let Some(guard) = held.guard.take() {
            guard.release();
        }
        held.machine
            .step(self.clock.now(), KeepAwakeMode::Off, &Busy::default());
    }
}
