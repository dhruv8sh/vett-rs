//! One module per tab. Each view module provides (as plain functions, dispatched here by
//! [`ViewId`]):
//!
//! - a `…State` struct in [`App`] for its selection/focus,
//! - `SHOWN`: the [`Resource`]s it displays (fetched while it is open, refreshed by `r`),
//! - `KEYS`: its own keys for the help overlay,
//! - `on_key`: view keys, returning `None` to fall through to the global keys,
//! - `nav`: cursor movement (j/k/g/G/arrows),
//! - `draw`.

pub mod builds;
pub mod dashboard;
pub mod prs;
pub mod reviews;
pub mod tasks;

use crossterm::event::KeyEvent;
use ratatui::Frame;
use ratatui::layout::Rect;

use crate::app::{App, ViewId};
use crate::effect::Effect;
use crate::msg::Resource;
use crate::widgets::Nav;

/// The resources `view` shows.
pub fn shown(view: ViewId) -> &'static [Resource] {
    match view {
        ViewId::Dashboard => dashboard::SHOWN,
        ViewId::Reviews => reviews::SHOWN,
        ViewId::Prs => prs::SHOWN,
        ViewId::Builds => builds::SHOWN,
        ViewId::Tasks => tasks::SHOWN,
    }
}

/// `(key, what it does)` for the help overlay.
pub fn keys(view: ViewId) -> &'static [(&'static str, &'static str)] {
    match view {
        ViewId::Dashboard => dashboard::KEYS,
        ViewId::Reviews => reviews::KEYS,
        ViewId::Prs => prs::KEYS,
        ViewId::Builds => builds::KEYS,
        ViewId::Tasks => tasks::KEYS,
    }
}

/// Keys of the current view; `None` when it does not handle `key`.
pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    match app.view {
        ViewId::Reviews => reviews::on_key(app, key),
        ViewId::Prs => prs::on_key(app, key),
        ViewId::Builds => builds::on_key(app, key),
        ViewId::Dashboard | ViewId::Tasks => None,
    }
}

pub fn nav(app: &mut App, nav: Nav) {
    match app.view {
        ViewId::Dashboard => {}
        ViewId::Reviews => reviews::nav(app, nav),
        ViewId::Prs => prs::nav(app, nav),
        ViewId::Builds => builds::nav(app, nav),
        ViewId::Tasks => tasks::nav(app, nav),
    }
}

/// Fresh data arrived: keep selections in bounds.
pub fn on_loaded(app: &mut App, resource: Resource) {
    match resource {
        Resource::Builds => builds::on_loaded(app),
        Resource::Tasks => tasks::on_loaded(app),
        Resource::MyPrs | Resource::ReviewRequests => prs::on_loaded(app),
        Resource::Status | Resource::Reviews => {}
    }
    reviews::on_loaded(app, resource);
}

/// Per-view polling after every message (e.g. the selected build's log).
pub fn poll(app: &mut App) -> Vec<Effect> {
    match app.view {
        ViewId::Builds => builds::poll(app),
        ViewId::Reviews => reviews::poll(app),
        _ => Vec::new(),
    }
}

/// An `Effect::Suspend` with this `tag` finished successfully.
pub fn on_resumed(app: &mut App, tag: &str) -> Vec<Effect> {
    reviews::on_resumed(app, tag)
}

/// An `Effect::Edit` with this `tag` returned `text`.
pub fn on_edited(app: &mut App, tag: &str, text: &str) -> Vec<Effect> {
    reviews::on_edited(app, tag, text)
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    match app.view {
        ViewId::Dashboard => dashboard::draw(app, frame, area),
        ViewId::Reviews => reviews::draw(app, frame, area),
        ViewId::Prs => prs::draw(app, frame, area),
        ViewId::Builds => builds::draw(app, frame, area),
        ViewId::Tasks => tasks::draw(app, frame, area),
    }
}
