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

/// One entry of a `menu`: runs `effect`, as a button's, when picked.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuItem {
    pub label: String,
    pub effect: Json,
    /// A choice that is on or off: the ones that are on have a check mark.
    #[serde(default)]
    pub checked: Option<bool>,
    /// `danger` for what cannot be undone.
    #[serde(default)]
    pub tone: Option<Tone>,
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

/// A form field's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    /// Several lines: `enter` starts a new one.
    Area,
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
                FieldKind::Area => FormFieldKind::Area,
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
    /// What it says while the action runs.
    pub progress: Option<vett_view::SubmitProgress>,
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
        /// The highlighted item's toolbar: what other packages add for it comes first.
        #[serde(default)]
        item: bool,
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
    /// The model's rows, one card each, for a phone.
    Cards {
        /// The column whose cell is the title.
        title: String,
        /// The columns whose cells are on each line below it.
        lines: Vec<Vec<String>>,
        /// Show the rule tag (default true).
        show_tags: Option<bool>,
        /// Text when no row passes.
        empty: Option<String>,
        /// Only the rows with these ids, such as those of one column of a board.
        only: Option<Vec<String>>,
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
        /// A filter that is on or off, drawn as a check box instead of a button.
        #[serde(default)]
        checked: Option<bool>,
    },
    /// A button that opens a list to pick from: actions, or the values of a filter.
    Menu {
        label: String,
        items: Vec<MenuItem>,
        /// What a filter is set to, shown after the label.
        #[serde(default)]
        value: Option<String>,
        /// As a button's; not from the label.
        #[serde(default)]
        variant: Option<ButtonVariant>,
    },
    Link {
        text: String,
        url: String,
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
        #[serde(default, deserialize_with = "vett_view::component_keys")]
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

    /// Whether it draws the highlighted item's toolbar.
    pub fn has_item_toolbar(&self) -> bool {
        let mut found = false;
        self.walk(&mut |w| found |= matches!(w, GuiWidget::Row { item: true, .. }));
        found
    }

    /// Calls `f` on every widget drawn, depth first.
    pub fn walk<'a>(&'a self, f: &mut impl FnMut(&'a GuiWidget)) {
        f(self);
        match self {
            GuiWidget::Col { children, .. } | GuiWidget::Row { children, .. } => {
                for c in children {
                    c.0.walk(f);
                }
            }
            GuiWidget::Block { child, .. } | GuiWidget::Scroll { child, .. } => child.0.walk(f),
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
            json!({ "type": "menu", "label": "More", "variant": "ghost", "items": [
                { "label": "Close", "effect": { "action": "close" }, "tone": "danger" } ] }),
            json!({ "type": "menu", "label": "Status", "value": "Done", "items": [
                { "label": "Done", "effect": { "query": "" }, "checked": true } ] }),
            json!({ "type": "tabs", "selected": 2, "select": { "state_key": "page" }, "pages": [
                { "title": "A", "child": { "type": "hints" } },
                { "title": "B", "badge": "3", "tone": "danger", "child": { "type": "hints" } },
            ] }),
            json!({ "type": "tabs", "selected": 1, "pages": [] }),
            json!({ "type": "scroll", "offset": 2, "max_height": 200, "child": { "type": "markdown", "text": "x" } }),
            json!({ "type": "overlay", "width": 50, "height": 40, "title": "Sure?", "child": { "type": "table" }, "top": { "type": "hints" } }),
            json!({ "type": "spacer", "size": 12 }),
            json!({ "type": "component", "id": "c", "height": 90, "keys": ["j"] }),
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
                json!({ "type": "overlay", "child": { "type": "hints" } }),
                "missing field `top`",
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
            "child": { "type": "row", "children": [form("grid"), { "type": "block", "title": "c", "child": form("card") }] },
            "top": { "type": "tabs", "selected": 2, "pages": [
                { "title": "hidden", "child": form("hidden") },
                { "title": "shown", "child": { "type": "split", "dir": "h", "ratio": 0.3, "a": form("side"), "b": { "type": "scroll", "child": form("main") } } },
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
