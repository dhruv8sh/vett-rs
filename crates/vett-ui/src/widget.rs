//! Widget trees, in the vocabulary both renderers accept.

use serde_json::{Map, Value, json};

use crate::view::Model;

pub fn text(content: impl Into<String>, tone: Option<&str>) -> Value {
    json!({ "type": "text", "text": content.into(), "tone": tone })
}

pub fn span(content: impl Into<String>, tone: Option<&str>) -> Value {
    json!({ "text": content.into(), "tone": tone })
}

pub fn spans(spans: Vec<Value>) -> Value {
    json!({ "type": "spans", "spans": spans })
}

pub fn badge(content: impl Into<String>, tone: Option<&str>) -> Value {
    json!({ "type": "badge", "text": content.into(), "tone": tone })
}

/// One line of a [`kv`].
pub fn pair(key: &str, value: impl Into<String>, tone: Option<&str>) -> Value {
    json!({ "key": key, "value": value.into(), "tone": tone })
}

/// Pairs with an empty value are dropped.
pub fn kv(pairs: Vec<Value>) -> Value {
    let pairs: Vec<Value> = pairs
        .into_iter()
        .filter(|p| p["value"].as_str().is_some_and(|v| !v.is_empty()))
        .collect();
    json!({ "type": "kv", "pairs": pairs })
}

/// What the package draws itself: `Package::component` on the desktop, `Package::cells` in the
/// terminal. `keys` go to it while it shows.
pub fn component(id: &str, keys: &[&str]) -> Value {
    json!({ "type": "component", "id": id, "keys": keys })
}

pub fn block(title: Option<&str>, child: Value, tone: Option<&str>) -> Value {
    json!({ "type": "block", "title": title, "child": child, "tone": tone })
}

/// Children top to bottom; `sizes` empty means equal shares.
pub fn col(children: Vec<Value>, sizes: Vec<Value>) -> Value {
    stack("col", children, sizes)
}

/// Children left to right.
pub fn row(children: Vec<Value>, sizes: Vec<Value>) -> Value {
    stack("row", children, sizes)
}

fn stack(kind: &str, children: Vec<Value>, sizes: Vec<Value>) -> Value {
    let sizes = (!sizes.is_empty()).then_some(sizes);
    json!({ "type": kind, "children": children, "sizes": sizes })
}

pub fn fill(n: u16) -> Value {
    json!({ "fill": n })
}

pub fn len(n: u16) -> Value {
    json!({ "len": n })
}

pub fn pct(n: u16) -> Value {
    json!({ "pct": n })
}

pub fn split(dir: &str, ratio: f64, a: Value, b: Value) -> Value {
    json!({ "type": "split", "dir": dir, "ratio": ratio, "a": a, "b": b })
}

/// What a [`table`] changes from the renderer's defaults.
#[derive(Debug, Clone, Default)]
pub struct TableOpts {
    /// Column keys; default the tab's columns.
    pub columns: Option<Vec<String>>,
    pub show_tags: Option<bool>,
    /// `false` stops colouring rows by their rule tag.
    pub tint: Option<bool>,
    /// `left`, `center` or `right`.
    pub align: Option<&'static str>,
}

pub fn table(empty: &str, opts: TableOpts) -> Value {
    json!({
        "type": "table",
        "empty": empty,
        "columns": opts.columns,
        "show_tags": opts.show_tags,
        "tint": opts.tint,
        "align": opts.align,
    })
}

/// `cursor` is 1-based.
pub fn list(items: Vec<Value>, cursor: Option<usize>) -> Value {
    json!({ "type": "list", "items": items, "cursor": cursor })
}

/// The key hints of one `scope` (`package` or `item`), or of both.
pub fn hints(scope: Option<&str>) -> Value {
    json!({ "type": "hints", "scope": scope })
}

pub fn markdown(content: impl Into<String>) -> Value {
    json!({ "type": "markdown", "text": content.into() })
}

pub fn nothing(content: impl Into<String>) -> Value {
    json!({ "type": "empty", "text": content.into() })
}

/// A form field: `opts` adds `options`, `value`, `required`.
pub fn field_spec(key: &str, label: &str, kind: &str, opts: Value) -> Value {
    crate::merge(json!({ "key": key, "label": label, "kind": kind }), opts)
}

/// Submitting runs the tab's action `action` with the values.
pub fn form(id: &str, fields: Vec<Value>, label: &str, action: &str, args: Option<Value>) -> Value {
    json!({
        "type": "form",
        "id": id,
        "fields": fields,
        "submit": { "label": label, "action": action, "args": args },
    })
}

/// `Title (shown of total) · extra`.
pub fn title(model: Model<'_>, extra: &str) -> String {
    let (shown, total) = (model.shown(), model.total());
    let mut t = if total == shown {
        format!("{} ({shown})", model.title())
    } else {
        format!("{} ({shown} of {total})", model.title())
    };
    if !extra.is_empty() {
        t.push_str(" · ");
        t.push_str(extra);
    }
    t
}

/// Rule counts as spans, `rules` being `(name, label, tone)`.
pub fn counts(model: Model<'_>, rules: &[(&str, &str, &str)]) -> Value {
    let mut out = Vec::new();
    for (name, label, tone) in rules {
        let n = model.rule_count(name);
        if n > 0 {
            if !out.is_empty() {
                out.push(json!({ "text": "  ", "dim": true }));
            }
            out.push(json!({ "text": format!("{label} {n}"), "tone": tone, "bold": true }));
        }
    }
    if out.is_empty() {
        let what = if model.failed() {
            "could not refresh"
        } else if model.loading() {
            "loading…"
        } else {
            "nothing needs attention"
        };
        out.push(json!({ "text": what, "dim": true }));
    }
    spans(out)
}

/// Children left to right, top to bottom, in `columns` equal cells.
pub fn grid(
    children: Vec<Value>,
    columns: usize,
    gap: Option<u16>,
    row_height: Option<u16>,
) -> Value {
    json!({ "type": "grid", "children": children, "columns": columns, "gap": gap, "row_height": row_height })
}

/// One sub-page of [`tabs`].
#[derive(Debug, Clone)]
pub struct TabPage {
    pub title: String,
    pub child: Value,
    pub badge: Option<String>,
    pub tone: Option<String>,
}

impl TabPage {
    pub fn new(title: impl Into<String>, child: Value) -> Self {
        Self {
            title: title.into(),
            child,
            badge: None,
            tone: None,
        }
    }
}

/// Sub-pages, `selected` 1-based. With `state_key` the desktop's titles set
/// `state[state_key]`; the terminal switches through [`crate::page_commands`].
pub fn tabs(pages: Vec<TabPage>, selected: usize, state_key: Option<&str>) -> Value {
    let pages: Vec<Value> = pages
        .into_iter()
        .map(|p| json!({ "title": p.title, "child": p.child, "badge": p.badge, "tone": p.tone }))
        .collect();
    let select = state_key.map(|k| json!({ "state_key": k }));
    json!({ "type": "tabs", "pages": pages, "selected": selected, "select": select })
}

/// [`tabs`] where only the selected page is built: `selected` is clamped to the pages, and
/// `build(i)` (0-based) is called for it alone. `pages` holds the titles, badges and tones;
/// their `child` is replaced.
pub fn paged(
    pages: Vec<TabPage>,
    selected: i64,
    state_key: &str,
    build: impl FnOnce(usize) -> Value,
) -> Value {
    let n = pages.len().max(1);
    let selected = usize::try_from(selected).unwrap_or(1).clamp(1, n);
    let mut build = Some(build);
    let pages = pages
        .into_iter()
        .enumerate()
        .map(|(i, mut p)| {
            p.child = match build.take_if(|_| i + 1 == selected) {
                Some(f) => f(i),
                None => nothing(""),
            };
            p
        })
        .collect();
    tabs(pages, selected, Some(state_key))
}

/// A scrollable region; `offset` is the terminal's first row.
pub fn scroll(child: Value, offset: Option<u16>, max_height: Option<u16>) -> Value {
    json!({ "type": "scroll", "child": child, "offset": offset, "max_height": max_height })
}

/// A stat tile: `opts` adds `value`, `subtitle`, `tone`, `child`.
pub fn card(title: &str, opts: Value) -> Value {
    crate::merge(json!({ "type": "card", "title": title }), opts)
}

/// A fixed-width `side` panel beside `main`; `position` is `left` (default) or `right`.
pub fn sidebar(side: Value, main: Value, width: Option<u16>, position: Option<&str>) -> Value {
    json!({ "type": "sidebar", "side": side, "main": main, "width": width, "position": position })
}

/// Empty space inside a `col` or `row`.
pub fn spacer(size: Option<u16>) -> Value {
    json!({ "type": "spacer", "size": size })
}

/// Desktop only: runs `effect` when clicked.
pub fn button(label: &str, effect: Value) -> Value {
    json!({ "type": "button", "label": label, "effect": effect })
}

/// Desktop only.
pub fn link(label: impl Into<String>, url: impl Into<String>) -> Value {
    json!({ "type": "link", "text": label.into(), "url": url.into() })
}

/// A row of buttons and links; `None` when there are none.
pub fn toolbar(items: Vec<Value>) -> Option<Value> {
    (!items.is_empty()).then(|| row(items, Vec::new()))
}

/// A progress bar for the terminal, drawn as text: the terminal's `progress` widget paints
/// its background. `value` is 0..1.
pub fn progress_bar(value: f64, width: usize, tone: Option<&str>) -> Value {
    let value = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "within 0..=width"
    )]
    let done = (value * width as f64).round() as usize;
    spans(vec![
        span("█".repeat(done), tone),
        json!({ "text": "░".repeat(width - done.min(width)), "dim": true }),
        span(format!(" {:.0}%", value * 100.0), None),
    ])
}

/// `main` beside (`dir = "h"`) or above (`"v"`) `detail`, if there is one.
pub fn master_detail(main: Value, detail: Option<Value>, dir: &str, ratio: f64) -> Value {
    match detail {
        Some(d) => split(dir, ratio, main, d),
        None => main,
    }
}

/// A grid of `cards` above `body`.
pub fn dashboard(
    cards: Vec<Value>,
    body: Value,
    columns: usize,
    height: Option<u16>,
    gap: Option<u16>,
) -> Value {
    if cards.is_empty() {
        return body;
    }
    let columns = columns.max(1);
    let rows = u16::try_from(cards.len().div_ceil(columns)).unwrap_or(u16::MAX);
    let height = height.unwrap_or_else(|| rows.saturating_mul(4));
    col(
        vec![grid(cards, columns, gap, None), body],
        vec![len(height), fill(1)],
    )
}

/// `pane` with the highlighted item's `actions` (a [`toolbar`]) inside it: under its title,
/// or at its foot.
pub fn with_actions(pane: Value, actions: Option<Value>, foot: bool) -> Value {
    let Some(actions) = actions else {
        return pane;
    };
    let boxed = pane["type"] == "block";
    let inner = if boxed {
        pane["child"].clone()
    } else {
        pane.clone()
    };
    let stacked = if foot {
        col(vec![inner, actions], vec![fill(1), len(1)])
    } else {
        col(vec![actions, inner], vec![len(1), fill(1)])
    };
    if boxed {
        crate::merge(pane, json!({ "child": stacked }))
    } else {
        stacked
    }
}

/// The desktop's package toolbar above the body.
pub fn with_toolbar(top: Option<Value>, body: Value) -> Value {
    match top {
        Some(top) => col(vec![top, body], vec![len(36), fill(1)]),
        None => body,
    }
}

/// The standard tab layout: an optional header line, the main pane (with an optional detail
/// pane) and the key hints; an open wizard is a popup over it all.
///
/// Global actions (the shell's) are never in a page. The package's are its toolbar (desktop)
/// and the last hint line (terminal). The highlighted item's are `actions` (desktop: buttons
/// in the detail pane, or at the foot of the main pane while that is closed) and
/// `item_hints` (terminal: their own hint line).
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub header: Option<Value>,
    pub main: Value,
    pub detail: Option<Value>,
    pub actions: Option<Value>,
    pub wizard: Option<Value>,
    /// Percent of each side; default 80.
    pub wizard_size: Option<u16>,
    /// `h` (default) or `v`.
    pub dir: Option<&'static str>,
    /// The main pane's share beside the detail; default 0.6.
    pub ratio: Option<f64>,
    /// `false` leaves the hint lines out.
    pub no_hints: bool,
    /// `Some`: the package's hints are their own line; `Some(true)` adds the item's above.
    pub item_hints: Option<bool>,
}

pub fn page(opts: Page) -> Value {
    let (mut children, mut sizes) = (Vec::new(), Vec::new());
    if let Some(h) = opts.header {
        children.push(h);
        sizes.push(len(1));
    }
    let main = match opts.detail {
        Some(detail) => split(
            opts.dir.unwrap_or("h"),
            opts.ratio.unwrap_or(0.6),
            opts.main,
            with_actions(detail, opts.actions, false),
        ),
        None => with_actions(opts.main, opts.actions, true),
    };
    children.push(main);
    sizes.push(fill(1));
    if !opts.no_hints {
        if opts.item_hints == Some(true) {
            children.push(hints(Some("item")));
            sizes.push(len(1));
        }
        children.push(hints(opts.item_hints.map(|_| "package")));
        sizes.push(len(1));
    }
    let page = col(children, sizes);
    match opts.wizard {
        Some(top) => {
            let size = opts.wizard_size.unwrap_or(80);
            let mut m = Map::new();
            m.insert("type".into(), "overlay".into());
            m.insert("child".into(), page);
            m.insert("top".into(), top);
            m.insert("width".into(), size.into());
            m.insert("height".into(), size.into());
            Value::Object(m)
        }
        None => page,
    }
}

/// `top` in a panel titled `title` centred over `child`; `width`/`height` are percent.
pub fn overlay(
    child: Value,
    top: Value,
    width: Option<u16>,
    height: Option<u16>,
    title: Option<&str>,
) -> Value {
    json!({ "type": "overlay", "child": child, "top": top, "width": width, "height": height, "title": title })
}
