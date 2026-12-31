//! What a package keeps of the components it draws, between their frames.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::drawing::Picture;
use crate::protocol::{Error, FrameReply, FrameRequest, Surface, ViewContext};
use crate::runtime::{Host, Package, lock};

/// A component nobody asked for this long is forgotten.
const FORGET: Duration = Duration::from_secs(5 * 60);

/// The app window, the page and the component in it.
type Key = (String, String, String);

#[derive(Default)]
pub(crate) struct Frames(Mutex<HashMap<Key, Arc<Mutex<Held>>>>);

struct Held {
    used: Instant,
    kept: Kept,
}

/// Dropped when a frame fails half way, so that the next starts clean.
#[derive(Default)]
struct Kept {
    /// The page as the app last sent it.
    view: Option<ViewContext>,
    /// What the app has, and its number.
    last: String,
    number: u64,
    #[cfg(feature = "egui")]
    ctx: Option<egui::Context>,
    #[cfg_attr(not(feature = "ratatui"), allow(dead_code))]
    memory: Map<String, Value>,
}

impl Frames {
    fn held(&self, req: &FrameRequest) -> Arc<Mutex<Held>> {
        let mut all = lock(&self.0);
        let now = Instant::now();
        // One in use is locked, and not old.
        all.retain(|_, h| {
            h.try_lock()
                .map_or(true, |h| now.duration_since(h.used) < FORGET)
        });
        let key = (req.instance.clone(), req.tab.clone(), req.id.clone());
        let new = || {
            Arc::new(Mutex::new(Held {
                used: now,
                kept: Kept::default(),
            }))
        };
        all.entry(key).or_insert_with(new).clone()
    }

    pub(crate) fn draw(
        &self,
        package: &(impl Package + ?Sized),
        host: &Host,
        mut req: FrameRequest,
    ) -> Result<FrameReply, Error> {
        let held = self.held(&req);
        let mut held = lock(&held);
        held.used = Instant::now();
        // Put back only once the frame is done.
        let mut kept = std::mem::take(&mut held.kept);
        let number = kept.number;
        if let Some(view) = req.view.take() {
            kept.view = Some(view);
        }
        let Some(view) = kept.view.take() else {
            return Err(Error::new("no_view", "the page has to be sent again"));
        };
        let (picture, mut reply) = match req.surface {
            Surface::Gui | Surface::Mobile => on_desktop(package, host, &req, &view, &mut kept)?,
            Surface::Tui => in_terminal(package, host, &req, &view, &mut kept)?,
        };
        let text = picture.write().map_err(Error::failed)?;
        kept.view = Some(view);
        if text == kept.last && req.have == number && number > 0 {
            reply.number = number;
        } else {
            reply.number = number + 1;
            reply.picture = Some(text.clone());
            (kept.last, kept.number) = (text, reply.number);
        }
        held.used = Instant::now();
        held.kept = kept;
        Ok(reply)
    }
}

#[cfg(feature = "egui")]
fn on_desktop(
    package: &(impl Package + ?Sized),
    host: &Host,
    req: &FrameRequest,
    view: &ViewContext,
    kept: &mut Kept,
) -> Result<(Picture, FrameReply), Error> {
    let ctx = kept.ctx.get_or_insert_with(crate::gui::context).clone();
    crate::gui::frame(&ctx, req, |ui| package.component(host, &req.id, view, ui))
}

#[cfg(not(feature = "egui"))]
fn on_desktop(
    _: &(impl Package + ?Sized),
    _: &Host,
    req: &FrameRequest,
    _: &ViewContext,
    _: &mut Kept,
) -> Result<(Picture, FrameReply), Error> {
    Err(nothing(&req.id, "the desktop"))
}

#[cfg(feature = "ratatui")]
fn in_terminal(
    package: &(impl Package + ?Sized),
    host: &Host,
    req: &FrameRequest,
    view: &ViewContext,
    kept: &mut Kept,
) -> Result<(Picture, FrameReply), Error> {
    crate::tui::frame(&mut kept.memory, req, |cells| {
        package.cells(host, &req.id, view, cells)
    })
}

#[cfg(not(feature = "ratatui"))]
fn in_terminal(
    _: &(impl Package + ?Sized),
    _: &Host,
    req: &FrameRequest,
    _: &ViewContext,
    _: &mut Kept,
) -> Result<(Picture, FrameReply), Error> {
    Err(nothing(&req.id, "the terminal"))
}

pub(crate) fn nothing(id: &str, place: &str) -> Error {
    Error::new(
        "unknown_method",
        format!("the package has no component `{id}` for {place}"),
    )
}
