//! The components packages draw: the last picture of each, and the asking for the next. The
//! app draws what is there and never waits; [`Components::on_change`] says when to look
//! again.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer};
use serde_json::{Value as Json, json};
use tokio::sync::mpsc::UnboundedSender;
use vett_api::drawing::Picture;
use vett_api::{
    ErrorBody, ErrorCode, FrameEvent, FrameReply, FrameRequest, Size, Surface, ViewContext,
};
use vett_protocol::TabId;

use crate::remote::ViewEvent;

/// The least time between two frames nobody's input asked for.
pub const MIN_REPAINT: Duration = Duration::from_millis(16);
/// Input kept for a component that does not answer; the oldest goes.
const MAX_QUEUED: usize = 256;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a component is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub size: Size,
    /// Pixels per point.
    pub scale: f32,
    /// The keyboard goes to it.
    pub focused: bool,
}

/// What to draw for a component.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    pub picture: Option<Arc<Picture>>,
    /// Why the last frame failed. The picture is then the one before.
    pub error: Option<String>,
    /// The pointer over it: `hand`, `text`, ... or nothing.
    pub cursor: String,
    /// It is being typed in.
    pub wants_keys: bool,
}

/// The effects of a component, once the rows an action takes are filled in.
pub type Fill = Arc<dyn Fn(&ViewContext, Json) -> Json + Send + Sync>;

struct Page {
    /// Changes with what is on the page.
    key: String,
    version: u64,
    view: Arc<ViewContext>,
    fill: Fill,
}

#[derive(Default)]
struct Item {
    shown: Shown,
    number: u64,
    queue: Vec<FrameEvent>,
    place: Option<Place>,
    /// The page's version and place the last frame was asked for.
    asked: Option<(u64, Place)>,
    /// The page's version the package has.
    sent: Option<u64>,
    due: Option<Instant>,
    in_flight: bool,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Makes a frame: asks the daemon, or in tests a package in the same process.
pub type Ask = Arc<
    dyn Fn(FrameRequest) -> Pin<Box<dyn Future<Output = Result<FrameReply, ErrorBody>> + Send>>
        + Send
        + Sync,
>;

struct Inner {
    make: Ask,
    surface: Surface,
    instance: String,
    started: Instant,
    events: UnboundedSender<ViewEvent>,
    wake: Mutex<Option<Wake>>,
    pages: Mutex<HashMap<String, Page>>,
    items: Mutex<HashMap<(String, String), Item>>,
}

/// Cheap to clone. Its calls return at once; they must be made within a tokio runtime, or
/// after one was given with [`Components::on`].
#[derive(Clone)]
pub struct Components {
    inner: Arc<Inner>,
    runtime: Option<tokio::runtime::Handle>,
}

impl PartialEq for Components {
    /// Whether they are the same ones.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl std::fmt::Debug for Components {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Components")
    }
}

/// Adds `event` to what waits, as one with what it continues.
fn queue(all: &mut Vec<FrameEvent>, event: FrameEvent) {
    match (all.last_mut(), &event) {
        (Some(last @ FrameEvent::Move { .. }), FrameEvent::Move { .. }) => *last = event,
        (
            Some(FrameEvent::Wheel { dx, dy, mods }),
            FrameEvent::Wheel {
                dx: more_x,
                dy: more_y,
                mods: now,
            },
        ) if mods == now => {
            *dx += more_x;
            *dy += more_y;
        }
        _ => all.push(event),
    }
    if all.len() > MAX_QUEUED {
        all.remove(0);
    }
}

impl Components {
    pub fn new(surface: Surface, events: UnboundedSender<ViewEvent>, make: Ask) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            inner: Arc::new(Inner {
                make,
                surface,
                instance: format!("{}-{}", std::process::id(), now.as_nanos()),
                started: Instant::now(),
                events,
                wake: Mutex::new(None),
                pages: Mutex::default(),
                items: Mutex::default(),
            }),
            runtime: None,
        }
    }

    /// The same components, for a thread outside `runtime`.
    #[must_use]
    pub fn on(&self, runtime: tokio::runtime::Handle) -> Self {
        Self {
            runtime: Some(runtime),
            ..self.clone()
        }
    }

    /// Calls `wake` whenever a component has something new to draw, from any thread, in place
    /// of sending [`ViewEvent::Drawn`].
    pub fn on_change(&self, wake: impl Fn() + Send + Sync + 'static) {
        *lock(&self.inner.wake) = Some(Arc::new(wake));
    }

    /// The page `tab` as it is now; `key` tells whether it changed. `fill` completes the
    /// effects its components answer with.
    pub fn page(&self, tab: &str, key: &str, view: &ViewContext, fill: Fill) {
        let mut pages = lock(&self.inner.pages);
        let version = match pages.get(tab) {
            Some(p) if p.key == key => return,
            p => p.map_or(1, |p| p.version + 1),
        };
        let page = Page {
            key: key.to_owned(),
            version,
            view: Arc::new(view.clone()),
            fill,
        };
        pages.insert(tab.to_owned(), page);
    }

    /// The packages changed: every component is asked for again.
    pub(crate) fn reset(&self) {
        for item in lock(&self.inner.items).values_mut() {
            (item.asked, item.sent, item.shown.error) = (None, None, None);
        }
        self.wake();
    }

    fn wake(&self) {
        let wake = lock(&self.inner.wake).clone();
        match wake {
            Some(wake) => wake(),
            None => drop(self.inner.events.send(ViewEvent::Drawn)),
        }
    }

    /// What there is of component `id` of `tab`, and asks for a newer frame when its page,
    /// its place or the time call for one.
    pub fn show(&self, tab: &str, id: &str, place: Place) -> Shown {
        let key = (tab.to_owned(), id.to_owned());
        let shown = {
            let mut items = lock(&self.inner.items);
            let item = items.entry(key.clone()).or_default();
            item.place = Some(place);
            item.shown.clone()
        };
        self.ask(key);
        shown
    }

    /// Whether component `id` of `tab` is being typed in.
    pub fn wants_keys(&self, tab: &str, id: &str) -> bool {
        let key = (tab.to_owned(), id.to_owned());
        let items = lock(&self.inner.items);
        items.get(&key).is_some_and(|i| i.shown.wants_keys)
    }

    /// Passes `event` on to a component. Until it was shown once, there is nothing to press.
    pub fn send(&self, tab: &str, id: &str, event: FrameEvent) {
        let key = (tab.to_owned(), id.to_owned());
        {
            let mut items = lock(&self.inner.items);
            let Some(item) = items.get_mut(&key) else {
                return;
            };
            queue(&mut item.queue, event);
        }
        self.ask(key);
    }

    /// Asks for a frame if there is reason to and none is on its way.
    fn ask(&self, key: (String, String)) {
        let Some((req, version)) = self.next(&key, false) else {
            return;
        };
        let me = self.clone();
        let work = async move { me.run(key, req, version).await };
        match &self.runtime {
            Some(rt) => drop(rt.spawn(work)),
            None => drop(tokio::spawn(work)),
        }
    }

    /// The request to make now, and the page's version. `again`: the last one was refused
    /// for want of the page.
    fn next(&self, key: &(String, String), again: bool) -> Option<(FrameRequest, u64)> {
        let pages = lock(&self.inner.pages);
        let page = pages.get(&key.0)?;
        let mut items = lock(&self.inner.items);
        let item = items.get_mut(key)?;
        let place = item.place?;
        let now = Instant::now();
        let due = item.due.is_some_and(|due| due <= now);
        let changed = item.asked != Some((page.version, place));
        if item.in_flight || !(again || due || changed || !item.queue.is_empty()) {
            return None;
        }
        item.in_flight = true;
        item.asked = Some((page.version, place));
        if due {
            item.due = None;
        }
        let view = (item.sent != Some(page.version)).then(|| (*page.view).clone());
        let req = FrameRequest {
            tab: key.0.clone(),
            instance: self.inner.instance.clone(),
            id: key.1.clone(),
            surface: self.inner.surface,
            view,
            size: place.size,
            scale: place.scale,
            time: self.inner.started.elapsed().as_secs_f64(),
            focused: place.focused,
            have: item.number,
            events: std::mem::take(&mut item.queue),
        };
        Some((req, page.version))
    }

    /// Makes `req`, then what piled up meanwhile.
    async fn run(self, key: (String, String), mut req: FrameRequest, mut version: u64) {
        loop {
            let mut again = false;
            match (self.inner.make)(req.clone()).await {
                Ok(reply) => self.take(&key, version, reply),
                Err(e) if e.code == ErrorCode::Conflict && req.view.is_none() => {
                    // The package forgot the page: once more, with it and the same input.
                    again = true;
                    if let Some(item) = lock(&self.inner.items).get_mut(&key) {
                        item.sent = None;
                        let later = std::mem::take(&mut item.queue);
                        item.queue = std::mem::take(&mut req.events);
                        item.queue.extend(later);
                    }
                }
                Err(e) => {
                    if let Some(item) = lock(&self.inner.items).get_mut(&key) {
                        item.sent = None;
                        item.shown.error = Some(e.message);
                        item.shown.wants_keys = false;
                    }
                }
            }
            if let Some(item) = lock(&self.inner.items).get_mut(&key) {
                item.in_flight = false;
            }
            self.wake();
            match self.next(&key, again) {
                Some(next) => (req, version) = next,
                None => return,
            }
        }
    }

    fn take(&self, key: &(String, String), version: u64, reply: FrameReply) {
        let picture = reply.picture.as_deref().map(Picture::read).transpose();
        {
            let mut items = lock(&self.inner.items);
            let Some(item) = items.get_mut(key) else {
                return;
            };
            item.sent = Some(version);
            item.shown.error = None;
            match picture {
                Ok(Some(p)) => {
                    item.shown.picture = Some(Arc::new(p));
                    item.number = reply.number;
                }
                Ok(None) => {}
                Err(why) => {
                    item.shown.error = Some(why);
                    item.number = 0;
                }
            }
            item.shown.cursor = reply.cursor;
            item.shown.wants_keys = reply.wants_keys;
            item.due = None;
            if let Some(after) = reply.repaint_after {
                let after = Duration::try_from_secs_f32(after).unwrap_or(MIN_REPAINT);
                let after = after.max(MIN_REPAINT);
                item.due = Instant::now().checked_add(after);
                let me = self.clone();
                // Only wakes the app: one that shows something else by then asks nothing.
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    me.wake();
                });
            }
        }
        self.effects(key, reply.effects, reply.copy, reply.open_url);
    }

    fn effects(
        &self,
        key: &(String, String),
        effects: Json,
        copy: Option<String>,
        open_url: Option<String>,
    ) {
        let mut out = {
            let pages = lock(&self.inner.pages);
            match pages.get(&key.0) {
                Some(page) if !effects.is_null() => (page.fill)(&page.view, effects),
                _ => effects,
            }
        };
        for (name, value) in [("copy", copy), ("open_url", open_url)] {
            let Some(value) = value else { continue };
            if out.is_null() {
                out = json!({});
            }
            out[name] = value.into();
        }
        if !out.is_null() {
            let _ = self.inner.events.send(ViewEvent::Effects {
                tab: TabId::from(key.0.clone()),
                key: None,
                out,
            });
        }
    }
}

/// Keys one component may take.
const MAX_KEYS: usize = 64;

/// Deserializes the keys a component takes.
pub fn component_keys<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let keys = Vec::<String>::deserialize(d)?;
    if keys.len() > MAX_KEYS {
        return Err(serde::de::Error::custom(format!(
            "a component takes at most {MAX_KEYS} keys"
        )));
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vett_api::Mods;

    #[test]
    fn waiting_input_is_merged_where_it_continues() {
        let mut all = Vec::new();
        let wheel = |dy| FrameEvent::Wheel {
            dx: 0.0,
            dy,
            mods: Mods::default(),
        };
        let at = |x| FrameEvent::Move { x, y: 0.0 };
        for e in [at(1.0), at(2.0), wheel(1.0), wheel(2.0), at(3.0)] {
            queue(&mut all, e);
        }
        assert_eq!(all, [at(2.0), wheel(3.0), at(3.0)]);
        // Zooming is not scrolling.
        let zoom = FrameEvent::Wheel {
            dx: 0.0,
            dy: 1.0,
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        };
        let mut all = vec![wheel(1.0)];
        queue(&mut all, zoom);
        assert_eq!(all.len(), 2);
        let key = |i: usize| FrameEvent::Text {
            text: i.to_string(),
        };
        let mut all = Vec::new();
        (0..=MAX_QUEUED).for_each(|i| queue(&mut all, key(i)));
        assert_eq!((all.len(), &all[0]), (MAX_QUEUED, &key(1)));
    }
}
