//! The TUI's widget set: the core vocabulary of the tab-model spec, as a serde enum tagged by
//! `type`. Views (`<tab>.tui` exports) return trees of these; [`super::render`] draws them.
//!
//! Every widget denies unknown fields, so a typo in a view is an error naming the field, not
//! a silently ignored key. Lists accept an empty Luau table whether it crosses as `[]` or
//! `{}`.

use std::borrow::Cow;
use std::fmt;

use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use vett_engine::LuauType;
use vett_view::{DefaultView, ViewModel};

/// The name of the recursive Luau type alias for a widget (see [`TuiWidget::luau_decl`]).
pub const LUAU_NAME: &str = "TuiWidget";

/// A colour intent. Spec tones are `info`, `success`, `warning`, `danger`, `muted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, LuauType)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Info,
    Success,
    Warning,
    Danger,
    Muted,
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

/// One child widget. A newtype so the Luau type can name the recursive alias instead of
/// expanding forever.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Node(pub Box<TuiWidget>);

impl LuauType for Node {
    fn luau_type() -> Cow<'static, str> {
        Cow::Borrowed(LUAU_NAME)
    }
}

impl From<TuiWidget> for Node {
    fn from(w: TuiWidget) -> Self {
        Node(Box::new(w))
    }
}

/// A layout size: `{ fill = n }`, `{ len = n }` or `{ pct = n }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, LuauType)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, LuauType)]
pub enum Dir {
    #[serde(rename = "h")]
    H,
    #[serde(rename = "v")]
    V,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub tone: Option<Tone>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
#[serde(deny_unknown_fields)]
pub struct TreeNode {
    pub text: String,
    #[serde(default)]
    pub tone: Option<Tone>,
    #[serde(default, deserialize_with = "list")]
    pub children: Vec<TreeChild>,
    #[serde(default)]
    pub id: Option<String>,
}

/// The name of the recursive Luau type alias for a tree node.
pub const LUAU_TREE_NAME: &str = "TuiTreeNode";

/// A tree node's child: a newtype so the Luau type names the recursive alias.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TreeChild(pub TreeNode);

impl LuauType for TreeChild {
    fn luau_type() -> Cow<'static, str> {
        Cow::Borrowed(LUAU_TREE_NAME)
    }
}

/// A form field's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, LuauType)]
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
#[serde(deny_unknown_fields)]
pub struct FormFieldSpec {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    /// For `select` and `multi`.
    #[serde(default, deserialize_with = "list")]
    pub options: Vec<String>,
    /// The initial value (a string, a bool for `check`, a list for `multi`).
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    pub label: String,
    pub action: String,
    #[serde(default)]
    pub args: Option<serde_json::Value>,
}

/// One page of a `tabs` widget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, LuauType)]
#[serde(deny_unknown_fields)]
pub struct TabSelect {
    pub state_key: String,
}

/// Which side a `sidebar`'s panel is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, LuauType)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, LuauType)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

/// A TUI widget. See the vocabulary table in the tab-model spec.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, LuauType)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TuiWidget {
    /// Children top to bottom.
    Col {
        #[serde(deserialize_with = "list")]
        children: Vec<Node>,
        /// One per child; missing ones are `{ fill = 1 }`.
        #[serde(default)]
        sizes: Option<Vec<Size>>,
        #[serde(default)]
        gap: Option<u16>,
    },
    /// Children left to right.
    Row {
        #[serde(deserialize_with = "list")]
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
        #[serde(deserialize_with = "list")]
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
        #[serde(deserialize_with = "list")]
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
        #[serde(deserialize_with = "list")]
        pairs: Vec<Pair>,
    },
    Progress {
        value: f64,
        #[serde(default)]
        label: Option<String>,
    },
    Tree {
        #[serde(deserialize_with = "list")]
        nodes: Vec<TreeNode>,
        /// 1-based, in depth-first order.
        #[serde(default)]
        cursor: Option<usize>,
    },
    Form {
        id: String,
        #[serde(deserialize_with = "list")]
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
        #[serde(deserialize_with = "list")]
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
        #[serde(deserialize_with = "list")]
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
    /// Empty space; in a `col` or `row` without a size for it, `size` cells.
    Spacer {
        #[serde(default)]
        size: Option<u16>,
    },
}

impl TuiWidget {
    /// `type TuiTreeNode = ...` and `type TuiWidget = ...`: Luau declarations of the whole
    /// widget set (the two recursive aliases it refers to).
    pub fn luau_decl() -> String {
        format!(
            "type {LUAU_TREE_NAME} = {}\ntype {LUAU_NAME} = {}",
            TreeNode::luau_type(),
            Self::luau_type()
        )
    }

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

/// A whole number from 1 (Luau numbers may cross as floats).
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

/// A list that also accepts an empty table encoded as `{}`.
fn list<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct V<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> Result<Vec<T>, A::Error> {
            let mut out = Vec::new();
            while let Some(v) = s.next_element()? {
                out.push(v);
            }
            Ok(out)
        }
        fn visit_map<A: de::MapAccess<'de>>(self, mut m: A) -> Result<Vec<T>, A::Error> {
            if m.next_key::<de::IgnoredAny>()?.is_some() {
                return Err(de::Error::custom("expected a list, got a table with keys"));
            }
            Ok(Vec::new())
        }
    }
    d.deserialize_any(V(std::marker::PhantomData))
}
