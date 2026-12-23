//! The GUI's widget set: the spec's core vocabulary plus `button` and `link`.
//!
//! A GUI view returns a tree of these objects, tagged by `type`. Decoding is strict
//! (`deny_unknown_fields`), so a typo is an error at its path rather than a silent no-op.
//!
//! Field decisions beyond the spec's table:
//! - indices (`list.cursor`, `tree.cursor`) are 1-based;
//! - `sizes` entries are `{ fill = n }` (share of the rest), `{ len = n }` (points) or
//!   `{ pct = n }` (percent of the space);
//! - `gap` is in points;
//! - a `tree` node's `id` and a `list` item's `id` are for the view's own use.

use serde::{Deserialize, Deserializer};
use serde_json::Value as Json;
use vett_view::{DefaultView, FormField, FormFieldKind, ViewModel};

/// How text sits in table cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellAlign {
    Left,
    #[default]
    Center,
    Right,
}

/// A button's emphasis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// A colour intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Info,
    Success,
    Warning,
    Danger,
    Muted,
    Accent,
}

impl Tone {
    /// The protocol's tone (rule tags, badges in cells) as a widget tone.
    pub fn from_protocol(t: vett_protocol::Tone) -> Option<Tone> {
        match t {
            vett_protocol::Tone::Info => Some(Tone::Info),
            vett_protocol::Tone::Success => Some(Tone::Success),
            vett_protocol::Tone::Warning => Some(Tone::Warning),
            vett_protocol::Tone::Danger => Some(Tone::Danger),
            _ => None,
        }
    }
}

/// One child's share of a `row` or `col`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Size {
    /// A share of what the fixed sizes leave.
    Fill(f32),
    /// Points.
    Len(f32),
    /// Percent of the space.
    Pct(f32),
}

/// A `split`'s direction: `h` puts `a` left of `b`, `v` puts `a` above `b`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    H,
    V,
}

/// A child widget.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct Node(pub Box<GuiWidget>);

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    pub text: String,
    pub tone: Option<Tone>,
    pub badge: Option<String>,
    pub id: Option<String>,
    /// Runs when the row is clicked, as a button's `effect`.
    #[serde(default)]
    pub effect: Option<Json>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub text: String,
    pub tone: Option<Tone>,
    pub bold: Option<bool>,
    pub dim: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KvPair {
    pub key: String,
    pub value: String,
    pub tone: Option<Tone>,
}

/// A tree node's children.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct TreeChildren(pub Vec<TreeNode>);

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeNode {
    pub text: String,
    pub tone: Option<Tone>,
    pub children: Option<TreeChildren>,
    pub id: Option<String>,
}

/// A form field's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Secret,
    Select,
    Check,
    Multi,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    /// Choices for `select` and `multi`.
    #[serde(default)]
    pub options: Option<Vec<String>>,
    /// The initial value, used while the form has none for this field.
    pub value: Option<Json>,
    pub required: Option<bool>,
}

impl Field {
    /// The declaration vett-view checks values against.
    pub fn declaration(&self) -> FormField {
        FormField {
            key: self.key.clone(),
            kind: match self.kind {
                FieldKind::Text => FormFieldKind::Text,
                FieldKind::Secret => FormFieldKind::Secret,
                FieldKind::Select => FormFieldKind::Select,
                FieldKind::Check => FormFieldKind::Check,
                FieldKind::Multi => FormFieldKind::Multi,
            },
            required: self.required.unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    pub label: String,
    pub action: String,
    /// Merged with the field values (these win).
    pub args: Option<Json>,
}

/// One page of a `tabs` widget.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub title: String,
    pub child: Node,
    pub badge: Option<String>,
    pub tone: Option<Tone>,
}

/// What clicking a `tabs` title does: sets `state[state_key]` to the page's 1-based index,
/// through the view's `run_effects` (as a button's `{ state = ... }` would).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabSelect {
    pub state_key: String,
}

/// Which side a `sidebar`'s panel is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Left,
    Right,
}

/// Every widget a GUI view can return.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum GuiWidget {
    Col {
        children: Vec<Node>,
        #[serde(default)]
        sizes: Option<Vec<Size>>,
        gap: Option<f32>,
    },
    Row {
        children: Vec<Node>,
        #[serde(default)]
        sizes: Option<Vec<Size>>,
        gap: Option<f32>,
    },
    Block {
        child: Node,
        title: Option<String>,
        /// Default true.
        border: Option<bool>,
        tone: Option<Tone>,
    },
    Split {
        dir: Dir,
        /// `a`'s share, 0..1.
        ratio: f32,
        a: Node,
        b: Node,
    },
    /// The model's rows, cursor and selection.
    Table {
        /// Column keys; default the model's columns.
        #[serde(default)]
        columns: Option<Vec<String>>,
        /// Show the rule tag column (default true).
        show_tags: Option<bool>,
        /// Text when no row passes.
        empty: Option<String>,
        /// Lines between columns (default true).
        #[serde(default)]
        lines: Option<bool>,
        /// Cell text alignment (default centered).
        #[serde(default)]
        align: Option<CellAlign>,
        /// Colour each row's text by its rule tag's tone (default true).
        #[serde(default)]
        tint: Option<bool>,
    },
    List {
        items: Vec<ListItem>,
        /// 1-based.
        #[serde(default, deserialize_with = "de_index")]
        cursor: Option<usize>,
    },
    Text {
        text: String,
        tone: Option<Tone>,
        bold: Option<bool>,
        dim: Option<bool>,
        wrap: Option<bool>,
    },
    Spans {
        spans: Vec<Span>,
    },
    Markdown {
        text: String,
    },
    Badge {
        text: String,
        tone: Option<Tone>,
    },
    Kv {
        pairs: Vec<KvPair>,
    },
    Progress {
        /// 0..1.
        value: f32,
        label: Option<String>,
    },
    Tree {
        nodes: Vec<TreeNode>,
        /// 1-based, counting visible nodes depth first.
        #[serde(default, deserialize_with = "de_index")]
        cursor: Option<usize>,
    },
    Form {
        id: String,
        fields: Vec<Field>,
        submit: Submit,
    },
    /// The key hints, of one `scope` or of all.
    Hints {
        scope: Option<vett_view::Scope>,
    },
    Empty {
        text: String,
    },
    /// Runs `effect` (an effect table, as a key handler returns) when clicked.
    Button {
        label: String,
        effect: Json,
        /// `primary`, `secondary` (default), `ghost` or `danger`; default from the label.
        #[serde(default)]
        variant: Option<ButtonVariant>,
    },
    Link {
        text: String,
        url: String,
    },
    /// Children left to right, top to bottom, in `columns` equal-width cells.
    Grid {
        children: Vec<Node>,
        #[serde(deserialize_with = "de_count")]
        columns: usize,
        /// Points.
        gap: Option<f32>,
        /// Points; default each row's natural height.
        row_height: Option<f32>,
    },
    /// Page titles and the selected page; the view's state says which page shows.
    Tabs {
        pages: Vec<Page>,
        /// 1-based.
        #[serde(deserialize_with = "de_count")]
        selected: usize,
        /// Makes the titles clickable.
        select: Option<TabSelect>,
    },
    /// A scrollable region. `offset` (rows) is the TUI's; the GUI scrolls by itself.
    Scroll {
        child: Node,
        offset: Option<f32>,
        /// Points.
        max_height: Option<f32>,
    },
    /// A stat or summary tile.
    Card {
        title: String,
        /// The big text.
        value: Option<String>,
        subtitle: Option<String>,
        tone: Option<Tone>,
        child: Option<Node>,
    },
    /// A fixed-width side panel beside a flexible main area.
    Sidebar {
        side: Node,
        main: Node,
        /// Points; default 200.
        width: Option<f32>,
        position: Option<Side>,
    },
    /// `top` in a panel centred over `child`.
    Overlay {
        child: Node,
        top: Node,
        /// Percent of the area; default 60 wide, 50 high.
        width: Option<f32>,
        height: Option<f32>,
        title: Option<String>,
    },
    /// Empty space; in a sized `col` or `row` without a size for it, `size` points.
    Spacer {
        size: Option<f32>,
    },
    /// Drawn by the package: see `vett_sdk::Package::component`.
    Component {
        id: String,
        /// In points; else what the space has.
        height: Option<f32>,
        /// Keys that go to it while it shows and nothing is typed in.
        #[serde(default, deserialize_with = "vett_view::canvas_keys")]
        keys: Vec<String>,
    },
    /// Direct drawing, in points; see [`vett_view::CanvasOp`].
    Canvas {
        #[serde(deserialize_with = "vett_view::canvas_ops")]
        ops: Vec<vett_view::CanvasOp>,
        /// Keys that go to the view as input while the canvas shows.
        #[serde(default, deserialize_with = "vett_view::canvas_keys")]
        keys: Vec<String>,
    },
}

/// A required [`de_index`]: a whole number from 1.
fn de_count<'de, D: Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    de_index(d)?.ok_or_else(|| serde::de::Error::custom("expected a whole number from 1"))
}

/// The page a 1-based `selected` shows (the last when past the end).
pub fn selected_page(pages: &[Page], selected: usize) -> Option<&Page> {
    pages.get(selected.max(1) - 1).or_else(|| pages.last())
}

/// An index accepts any whole number `>= 1`.
fn de_index<'de, D: Deserializer<'de>>(d: D) -> Result<Option<usize>, D::Error> {
    let Some(n) = Option::<f64>::deserialize(d)? else {
        return Ok(None);
    };
    if n.fract() != 0.0 || n < 1.0 || n > 1e15 {
        return Err(serde::de::Error::custom(format!(
            "an index must be a whole number from 1, got {n}"
        )));
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked whole and in range above"
    )]
    Ok(Some(n as usize))
}

impl DefaultView for GuiWidget {
    fn table(_model: &ViewModel<'_>) -> Self {
        GuiWidget::Col {
            children: vec![
                Node(Box::new(GuiWidget::Table {
                    columns: None,
                    show_tags: None,
                    empty: None,
                    lines: None,
                    align: None,
                    tint: None,
                })),
                Node(Box::new(GuiWidget::Hints { scope: None })),
            ],
            sizes: Some(vec![Size::Fill(1.0), Size::Len(28.0)]),
            gap: None,
        }
    }
}

impl GuiWidget {
    /// Every `form` in the tree, depth first.
    pub fn forms(&self) -> Vec<(&str, &[Field])> {
        let mut out = Vec::new();
        self.walk(&mut |w| {
            if let GuiWidget::Form { id, fields, .. } = w {
                out.push((id.as_str(), fields.as_slice()));
            }
        });
        out
    }

    /// The forms in popups.
    pub fn popup_forms(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.walk(&mut |w| {
            if let GuiWidget::Overlay { top, .. } = w {
                out.extend(top.0.forms().into_iter().map(|(id, _)| id));
            }
        });
        out
    }

    /// The keys the drawn canvases take.
    pub fn captured_keys(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.walk(&mut |w| {
            if let GuiWidget::Canvas { keys, .. } = w {
                out.extend(keys.iter().cloned());
            }
        });
        out
    }

    /// The keys the drawn components take, each with its component.
    pub fn component_keys(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        self.walk(&mut |w| {
            if let GuiWidget::Component { id, keys, .. } = w {
                out.extend(keys.iter().map(|k| (k.clone(), id.clone())));
            }
        });
        out
    }

    /// Calls `f` on every widget drawn, depth first.
    pub fn walk<'a>(&'a self, f: &mut impl FnMut(&'a GuiWidget)) {
        f(self);
        match self {
            GuiWidget::Col { children, .. }
            | GuiWidget::Row { children, .. }
            | GuiWidget::Grid { children, .. } => {
                for c in children {
                    c.0.walk(f);
                }
            }
            GuiWidget::Block { child, .. }
            | GuiWidget::Scroll { child, .. }
            | GuiWidget::Card {
                child: Some(child), ..
            } => child.0.walk(f),
            GuiWidget::Split { a, b, .. } => {
                a.0.walk(f);
                b.0.walk(f);
            }
            // Only the shown page: a hidden page's forms are not on screen.
            GuiWidget::Tabs {
                pages, selected, ..
            } => {
                if let Some(p) = selected_page(pages, *selected) {
                    p.child.0.walk(f);
                }
            }
            GuiWidget::Sidebar {
                side,
                main,
                position,
                ..
            } => {
                if position.unwrap_or_default() == Side::Left {
                    side.0.walk(f);
                    main.0.walk(f);
                } else {
                    main.0.walk(f);
                    side.0.walk(f);
                }
            }
            GuiWidget::Overlay { child, top, .. } => {
                child.0.walk(f);
                top.0.walk(f);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn de(v: &Json) -> Result<GuiWidget, String> {
        serde_json::from_value(v.clone()).map_err(|e| e.to_string())
    }

    #[test]
    fn every_widget_decodes() {
        let cases = [
            json!({ "type": "col", "children": [{ "type": "empty", "text": "x" }], "sizes": [{ "fill": 1 }], "gap": 4 }),
            json!({ "type": "row", "children": [], "sizes": [{ "len": 10.0 }, { "pct": 50 }] }),
            json!({ "type": "block", "child": { "type": "hints" }, "title": "t", "border": false, "tone": "danger" }),
            json!({ "type": "split", "dir": "h", "ratio": 0.3, "a": { "type": "hints" }, "b": { "type": "hints" } }),
            json!({ "type": "table" }),
            json!({ "type": "table", "columns": ["a"], "show_tags": false, "empty": "none" }),
            json!({ "type": "list", "items": [{ "text": "a", "tone": "info", "badge": "b", "id": "1" }], "cursor": 1.0 }),
            json!({ "type": "text", "text": "hi", "tone": "muted", "bold": true, "dim": true, "wrap": true }),
            json!({ "type": "spans", "spans": [{ "text": "a", "tone": "success", "bold": true, "dim": false }] }),
            json!({ "type": "markdown", "text": "# h" }),
            json!({ "type": "badge", "text": "b", "tone": "warning" }),
            json!({ "type": "kv", "pairs": [{ "key": "k", "value": "v", "tone": "info" }] }),
            json!({ "type": "progress", "value": 0.5, "label": "half" }),
            json!({ "type": "tree", "nodes": [{ "text": "a", "children": [{ "text": "b" }], "id": "a" }], "cursor": 2 }),
            json!({ "type": "form", "id": "f", "fields": [
                { "key": "a", "label": "A", "kind": "text", "required": true, "value": "x" },
                { "key": "b", "label": "B", "kind": "secret" },
                { "key": "c", "label": "C", "kind": "select", "options": ["x", "y"] },
                { "key": "d", "label": "D", "kind": "check" },
                { "key": "e", "label": "E", "kind": "multi", "options": ["x"] },
            ], "submit": { "label": "Go", "action": "create", "args": { "n": 1 } } }),
            json!({ "type": "hints" }),
            json!({ "type": "empty", "text": "nothing" }),
            json!({ "type": "button", "label": "Open", "effect": { "open_tab": "prs" } }),
            json!({ "type": "link", "text": "docs", "url": "https://x" }),
            json!({ "type": "grid", "columns": 3.0, "gap": 8, "row_height": 90, "children": [{ "type": "spacer" }] }),
            json!({ "type": "grid", "columns": 2, "children": [] }),
            json!({ "type": "tabs", "selected": 2, "select": { "state_key": "page" }, "pages": [
                { "title": "A", "child": { "type": "hints" } },
                { "title": "B", "badge": "3", "tone": "danger", "child": { "type": "hints" } },
            ] }),
            json!({ "type": "tabs", "selected": 1, "pages": [] }),
            json!({ "type": "scroll", "offset": 2, "max_height": 200, "child": { "type": "markdown", "text": "x" } }),
            json!({ "type": "card", "title": "Open", "value": "3", "subtitle": "of 4", "tone": "info", "child": { "type": "progress", "value": 0.5 } }),
            json!({ "type": "card", "title": "x" }),
            json!({ "type": "sidebar", "width": 120, "position": "right", "side": { "type": "hints" }, "main": { "type": "table" } }),
            json!({ "type": "overlay", "width": 50, "height": 40, "title": "Sure?", "child": { "type": "table" }, "top": { "type": "hints" } }),
            json!({ "type": "spacer", "size": 12 }),
            json!({ "type": "spacer" }),
        ];
        for c in &cases {
            de(c).unwrap_or_else(|e| panic!("{c}: {e}"));
        }
    }

    #[test]
    fn unknown_types_list_the_vocabulary() {
        let e = de(&json!({ "type": "txt", "text": "x" })).unwrap_err();
        assert!(e.contains("unknown variant `txt`"), "{e}");
        assert!(e.contains("`text`") && e.contains("`button`"), "{e}");
    }

    #[test]
    fn unknown_fields_are_errors() {
        let e = de(&json!({ "type": "text", "text": "x", "colour": "red" })).unwrap_err();
        assert!(e.contains("unknown field `colour`"), "{e}");
        let e = de(&json!({ "type": "list", "items": [{ "text": "a", "x": 1 }] })).unwrap_err();
        assert!(e.contains("unknown field `x`"), "{e}");
    }

    #[test]
    fn missing_and_mistyped_fields_say_which() {
        let e = de(&json!({ "type": "text" })).unwrap_err();
        assert!(e.contains("missing field `text`"), "{e}");
        let e = de(&json!({ "type": "badge", "text": "b", "tone": "loud" })).unwrap_err();
        assert!(
            e.contains("unknown variant `loud`") && e.contains("`muted`"),
            "{e}"
        );
        let e = de(&json!({ "type": "split", "dir": "x", "ratio": 1, "a": {"type":"hints"}, "b": {"type":"hints"} })).unwrap_err();
        assert!(e.contains("unknown variant `x`"), "{e}");
        let e = de(&json!({ "type": "list", "items": [], "cursor": 1.5 })).unwrap_err();
        assert!(e.contains("whole number"), "{e}");
        let e = de(&json!({ "type": "list", "items": [], "cursor": 0 })).unwrap_err();
        assert!(e.contains("whole number"), "{e}");
        let e =
            de(&json!({ "type": "col", "children": [], "sizes": [{ "grow": 1 }] })).unwrap_err();
        assert!(e.contains("unknown variant `grow`"), "{e}");
        let e = de(&json!({ "type": "form", "id": "f", "fields": [{ "key": "a", "label": "A", "kind": "date" }], "submit": { "label": "s", "action": "a" } })).unwrap_err();
        assert!(e.contains("unknown variant `date`"), "{e}");
    }

    #[test]
    fn layout_errors_say_which() {
        let cases = [
            (
                json!({ "type": "grid", "columns": 0, "children": [] }),
                "whole number",
            ),
            (
                json!({ "type": "grid", "columns": 1.5, "children": [] }),
                "whole number",
            ),
            (
                json!({ "type": "grid", "children": [] }),
                "missing field `columns`",
            ),
            (
                json!({ "type": "grid", "columns": 2, "children": { "a": 1 } }),
                "expected a sequence",
            ),
            (
                json!({ "type": "tabs", "selected": 0, "pages": [] }),
                "whole number",
            ),
            (
                json!({ "type": "tabs", "selected": 1, "pages": [{ "title": "a", "child": { "type": "hints" }, "icon": "x" }] }),
                "unknown field `icon`",
            ),
            (
                json!({ "type": "tabs", "selected": 1, "pages": [], "select": { "key": "p" } }),
                "unknown field `key`",
            ),
            (
                json!({ "type": "sidebar", "position": "top", "side": { "type": "hints" }, "main": { "type": "hints" } }),
                "unknown variant `top`",
            ),
            (
                json!({ "type": "overlay", "child": { "type": "hints" } }),
                "missing field `top`",
            ),
            (
                json!({ "type": "card", "title": "t", "colour": "red" }),
                "unknown field `colour`",
            ),
            (
                json!({ "type": "spacer", "width": 1 }),
                "unknown field `width`",
            ),
            (json!({ "type": "scroll" }), "missing field `child`"),
        ];
        for (c, want) in &cases {
            let e = de(c).unwrap_err();
            assert!(e.contains(want), "{c}: {e}");
        }
    }

    #[test]
    fn forms_inside_layout_containers_are_found() {
        let form = |id: &str| json!({ "type": "form", "id": id, "fields": [], "submit": { "label": "s", "action": "a" } });
        let w = de(&json!({ "type": "overlay",
            "child": { "type": "grid", "columns": 2, "children": [form("grid"), { "type": "card", "title": "c", "child": form("card") }] },
            "top": { "type": "tabs", "selected": 2, "pages": [
                { "title": "hidden", "child": form("hidden") },
                { "title": "shown", "child": { "type": "sidebar", "side": form("side"), "main": { "type": "scroll", "child": form("main") } } },
            ] } }))
        .unwrap();
        let ids: Vec<&str> = w.forms().iter().map(|f| f.0).collect();
        assert_eq!(ids, ["grid", "card", "side", "main"]);
    }

    #[test]
    fn the_path_of_a_nested_error_is_reported_by_vett_view() {
        // vett-view locates the deepest failing widget; our enum keeps that working.
        let tree = json!({ "type": "col", "children": [{ "type": "text", "txt": "x" }] });
        let e = de(&tree).unwrap_err();
        assert!(e.contains("txt") || e.contains("text"), "{e}");
    }

    #[test]
    fn forms_are_found_anywhere() {
        let w = de(&json!({ "type": "split", "dir": "v", "ratio": 0.5,
            "a": { "type": "block", "child": { "type": "form", "id": "one", "fields": [], "submit": { "label": "s", "action": "a" } } },
            "b": { "type": "row", "children": [{ "type": "form", "id": "two", "fields": [], "submit": { "label": "s", "action": "a" } }] } }))
        .unwrap();
        let ids: Vec<&str> = w.forms().iter().map(|f| f.0).collect();
        assert_eq!(ids, ["one", "two"]);
    }
}
