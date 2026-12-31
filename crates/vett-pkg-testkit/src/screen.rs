use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use serde_json::{Map, Value, json};
use vett_gui::scripted::widget::GuiWidget;
use vett_model::{Tab, TabSpec, rows};
use vett_protocol::{ModelError, Row, RowId, RuleTag, TabId};
use vett_sdk::drawing::{Picture, Shape};
use vett_sdk::protocol::{
    Call, FrameEvent, FrameReply, FrameRequest, Mods, Size, Surface, ViewContext,
};
use vett_tui::scripted::form::FormUi;
use vett_tui::scripted::render::{self, Ctx, Drawn};
use vett_tui::scripted::widget::TuiWidget;
use vett_view::{Groups, KeyHelp, Place, Scope, Shown, ViewModel};

use crate::FakeHost;

const WIDTH: u16 = 160;
const HEIGHT: u16 = 48;
/// The size components are drawn at on the desktop.
const DESKTOP: (f32, f32) = (900.0, 400.0);
/// A small phone, and what is left of its width for a component.
const PHONE: (f32, f32) = (360.0, 740.0);
const PHONE_COMPONENT: (f32, f32) = (328.0, 400.0);

/// What a form submit runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Submitted {
    pub action: String,
    pub rows: Vec<String>,
    pub args: Value,
}

/// Every effect in `effects` is one vett knows.
pub fn effects_are_known(effects: &Value) {
    let Some(m) = effects.as_object() else {
        assert!(effects.is_null(), "effects are an object: {effects}");
        return;
    };
    for k in m.keys() {
        assert!(
            vett_view::EFFECT_KEYS.contains(&k.as_str()),
            "unknown effect `{k}` in {effects}"
        );
    }
}

/// One frontend's instance of a tab: what the host keeps between calls.
pub struct Screen {
    tab: Tab,
    pub surface: Surface,
    pub(crate) rows: Vec<Row>,
    counts: BTreeMap<String, u64>,
    pub extras: Value,
    pub cursor: usize,
    pub selected: BTreeSet<RowId>,
    pub state: Value,
    pub forms: BTreeMap<String, Map<String, Value>>,
    pub loading: bool,
    /// Why the last refresh failed.
    pub error: Option<ModelError>,
    /// The query, which the rows shown pass. Empty until a test sets it, `initial_query` or
    /// not.
    pub query: String,
    /// The focused projects: rows of others are hidden, those without a project are not.
    pub focus: Vec<String>,
    /// The terminal's columns and lines.
    pub size: (u16, u16),
}

impl Screen {
    /// `tab` over the rows the package's source produces now, with its summary.
    pub fn open(host: &mut FakeHost, tab: &str, surface: Surface) -> Self {
        let source = host.source(tab);
        let mut s = Self::with_rows(host, tab, surface, &source);
        let plain: Vec<Value> = s.rows.iter().map(rows::row_json).collect();
        s.extras = host.summary(tab, &plain);
        s
    }

    /// `tab` over `source`, rows as the package's source would return them.
    pub fn with_rows(host: &FakeHost, tab: &str, surface: Surface, source: &[Value]) -> Self {
        let spec = host
            .declaration()
            .tabs
            .get(tab)
            .unwrap_or_else(|| panic!("no tab `{tab}`"));
        let spec: TabSpec = serde_json::from_value(spec.clone()).expect("a tab spec");
        let tab = Tab::compile(tab, "test", spec, jiff::Timestamp::now()).expect("a valid tab");
        let built =
            rows::build(&Value::Array(source.to_vec()), &tab.spec.key, &tab.schema).expect("rows");
        assert!(built.warnings.is_empty(), "{:?}", built.warnings);
        let mut counts = BTreeMap::new();
        let mut rows = built.rows;
        for row in &mut rows {
            if let Some(r) = tab.rules.iter().find(|r| r.plan.matches(row)) {
                *counts.entry(r.name.clone()).or_insert(0) += 1;
                row.tag = Some(RuleTag {
                    rule: r.name.clone(),
                    label: r.label.clone(),
                    tone: r.tone,
                });
            }
        }
        Self {
            tab,
            surface,
            rows,
            counts,
            extras: Value::Null,
            cursor: 0,
            selected: BTreeSet::new(),
            state: json!({}),
            forms: BTreeMap::new(),
            loading: false,
            error: None,
            query: String::new(),
            focus: Vec::new(),
            size: (WIDTH, HEIGHT),
        }
    }

    pub fn tab(&self) -> &str {
        &self.tab.id.0
    }

    /// The rows as an action receives them.
    pub fn action_input(&self, ids: &[String]) -> Vec<Value> {
        ids.iter()
            .map(|id| {
                let row = self.rows.iter().find(|r| &r.id.0 == id);
                rows::row_json(row.unwrap_or_else(|| panic!("no row `{id}`")))
            })
            .collect()
    }

    fn plan(&self) -> vett_query::Plan {
        vett_query::compile(&self.tab.schema, &self.query, jiff::Timestamp::now())
    }

    /// The rows passing the query and the focus, as the frontend's instance filters them.
    fn shown(&self) -> Vec<&Row> {
        let order = self
            .plan()
            .apply(&self.rows)
            .into_iter()
            .map(|i| &self.rows[i]);
        let focused = |row: &&Row| match row.cells.get("project") {
            Some(vett_protocol::Value::String(p)) if !self.focus.is_empty() => {
                self.focus.iter().any(|f| f.eq_ignore_ascii_case(p))
            }
            _ => true,
        };
        order.filter(focused).collect()
    }

    /// Puts the cursor on the row with `id`.
    pub fn focus(&mut self, id: &str) {
        self.cursor = self
            .shown()
            .iter()
            .position(|r| r.id.0 == id)
            .unwrap_or_else(|| panic!("no row `{id}`"));
    }

    pub fn select(&mut self, ids: &[&str]) {
        self.selected = ids.iter().map(|i| RowId((*i).to_owned())).collect();
    }

    fn view_model<'a>(&'a self, id: &'a TabId) -> ViewModel<'a> {
        let rows = self.shown();
        let cursor = (!rows.is_empty()).then(|| self.cursor.min(rows.len() - 1));
        ViewModel {
            tab: id,
            title: &self.tab.spec.title,
            columns: &self.tab.columns,
            focused: cursor.map(|c| rows[c]),
            shown: rows.len(),
            groups: Groups::of(&self.plan(), &rows),
            rows,
            window: None,
            total: self.rows.len() as u64,
            rule_counts: &self.counts,
            error: self.error.as_ref(),
            extras: &self.extras,
            query: &self.query,
            query_problems: &[],
            focus: &self.focus,
            cursor,
            selected: &self.selected,
            loading: self.loading,
        }
    }

    /// What a view call carries.
    pub fn view(&self) -> ViewContext {
        let forms = serde_json::to_value(&self.forms).expect("json");
        let mut model = self.view_model(&self.tab.id).to_json();
        let mut state = self.state.clone();
        state["forms"] = forms.clone();
        model["state"] = state.clone();
        model["forms"] = forms;
        ViewContext {
            tab: self.tab.id.0.clone(),
            surface: self.surface,
            size: match self.surface {
                Surface::Tui => Size {
                    width: f32::from(self.size.0),
                    height: f32::from(self.size.1),
                },
                Surface::Gui => Size {
                    width: 1280.0,
                    height: 800.0,
                },
                Surface::Mobile => Size {
                    width: PHONE.0,
                    height: PHONE.1,
                },
            },
            model,
            state,
        }
    }

    /// Applies what a command answered, as a frontend does.
    pub fn apply(&mut self, effects: &Value) {
        effects_are_known(effects);
        if let Some(state) = effects.get("state").filter(|s| s.is_object()) {
            let mut state = state.clone();
            state.as_object_mut().expect("object").remove("forms");
            self.state = state;
        }
        if let Some(id) = effects["highlight"].as_str() {
            self.focus(id);
        }
        if let Some(form) = effects.get("form") {
            let id = form["id"].as_str().expect("form id").to_owned();
            let values = form["values"].as_object().cloned().unwrap_or_default();
            self.forms.entry(id).or_default().extend(values);
        }
    }

    /// Presses `key`: runs the command bound to it and applies the effects. An action's
    /// `rows` are filled in as the host does.
    pub fn press(&mut self, host: &mut FakeHost, key: &str) -> Value {
        let command = host
            .declaration()
            .commands
            .iter()
            .find(|c| c.tab == self.tab.id.0 && c.keys.iter().any(|k| k == key))
            .unwrap_or_else(|| panic!("`{key}` is not bound on {}", self.tab.id.0))
            .name
            .clone();
        let mut effects = host.command(&command, Value::Null, self.view());
        self.apply(&effects);
        if effects.get("action").is_some() && effects.get("rows").is_none() {
            effects["rows"] = json!(self.action_rows());
        }
        effects
    }

    /// The selection, else the highlighted row.
    pub fn action_rows(&self) -> Vec<String> {
        if self.selected.is_empty() {
            return self
                .shown()
                .get(self.cursor)
                .map(|r| r.id.0.clone())
                .into_iter()
                .collect();
        }
        self.selected.iter().map(|r| r.0.clone()).collect()
    }

    fn key_help(&self, host: &FakeHost) -> Vec<KeyHelp> {
        host.declaration()
            .commands
            .iter()
            .filter(|c| c.tab == self.tab.id.0)
            .flat_map(|c| {
                c.keys.iter().map(|k| KeyHelp {
                    key: k.clone(),
                    help: c.help.clone(),
                    short: Some(c.short.clone()),
                    scope: if c.on_item {
                        Scope::Item
                    } else {
                        Scope::Package
                    },
                    from: None,
                })
            })
            .collect()
    }

    /// The tree for the current surface, decoded by that surface's real widget type; a
    /// terminal tree is also drawn. Returns the tree.
    pub fn render(&self, host: &mut FakeHost) -> Value {
        let tree = host.render(self.view());
        match self.surface {
            Surface::Tui => {
                self.draw(host, &tree);
            }
            Surface::Gui => {
                decode_gui(&tree);
                for id in components(&tree) {
                    self.frame(host, &id, DESKTOP, Vec::new());
                }
            }
            Surface::Mobile => {
                decode_gui(&tree);
                crate::phone::check(&tree);
                for id in components(&tree) {
                    self.fits(host, &id);
                }
            }
        }
        tree
    }

    /// A frame of component `id`, from the package. It must be drawn.
    fn frame(
        &self,
        host: &mut FakeHost,
        id: &str,
        size: (f32, f32),
        events: Vec<FrameEvent>,
    ) -> (Picture, Value) {
        let req = FrameRequest {
            tab: self.tab.id.0.clone(),
            instance: "test".into(),
            id: id.into(),
            surface: self.surface,
            view: Some(self.view()),
            size: Size {
                width: size.0,
                height: size.1,
            },
            scale: 1.0,
            time: host.time(),
            focused: false,
            have: 0,
            events,
        };
        let reply = host
            .request(Call::Frame(Box::new(req)))
            .unwrap_or_else(|e| panic!("component {id}: {e}"));
        let reply: FrameReply = serde_json::from_value(reply).expect("a frame");
        let picture = Picture::read(reply.picture.as_deref().expect("a picture"));
        (picture.expect("a readable picture"), reply.effects)
    }

    /// Every text of component `id` starts within a phone's width.
    fn fits(&self, host: &mut FakeHost, id: &str) {
        for (text, x, _) in self.texts(host, id) {
            assert!(
                (0.0..PHONE_COMPONENT.0).contains(&x),
                "component {id}: `{text}` starts at {x}, a phone has {}",
                PHONE_COMPONENT.0
            );
        }
    }

    /// The area components are drawn in, outside the terminal.
    fn room(&self) -> (f32, f32) {
        match self.surface {
            Surface::Mobile => PHONE_COMPONENT,
            _ => DESKTOP,
        }
    }

    /// The texts of component `id` on the desktop or a phone, each with where it starts.
    pub fn texts(&self, host: &mut FakeHost, id: &str) -> Vec<(String, f32, f32)> {
        // egui lays out by the frame before.
        self.frame(host, id, self.room(), Vec::new());
        match self.frame(host, id, self.room(), Vec::new()).0 {
            Picture::Shapes(d) => {
                let texts = d.shapes.into_iter().filter_map(|s| match s {
                    Shape::Text(t) => Some((t.text, t.x, t.y)),
                    _ => None,
                });
                texts.collect()
            }
            other @ Picture::Cells(_) => panic!("cells on the desktop: {other:?}"),
        }
    }

    /// Taps the button labelled `label` in the page and applies what it does, as the apps do.
    pub fn tap(&mut self, host: &mut FakeHost, label: &str) -> Value {
        let tree = self.render(host);
        let effect = crate::phone::effect_of(&tree, label)
            .unwrap_or_else(|| panic!("no button `{label}` in {tree:#}"));
        self.apply(&effect);
        effect
    }

    /// Clicks on `text` in component `id` on the desktop or a phone; what it answers.
    pub fn click(&self, host: &mut FakeHost, id: &str, text: &str) -> Value {
        let texts = self.texts(host, id);
        let at = texts.iter().find(|(t, ..)| t == text);
        let &(_, x, y) = at.unwrap_or_else(|| panic!("no `{text}` in {texts:?}"));
        let (x, y) = (x + 2.0, y + 2.0);
        self.frame(host, id, self.room(), vec![FrameEvent::Move { x, y }]);
        let button = |down| FrameEvent::Button {
            x,
            y,
            button: 1,
            down,
            mods: Mods::default(),
        };
        self.frame(host, id, self.room(), vec![button(true)]);
        let effects = self.frame(host, id, self.room(), vec![button(false)]).1;
        effects_are_known(&effects);
        effects
    }

    /// The terminal screen's text. Fails on a fixed colour or a painted background.
    pub fn text(&self, host: &mut FakeHost) -> String {
        assert_eq!(self.surface, Surface::Tui);
        let tree = host.render(self.view());
        self.draw(host, &tree)
    }

    fn draw(&self, host: &mut FakeHost, tree: &Value) -> String {
        let widget = decode_tui(tree);
        let model = self.view_model(&self.tab.id);
        let keys = self.key_help(host);
        let ui = FormUi::default();
        let host = RefCell::new(host);
        let pictures = |id: &str, place: Place| {
            let size = (place.size.width, place.size.height);
            let picture = self.frame(&mut host.borrow_mut(), id, size, Vec::new()).0;
            Shown {
                picture: Some(Arc::new(picture)),
                ..Shown::default()
            }
        };
        let cx = Ctx {
            model: &model,
            keys: &keys,
            values: &self.forms,
            ui: &ui,
            root: &widget,
            busy: &std::collections::BTreeMap::new(),
            now: jiff::Timestamp::now(),
            components: Some(&pictures),
            component: None,
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, self.size.0, self.size.1));
        let mut drawn = Drawn::default();
        render::render(&widget, buf.area, &mut buf, &cx, &mut drawn);
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let c = &buf[(x, y)];
                assert_eq!(c.bg, Color::Reset, "painted background at ({x}, {y})");
                assert!(
                    !matches!(c.fg, Color::Rgb(..) | Color::Indexed(_)),
                    "fixed colour {:?} at ({x}, {y})",
                    c.fg
                );
            }
        }
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Submits form `id` as the shell does: the fields' initial values, then what was set,
    /// then `values`; the submit's own args win.
    pub fn submit(&mut self, host: &mut FakeHost, id: &str, values: Value) -> Submitted {
        let tree = host.render(self.view());
        match self.surface {
            Surface::Tui => drop(decode_tui(&tree)),
            Surface::Gui | Surface::Mobile => drop(decode_gui(&tree)),
        }
        let form = find_form(&tree, id).unwrap_or_else(|| panic!("no form `{id}` in {tree:#}"));
        let fields = form["fields"].as_array().expect("fields");
        let mut args = Map::new();
        for f in fields {
            if let Some(v) = f.get("value") {
                args.insert(f["key"].as_str().expect("key").into(), v.clone());
            }
        }
        args.extend(self.forms.get(id).cloned().unwrap_or_default());
        for (k, v) in values.as_object().expect("an object of values") {
            assert!(
                fields.iter().any(|f| f["key"] == k.as_str()),
                "form `{id}` has no field `{k}`"
            );
            args.insert(k.clone(), v.clone());
        }
        self.forms.insert(id.into(), args.clone());
        for f in fields.iter().filter(|f| f["required"] == true) {
            let v = args.get(f["key"].as_str().expect("key"));
            assert!(
                v.is_some_and(|v| v != "" && !v.is_null()),
                "required field {f} is empty"
            );
        }
        if let Some(extra) = form["submit"]["args"].as_object() {
            args.extend(extra.clone());
        }
        Submitted {
            action: form["submit"]["action"].as_str().expect("action").into(),
            rows: self.action_rows(),
            args: Value::Object(args),
        }
    }
}

fn decode_tui(tree: &Value) -> TuiWidget {
    serde_json::from_value(tree.clone())
        .unwrap_or_else(|e| panic!("not a terminal widget tree: {e}\n{tree:#}"))
}

fn decode_gui(tree: &Value) -> GuiWidget {
    let widget = serde_json::from_value(tree.clone())
        .unwrap_or_else(|e| panic!("not a desktop widget tree: {e}\n{tree:#}"));
    check_buttons(tree);
    widget
}

/// The components in `tree`.
fn components(tree: &Value) -> Vec<String> {
    match tree {
        Value::Object(m) if m.get("type").is_some_and(|t| t == "component") => {
            vec![m["id"].as_str().expect("an id").to_owned()]
        }
        Value::Object(m) => m.values().flat_map(components).collect(),
        Value::Array(a) => a.iter().flat_map(components).collect(),
        _ => Vec::new(),
    }
}

fn check_buttons(v: &Value) {
    match v {
        Value::Object(m) => {
            if let Some(effect) = m.get("effect") {
                effects_are_known(effect);
            }
            m.values().for_each(check_buttons);
        }
        Value::Array(a) => a.iter().for_each(check_buttons),
        _ => {}
    }
}

fn find_form<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) if m.get("type").is_some_and(|t| t == "form") && v["id"] == id => Some(v),
        Value::Object(m) => m.values().find_map(|c| find_form(c, id)),
        Value::Array(a) => a.iter().find_map(|c| find_form(c, id)),
        _ => None,
    }
}
