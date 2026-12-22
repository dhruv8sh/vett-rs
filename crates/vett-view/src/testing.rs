//! Package views made of plain functions, for tests of hosts and shells.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value as Json;
use vett_engine::PrimError;
use vett_protocol::{Surface, TabId, TabInfo};

use crate::{KeyText, Scope, View, ViewFuture, ViewHost, ViewInput, ViewSource};

/// What a view function returns.
pub type Answer = Result<Json, PrimError>;

/// A [`View`] made of plain functions.
#[derive(Debug, Clone)]
pub struct Fake {
    pub name: String,
    pub keys: BTreeMap<String, KeyText>,
    pub init: fn(&TabInfo) -> Answer,
    pub render: fn(&ViewInput<'_>) -> Answer,
    pub key: fn(&str, &ViewInput<'_>) -> Answer,
    pub on_result: fn(&ViewInput<'_>, &Json) -> Answer,
}

impl Fake {
    /// A view that only draws.
    pub fn new(render: fn(&ViewInput<'_>) -> Answer) -> Fake {
        Fake {
            name: "fake".into(),
            keys: BTreeMap::new(),
            init: |_| Ok(Json::Null),
            render,
            key: |_, _| Ok(Json::Null),
            on_result: |_, _| Ok(Json::Null),
        }
    }

    /// Binds `keys` as `(key, help)`; an empty help is none.
    #[must_use]
    pub fn keys(mut self, keys: &[(&str, &str)], run: fn(&str, &ViewInput<'_>) -> Answer) -> Fake {
        self.keys = keys
            .iter()
            .map(|(k, help)| {
                let text = KeyText {
                    help: (!help.is_empty()).then(|| (*help).to_owned()),
                    short: None,
                    scope: Scope::Package,
                };
                ((*k).to_owned(), text)
            })
            .collect();
        self.key = run;
        self
    }
}

impl View for Fake {
    fn name(&self) -> &str {
        &self.name
    }
    fn keys(&self) -> &BTreeMap<String, KeyText> {
        &self.keys
    }
    fn init<'a>(&'a self, info: &'a TabInfo) -> ViewFuture<'a> {
        Box::pin(std::future::ready((self.init)(info)))
    }
    fn render<'a>(&'a self, input: ViewInput<'a>) -> ViewFuture<'a> {
        Box::pin(std::future::ready((self.render)(&input)))
    }
    fn key<'a>(&'a self, key: &'a str, input: ViewInput<'a>) -> ViewFuture<'a> {
        Box::pin(std::future::ready((self.key)(key, &input)))
    }
    fn on_result<'a>(&'a self, input: ViewInput<'a>, result: &'a Json) -> ViewFuture<'a> {
        Box::pin(std::future::ready((self.on_result)(&input, result)))
    }
}

/// A [`ViewSource`] of [`Fake`] views by tab id, for one surface.
#[derive(Debug, Clone)]
pub struct Views {
    surface: Surface,
    views: BTreeMap<String, Arc<Fake>>,
}

impl Views {
    pub fn new(surface: Surface) -> Views {
        Views {
            surface,
            views: BTreeMap::new(),
        }
    }

    /// Draws the tab `tab` with `view`, named `<tab>.<surface>`.
    #[must_use]
    pub fn with(mut self, tab: &str, mut view: Fake) -> Views {
        let surface = match self.surface {
            Surface::Tui => "tui",
            _ => "gui",
        };
        view.name = format!("{tab}.{surface}");
        self.views.insert(tab.to_owned(), Arc::new(view));
        self
    }

    /// A host drawing these views.
    pub fn host(&self) -> ViewHost {
        ViewHost::with_source(self.surface.clone(), Arc::new(self.clone()))
    }
}

impl ViewSource for Views {
    fn view(&self, tab: &TabId, surface: &Surface) -> Option<Arc<dyn View>> {
        let view = self
            .views
            .get(&tab.0)
            .filter(|_| *surface == self.surface)?;
        Some(view.clone())
    }
}
