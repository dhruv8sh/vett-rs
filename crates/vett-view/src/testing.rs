//! Package views made of plain functions, for tests of hosts and shells.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value as Json;
use vett_engine::PrimError;
use vett_protocol::{Catalogue, Schema, Surface, TabId, TabInfo};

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
                    from: None,
                    on_click: false,
                };
                ((*k).to_owned(), text)
            })
            .collect();
        self.key = run;
        self
    }

    /// Makes `key`, bound before, what a click on a row runs.
    #[must_use]
    pub fn on_click(mut self, key: &str) -> Fake {
        if let Some(text) = self.keys.get_mut(key) {
            text.on_click = true;
        }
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

/// Keys pressed one after another from the page `work`, and the page they end on. Every
/// surface's shell must agree, over [`walk_tabs`] drawn by [`walk_views`].
pub const WALKS: &[(&[&str], &str)] = &[
    (&[], "work"),
    (&["]"], "runs"),
    (&["]", "]"], "drafts"),
    (&["]", "["], "work"),
    // Past the last page is the next tab, before the first the last page of the previous.
    (&["]", "]", "]"], "alone"),
    (&["]", "]", "]", "["], "drafts"),
    (&["["], "more"),
    (&["[", "]"], "work"),
    // These are for the views inside a page.
    (&["}"], "work"),
    (&["{"], "work"),
    // A bare digit goes nowhere.
    (&["2"], "work"),
    (&["tab"], "work"),
    (&["shift+tab"], "work"),
    (&["ctrl+2"], "alone"),
    (&["alt+2"], "alone"),
    (&["ctrl+l"], "alone"),
    (&["ctrl+3"], "panels"),
    (&["ctrl+9"], "work"),
    // The page `panels` asks for `]` and `}`: it never gets the first.
    (&["ctrl+3", "]"], "more"),
    (&["ctrl+3", "["], "alone"),
    (&["ctrl+3", "}"], "panels"),
    (&["ctrl+3", "2"], "panels"),
    (&["ctrl+3", "]", "]"], "work"),
    // Typed into the search field, they are text.
    (&["/", "]", "2", "tab"], "work"),
];

/// The tabs of [`WALKS`]: `work` of three pages, `alone` (`ctrl+l`), and `panels` of two.
pub fn walk_tabs() -> Catalogue {
    let tab = |(position, (id, parent)): (i32, (&str, Option<&str>))| TabInfo {
        id: id.into(),
        title: id.into(),
        package: "p".into(),
        surfaces: vec![Surface::Tui, Surface::Gui],
        icon: None,
        shortcut: (id == "alone").then(|| "l".into()),
        position,
        parent: parent.map(Into::into),
        tab_title: None,
        page_title: None,
        schema: Schema::new(Vec::new()),
        initial_query: String::new(),
        action_labels: std::collections::BTreeMap::new(),
    };
    let pages = [
        ("work", None),
        ("runs", Some("work")),
        ("drafts", Some("work")),
        ("alone", None),
        ("panels", None),
        ("more", Some("panels")),
    ];
    Catalogue {
        tabs: (0..).zip(pages).map(tab).collect(),
        rev: 1,
    }
}

/// The views of [`walk_tabs`].
pub fn walk_views(surface: Surface) -> Views {
    let plain = Fake::new(|_| Ok(serde_json::json!({ "type": "table" })));
    let panels = plain.clone().keys(
        &[("]", "stolen"), ("}", "next panel")],
        |key, _| match key {
            "]" => panic!("a page got `]`"),
            _ => Ok(Json::Null),
        },
    );
    let views = Views::new(surface).with("panels", panels);
    ["work", "runs", "drafts", "alone", "more"]
        .into_iter()
        .fold(views, |all, id| all.with(id, plain.clone()))
}
