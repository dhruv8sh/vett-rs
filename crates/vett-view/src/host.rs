//! The seam between a frontend and whatever runs package views.
//!
//! A package host implements [`ViewSource`] and hands it to [`ViewHost::with_source`]. It
//! receives plain data ([`ViewInput`]) and returns JSON: a widget tree from
//! [`View::render`], an effects object from [`View::key`] and [`View::on_result`] (see
//! [`Effect`](crate::Effect)). Without a source every tab uses the surface's
//! [`DefaultView`](crate::DefaultView).

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use vett_api::Input;
use vett_engine::PrimError;
use vett_protocol::{Diagnostic, Surface, TabId, TabInfo};

use crate::model::ViewModel;
use crate::view::{DefaultView, KeyText, TabView};

/// What a view is given to render, or to handle a key or a result.
#[derive(Debug)]
pub struct ViewInput<'a> {
    pub model: ViewModel<'a>,
    /// The instance's state: what [`View::init`] returned, replaced by `state` effects.
    pub state: &'a Json,
    /// The instance's form values: `{ <form id>: { <field>: value } }`.
    pub forms: &'a Json,
}

/// The answer of a view call.
pub type ViewFuture<'a> = Pin<Box<dyn Future<Output = Result<Json, PrimError>> + Send + 'a>>;

fn null<'a>() -> ViewFuture<'a> {
    Box::pin(std::future::ready(Ok(Json::Null)))
}

/// One package view of one tab on one surface.
///
/// The frontend awaits every call, so an implementation must bound each one (and answer
/// with a `Timeout` or `Budget` error) instead of hanging.
pub trait View: fmt::Debug + Send + Sync {
    /// Names the view in error messages.
    fn name(&self) -> &str;

    /// The keys the view binds, with their help texts.
    fn keys(&self) -> &BTreeMap<String, KeyText>;

    /// The initial state of a new instance; `null` keeps the empty object.
    fn init<'a>(&'a self, _info: &'a TabInfo) -> ViewFuture<'a> {
        null()
    }

    /// The widget tree.
    fn render<'a>(&'a self, input: ViewInput<'a>) -> ViewFuture<'a>;

    /// The effects of `key`, one of [`View::keys`].
    fn key<'a>(&'a self, key: &'a str, input: ViewInput<'a>) -> ViewFuture<'a>;

    /// The effects of the command `name`, asked for without a key (a package opened the
    /// tab).
    fn command<'a>(&'a self, _name: &'a str, _args: Json, _input: ViewInput<'a>) -> ViewFuture<'a> {
        null()
    }

    /// The effects of input on a canvas widget.
    fn input<'a>(&'a self, _event: &'a Input, _input: ViewInput<'a>) -> ViewFuture<'a> {
        null()
    }

    /// The effects of the end of an action the view started; `result` is
    /// `{ action, ok, value?, error? }`.
    fn on_result<'a>(&'a self, _input: ViewInput<'a>, _result: &'a Json) -> ViewFuture<'a> {
        null()
    }
}

/// The loaded packages' views.
pub trait ViewSource: fmt::Debug + Send + Sync {
    /// The view for `tab` on `surface`, when a package provides one.
    fn view(&self, tab: &TabId, surface: &Surface) -> Option<Arc<dyn View>>;

    /// Problems found loading the views.
    fn diagnostics(&self) -> Vec<Diagnostic> {
        Vec::new()
    }
}

/// A frontend's views for one surface. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ViewHost {
    surface: Surface,
    source: Option<Arc<dyn ViewSource>>,
}

impl ViewHost {
    /// A host without package views.
    pub fn new(surface: Surface) -> ViewHost {
        ViewHost {
            surface,
            source: None,
        }
    }

    pub fn with_source(surface: Surface, source: Arc<dyn ViewSource>) -> ViewHost {
        ViewHost {
            surface,
            source: Some(source),
        }
    }

    pub fn surface(&self) -> &Surface {
        &self.surface
    }

    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.source
            .as_ref()
            .map(|s| s.diagnostics())
            .unwrap_or_default()
    }

    /// Opens a new instance of `info`'s tab, running the view's `init`. Uses the surface's
    /// [`DefaultView`] when no package has a view for it. An `init` failure is reported by
    /// every [`TabView::render`] of the instance.
    pub async fn open<W>(&self, info: TabInfo) -> TabView<W>
    where
        W: DeserializeOwned + DefaultView,
    {
        let view = self
            .source
            .as_ref()
            .and_then(|s| s.view(&info.id, &self.surface));
        let mut v = TabView::new(view, info);
        v.init().await;
        v
    }
}
