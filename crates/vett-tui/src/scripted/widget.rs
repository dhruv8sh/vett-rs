//! The TUI's widget set: the core vocabulary of the tab-model spec, as a serde enum tagged by
//! `type`. TUI views return trees of these; [`super::render`] draws them.
//!
//! Every widget denies unknown fields, so a typo in a view is an error naming the field, not
//! a silently ignored key.

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use vett_view::{DefaultView, ViewModel};

/// A colour intent. Spec tones are `info`, `success`, `warning`, `danger`, `muted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// A wire tone as a widget tone; `neutral` (and unknown tones) have none.
    pub fn from_wire(t: vett_protocol::Tone) -> Option<Tone> {
        match t {
            vett_protocol::Tone::Info => Some(Tone::Info),
            vett_protocol::Tone::Success => Some(Tone::Success),
            vett_protocol::Tone::Warning => Some(Tone::Warning),
            vett_protocol::Tone::Danger => Some(Tone::Danger),
            _ => None,
        }
    }
}

/// One child widget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Node(pub Box<TuiWidget>);

impl From<TuiWidget> for Node {
    fn from(w: TuiWidget) -> Self {
        Node(Box::new(w))
    }
}

/// A layout size: `{ fill = n }`, `{ len = n }` or `{ pct = n }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Size {
    /// A share of the space left after `len` and `pct` sizes.
    Fill(u16),
    /// Exactly this many cells.
    Len(u16),
    /// This percentage of the space.
    Pct(u16),
}

/// A split direction: `h` puts `a` left of `b`, `v` puts `a` above `b`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    #[serde(rename = "h")]
    H,
    #[serde(rename = "v")]
    V,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    pub text: String,
    #[serde(default)]
    pub tone: Option<Tone>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    /// Runs when the item is clicked, as a key's effects do.
    #[serde(default)]
    pub effect: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    pub text: String,
    #[serde(default)]
    pub tone: Option<Tone>,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub dim: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub tone: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TreeNode {
    pub text: String,
    #[serde(default)]
    pub tone: Option<Tone>,
    #[serde(default)]
    pub children: Vec<TreeChild>,
    #[serde(default)]
    pub id: Option<String>,
}

/// A tree node's child.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TreeChild(pub TreeNode);

/// A form field's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Secret,
    Select,
    Check,
    Multi,
}

impl From<FieldKind> for vett_view::FormFieldKind {
    fn from(k: FieldKind) -> Self {
        match k {
            FieldKind::Text => vett_view::FormFieldKind::Text,
            FieldKind::Secret => vett_view::FormFieldKind::Secret,
            FieldKind::Select => vett_view::FormFieldKind::Select,
            FieldKind::Check => vett_view::FormFieldKind::Check,
            FieldKind::Multi => vett_view::FormFieldKind::Multi,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormFieldSpec {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    /// For `select` and `multi`.
    #[serde(default)]
    pub options: Vec<String>,
    /// The initial value (a string, a bool for `check`, a list for `multi`).
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    pub label: String,
    pub action: String,
    #[serde(default)]
    pub args: Option<serde_json::Value>,
}

/// One page of a `tabs` widget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub title: String,
    pub child: Node,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub tone: Option<Tone>,
}

/// How a click on a `tabs` title changes the view (GUI): `state[state_key] = index`
/// (1-based). The TUI accepts it, so one tree serves both surfaces, and switches pages
/// through keys the view binds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabSelect {
    pub state_key: String,
}

/// Which side a `sidebar`'s panel is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Left,
    Right,
}

fn yes() -> bool {
    true
}

/// How text sits in table cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

/// A TUI widget. See the vocabulary table in the tab-model spec.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TuiWidget {
    /// Children top to bottom.
    Col {
        children: Vec<Node>,
        /// One per child; missing ones are `{ fill = 1 }`.
        #[serde(default)]
        sizes: Option<Vec<Size>>,
        #[serde(default)]
        gap: Option<u16>,
    },
    /// Children left to right.
    Row {
        children: Vec<Node>,
        #[serde(default)]
        sizes: Option<Vec<Size>>,
        #[serde(default)]
        gap: Option<u16>,
    },
    /// A panel around one child.
    Block {
        child: Node,
        #[serde(default)]
        title: Option<String>,
        #[serde(default = "yes")]
        border: bool,
        #[serde(default)]
        tone: Option<Tone>,
    },
    /// Two panes; `ratio` (0..1) is `a`'s share.
    Split {
        dir: Dir,
        ratio: f64,
        a: Node,
        b: Node,
    },
    /// The model's rows, with the cursor and selection.
    Table {
        /// Column keys; default the model's columns.
        #[serde(default)]
        columns: Option<Vec<String>>,
        /// Show each row's rule tag; default true.
        #[serde(default)]
        show_tags: Option<bool>,
        /// Shown when no row passes; default `"nothing here"`.
        #[serde(default)]
        empty: Option<String>,
        /// Lines between columns; default true.
        #[serde(default)]
        lines: Option<bool>,
        /// Cell text alignment; default centered.
        #[serde(default)]
        align: Option<Align>,
        /// Colour each row's text by its rule tag's tone; default true.
        #[serde(default)]
        tint: Option<bool>,
    },
    List {
        items: Vec<ListItem>,
        /// 1-based.
        #[serde(default)]
        cursor: Option<usize>,
    },
    Text {
        text: String,
        #[serde(default)]
        tone: Option<Tone>,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        dim: bool,
        /// Wrap long lines; default true.
        #[serde(default)]
        wrap: Option<bool>,
    },
    /// One rich line.
    Spans {
        spans: Vec<Span>,
    },
    Markdown {
        text: String,
    },
    Badge {
        text: String,
        #[serde(default)]
        tone: Option<Tone>,
    },
    Kv {
        pairs: Vec<Pair>,
    },
    Progress {
        value: f64,
        #[serde(default)]
        label: Option<String>,
    },
    Tree {
        nodes: Vec<TreeNode>,
        /// 1-based, in depth-first order.
        #[serde(default)]
        cursor: Option<usize>,
    },
    Form {
        id: String,
        fields: Vec<FormFieldSpec>,
        submit: Submit,
    },
    /// The key hints, of one `scope` or of all.
    Hints {
        scope: Option<vett_view::Scope>,
    },
    Empty {
        text: String,
    },
    /// Children left to right, top to bottom, in `columns` equal-width cells.
    Grid {
        children: Vec<Node>,
        #[serde(deserialize_with = "positive")]
        columns: u16,
        #[serde(default)]
        gap: Option<u16>,
        /// Rows per grid row; default an equal share of the height.
        #[serde(default)]
        row_height: Option<u16>,
    },
    /// Page titles and the selected page; the view's state says which page shows.
    Tabs {
        pages: Vec<Page>,
        /// 1-based.
        #[serde(deserialize_with = "positive")]
        selected: u16,
        /// Makes the titles clickable.
        #[serde(default)]
        select: Option<TabSelect>,
    },
    /// The child clipped to the area from row `offset`, with a scrollbar.
    Scroll {
        child: Node,
        #[serde(default)]
        offset: Option<u16>,
        #[serde(default)]
        max_height: Option<u16>,
    },
    /// A stat or summary tile.
    Card {
        title: String,
        /// The big text.
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        tone: Option<Tone>,
        #[serde(default)]
        child: Option<Node>,
    },
    /// A fixed-width side panel beside a flexible main area.
    Sidebar {
        side: Node,
        main: Node,
        /// Cells; default 24.
        #[serde(default)]
        width: Option<u16>,
        #[serde(default)]
        position: Option<Side>,
    },
    /// `top` in a panel centred over `child`.
    Overlay {
        child: Node,
        top: Node,
        /// Percent of the area; default 60 wide, 50 high.
        #[serde(default)]
        width: Option<u16>,
        #[serde(default)]
        height: Option<u16>,
        #[serde(default)]
        title: Option<String>,
    },
    /// Drawn by the package: see `vett_sdk::Package::cells`.
    Component {
        id: String,
        /// In rows; else what the space has.
        #[serde(default)]
        height: Option<u16>,
        /// Keys that go to it while it shows.
        #[serde(default, deserialize_with = "vett_view::canvas_keys")]
        keys: Vec<String>,
    },
    /// Direct drawing, in cells; see [`vett_view::CanvasOp`].
    Canvas {
        #[serde(deserialize_with = "vett_view::canvas_ops")]
        ops: Vec<vett_view::CanvasOp>,
        /// Keys that go to the view as input while the canvas shows.
        #[serde(default, deserialize_with = "vett_view::canvas_keys")]
        keys: Vec<String>,
    },
    /// Empty space; in a `col` or `row` without a size for it, `size` cells.
    Spacer {
        #[serde(default)]
        size: Option<u16>,
    },
}

impl TuiWidget {
    /// Every `form` in the tree, in drawing order.
    pub fn forms(&self) -> Vec<&TuiWidget> {
        let mut out = Vec::new();
        self.walk(&mut |w| {
            if matches!(w, TuiWidget::Form { .. }) {
                out.push(w);
            }
        });
        out
    }

    /// The forms in popups.
    pub fn popup_forms(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.walk(&mut |w| {
            if let TuiWidget::Overlay { top, .. } = w {
                out.extend(top.0.forms().into_iter().filter_map(|f| match f {
                    TuiWidget::Form { id, .. } => Some(id.as_str()),
                    _ => None,
                }));
            }
        });
        out
    }

    /// The keys the shown canvases take.
    pub fn captured_keys(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.walk(&mut |w| {
            if let TuiWidget::Canvas { keys, .. } = w {
                out.extend(keys.iter().map(String::as_str));
            }
        });
        out
    }

    /// The component that takes `key` while it shows.
    pub fn component_for(&self, key: &str) -> Option<&str> {
        let mut found = None;
        self.walk(&mut |w| {
            if let TuiWidget::Component { id, keys, .. } = w
                && keys.iter().any(|k| k == key)
            {
                found = Some(id.as_str());
            }
        });
        found
    }

    /// Whether the tree has a `table`.
    pub fn has_table(&self) -> bool {
        let mut found = false;
        self.walk(&mut |w| found |= matches!(w, TuiWidget::Table { .. }));
        found
    }

    fn walk<'a>(&'a self, f: &mut impl FnMut(&'a TuiWidget)) {
        f(self);
        match self {
            TuiWidget::Col { children, .. }
            | TuiWidget::Row { children, .. }
            | TuiWidget::Grid { children, .. } => {
                for c in children {
                    c.0.walk(f);
                }
            }
            TuiWidget::Block { child, .. }
            | TuiWidget::Scroll { child, .. }
            | TuiWidget::Card {
                child: Some(child), ..
            } => child.0.walk(f),
            TuiWidget::Split { a, b, .. } => {
                a.0.walk(f);
                b.0.walk(f);
            }
            // Only the shown page: a hidden page's forms take no focus.
            TuiWidget::Tabs {
                pages, selected, ..
            } => {
                if let Some(p) = selected_page(pages, *selected) {
                    p.child.0.walk(f);
                }
            }
            TuiWidget::Sidebar {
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
            TuiWidget::Overlay { child, top, .. } => {
                child.0.walk(f);
                top.0.walk(f);
            }
            _ => {}
        }
    }
}

impl DefaultView for TuiWidget {
    /// A block titled with the tab, holding its table and the key hints.
    fn table(model: &ViewModel<'_>) -> Self {
        TuiWidget::Block {
            child: TuiWidget::Col {
                children: vec![
                    TuiWidget::Table {
                        columns: None,
                        show_tags: None,
                        empty: None,
                        lines: None,
                        align: None,
                        tint: None,
                    }
                    .into(),
                    TuiWidget::Hints { scope: None }.into(),
                ],
                sizes: Some(vec![Size::Fill(1), Size::Len(1)]),
                gap: None,
            }
            .into(),
            title: Some(model.title.to_owned()),
            border: true,
            tone: None,
        }
    }
}

/// The page a 1-based `selected` shows (the last when past the end).
pub fn selected_page(pages: &[Page], selected: u16) -> Option<&Page> {
    pages
        .get(usize::from(selected.max(1)) - 1)
        .or_else(|| pages.last())
}

/// A whole number from 1, however it is written (`2` or `2.0`).
fn positive<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    let n = f64::deserialize(d)?;
    if n.fract() != 0.0 || !(1.0..=f64::from(u16::MAX)).contains(&n) {
        return Err(de::Error::custom(format!(
            "expected a whole number from 1, got {n}"
        )));
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked whole and in range above"
    )]
    Ok(n as u16)
}
