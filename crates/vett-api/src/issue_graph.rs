//! The issue dependency graph and work plan over the wire, and their text renderings
//! (terminal tree, Graphviz dot, Mermaid) shared by the CLI and the TUI.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::{BoardStatusDto, ItemStateDto, ScopeParam, WarningDto};

/// Which issues by state; unset: open ones, and closed ones while they block an open one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(rename_all = "snake_case")]
pub enum GraphStateParam {
    Open,
    Closed,
    All,
}

/// Query of `GET /v1/forge/issues/graph` and `GET /v1/forge/issues/plan`. Filters combine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssueGraphParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Comma-separated project selectors (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<GraphStateParam>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    /// Comma-separated labels it must all have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<String>,
    /// A login, or `@me`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// A login, or `@me`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Board Status name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// `N` (in the only repository in scope) or `owner/name#N`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// Text in the title, or `#N`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Fetch from GitHub instead of reusing a recent fetch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh: bool,
    /// Plan only: a number of developers, or comma-separated logins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devs: Option<String>,
    /// Plan only: a previous plan's lanes to keep, as comma-separated `owner/name#N=lane`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<String>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, vett_engine::LuauType,
)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatusDto {
    Ready,
    Blocked,
    InProgress,
    /// Open, unblocked, with open sub-issues.
    Epic,
    Done,
}

impl NodeStatusDto {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Blocked => "blocked",
            Self::InProgress => "in progress",
            Self::Epic => "epic",
            Self::Done => "done",
        }
    }

    /// Fill colour in diagrams.
    fn fill(self) -> &'static str {
        match self {
            Self::Ready => "#c8e6c9",
            Self::Blocked => "#ffcdd2",
            Self::InProgress => "#fff59d",
            Self::Epic => "#bbdefb",
            Self::Done => "#e0e0e0",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Blocked => "blocked",
            Self::InProgress => "progress",
            Self::Epic => "epic",
            Self::Done => "done",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GraphPrDto {
    pub number: u64,
    pub title: String,
    pub state: ItemStateDto,
    pub url: String,
}

/// One issue of the graph. Keys are `owner/name#N`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GraphNodeDto {
    pub key: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: ItemStateDto,
    pub status: NodeStatusDto,
    pub url: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub assignees: Vec<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub board_status: Option<BoardStatusDto>,
    /// Its parent's key, when the parent is in the graph.
    #[serde(default)]
    pub parent: Option<String>,
    /// Keys of its blockers in the graph (open or closed).
    #[serde(default)]
    pub blocked_by: Vec<String>,
    #[serde(default)]
    pub closing_prs: Vec<GraphPrDto>,
    pub size: u32,
    /// Not selected by the filters: shown because it blocks a selected issue.
    #[serde(default)]
    pub context: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BlockedDto {
    pub key: String,
    /// Its open blockers.
    pub by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CriticalPathDto {
    /// `null`: issues in no milestone.
    pub milestone: Option<String>,
    /// First blocker first.
    pub path: Vec<String>,
}

/// `GET /v1/forge/issues/graph`: the filtered graph and its views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssueGraphDto {
    /// Selected issues, then context issues, each in key order.
    pub nodes: Vec<GraphNodeDto>,
    /// Open issues with no open blockers and no open sub-issues.
    pub ready: Vec<String>,
    pub blocked: Vec<BlockedDto>,
    /// The longest blocker chain per milestone, longest first.
    pub critical_paths: Vec<CriticalPathDto>,
    /// Issues that block each other in a circle: errors to fix.
    pub cycles: Vec<Vec<String>>,
    #[serde(default)]
    pub warnings: Vec<WarningDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct LaneDto {
    pub name: String,
    pub load: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PlanItemDto {
    pub key: String,
    pub title: String,
    pub url: String,
    pub status: NodeStatusDto,
    /// From 0; every blocker in the plan is in an earlier wave.
    pub wave: usize,
    /// Index into the plan's lanes.
    pub lane: usize,
    pub size: u32,
    /// Kept in its lane by an existing assignee.
    pub pinned: bool,
    /// In the lane the previous plan (`keep`) gave it.
    #[serde(default)]
    pub kept: bool,
    pub blocked_by: Vec<String>,
    /// Open blockers outside the plan.
    pub waiting_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct HandoffDto {
    pub from: String,
    pub to: String,
    pub from_lane: usize,
    pub to_lane: usize,
}

/// `GET /v1/forge/issues/plan`: the open work in waves and lanes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssuePlanDto {
    pub lanes: Vec<LaneDto>,
    pub waves: usize,
    /// By lane, wave, then key.
    pub items: Vec<PlanItemDto>,
    pub handoffs: Vec<HandoffDto>,
    /// Left out of the plan: they block each other in a circle.
    pub cycles: Vec<Vec<String>>,
    #[serde(default)]
    pub warnings: Vec<WarningDto>,
}

/// Turns `owner/name#N` into `#N` when every key is in one repository.
struct Labels {
    single_repo: bool,
}

impl Labels {
    fn new<'a>(keys: impl IntoIterator<Item = &'a str>) -> Self {
        let repos: BTreeSet<&str> = keys
            .into_iter()
            .map(|k| k.rsplit_once('#').map_or(k, |(r, _)| r))
            .collect();
        Self {
            single_repo: repos.len() <= 1,
        }
    }

    fn short<'a>(&self, key: &'a str) -> &'a str {
        match key.rfind('#') {
            Some(i) if self.single_repo => &key[i..],
            _ => key,
        }
    }

    fn list(&self, keys: &[String]) -> String {
        keys.iter()
            .map(|k| self.short(k))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// `text` cut to `max` characters, with `…` when cut.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

const TITLE_MAX: usize = 48;

/// The tree of [`graph_tree`]: sub-issues under their parents.
struct Tree<'a> {
    labels: Labels,
    by_key: BTreeMap<&'a str, &'a GraphNodeDto>,
    children: BTreeMap<&'a str, Vec<&'a GraphNodeDto>>,
    seen: BTreeSet<&'a str>,
    out: String,
}

impl<'a> Tree<'a> {
    fn line(&self, n: &GraphNodeDto) -> String {
        let mut s = format!(
            "{} {}  [{}]",
            self.labels.short(&n.key),
            clip(&n.title, TITLE_MAX),
            n.status.as_str()
        );
        let by: Vec<String> = n
            .blocked_by
            .iter()
            .filter(|b| {
                self.by_key
                    .get(b.as_str())
                    .is_some_and(|bn| bn.state == ItemStateDto::Open)
            })
            .cloned()
            .collect();
        if !by.is_empty() {
            let _ = write!(s, " ← blocked by {}", self.labels.list(&by));
        }
        if n.context {
            s.push_str(" (outside the filters)");
        }
        s
    }

    /// Writes `node` and its sub-tree; `last` is `None` for a top-level node, else whether
    /// it is its parent's last child.
    fn walk(&mut self, node: &'a GraphNodeDto, prefix: &str, last: Option<bool>) {
        if !self.seen.insert(node.key.as_str()) {
            return;
        }
        let (branch, more) = match last {
            None => ("", ""),
            Some(true) => ("└─ ", "   "),
            Some(false) => ("├─ ", "│  "),
        };
        let line = self.line(node);
        let _ = writeln!(self.out, "{prefix}{branch}{line}");
        let kids = self
            .children
            .get(node.key.as_str())
            .cloned()
            .unwrap_or_default();
        let next = format!("{prefix}{more}");
        for (i, kid) in kids.iter().enumerate() {
            self.walk(kid, &next, Some(i + 1 == kids.len()));
        }
    }
}

/// A terminal tree: sub-issues under their parent, each line with its status and open
/// blockers; one heading per repository when there are several.
pub fn graph_tree(graph: &IssueGraphDto) -> String {
    let by_key: BTreeMap<&str, &GraphNodeDto> =
        graph.nodes.iter().map(|n| (n.key.as_str(), n)).collect();
    let mut children: BTreeMap<&str, Vec<&GraphNodeDto>> = BTreeMap::new();
    let mut roots: BTreeMap<&str, Vec<&GraphNodeDto>> = BTreeMap::new();
    for n in &graph.nodes {
        match n.parent.as_deref().filter(|p| by_key.contains_key(p)) {
            Some(p) => children.entry(p).or_default().push(n),
            None => roots.entry(n.repo.as_str()).or_default().push(n),
        }
    }
    let mut tree = Tree {
        labels: Labels::new(graph.nodes.iter().map(|n| n.key.as_str())),
        by_key,
        children,
        seen: BTreeSet::new(),
        out: String::new(),
    };
    let many = roots.len() > 1;
    for (repo, nodes) in &roots {
        if many {
            let _ = writeln!(tree.out, "{repo}");
        }
        let indent = if many { "  " } else { "" };
        for n in nodes {
            tree.walk(n, indent, None);
        }
    }
    tree.out
}

fn dot_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A Graphviz digraph: blockers point at what they block, dashed lines join parents to
/// their sub-issues, nodes are filled by status and context nodes dashed.
pub fn graph_dot(graph: &IssueGraphDto) -> String {
    let labels = Labels::new(graph.nodes.iter().map(|n| n.key.as_str()));
    let present: BTreeSet<&str> = graph.nodes.iter().map(|n| n.key.as_str()).collect();
    let mut out = String::from(
        "digraph issues {\n  rankdir=LR;\n  node [shape=box, style=\"rounded,filled\", fontname=\"Helvetica\"];\n",
    );
    for n in &graph.nodes {
        let style = if n.context {
            ", style=\"rounded,filled,dashed\""
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "  \"{}\" [label=\"{} {}\\n{}\", fillcolor=\"{}\", URL=\"{}\"{style}];",
            dot_escape(&n.key),
            dot_escape(labels.short(&n.key)),
            dot_escape(&clip(&n.title, TITLE_MAX)),
            n.status.as_str(),
            n.status.fill(),
            dot_escape(&n.url),
        );
    }
    for n in &graph.nodes {
        if let Some(p) = n.parent.as_deref().filter(|p| present.contains(p)) {
            let _ = writeln!(
                out,
                "  \"{}\" -> \"{}\" [style=dashed, arrowhead=none, color=gray50];",
                dot_escape(p),
                dot_escape(&n.key)
            );
        }
        for b in n.blocked_by.iter().filter(|b| present.contains(b.as_str())) {
            let _ = writeln!(
                out,
                "  \"{}\" -> \"{}\";",
                dot_escape(b),
                dot_escape(&n.key)
            );
        }
    }
    out.push_str("}\n");
    out
}

/// A Mermaid node id for `key`.
fn mermaid_id(key: &str) -> String {
    let mut id = String::from("i_");
    id.extend(
        key.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }),
    );
    id
}

/// Text safe inside a quoted Mermaid label.
fn mermaid_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("#quot;"),
            '#' => out.push_str("#35;"),
            '<' => out.push_str("#lt;"),
            '>' => out.push_str("#gt;"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

const MERMAID_CLASSES: &str = "  classDef ready fill:#c8e6c9,stroke:#2e7d32\n  classDef blocked fill:#ffcdd2,stroke:#c62828\n  classDef progress fill:#fff59d,stroke:#f9a825\n  classDef epic fill:#bbdefb,stroke:#1565c0\n  classDef done fill:#e0e0e0,stroke:#757575\n  classDef context stroke-dasharray:4 3\n";

/// A Mermaid flowchart: blockers point at what they block (`-->`), parents join their
/// sub-issues with a dotted line (`-.-`), nodes are classed by status.
pub fn graph_mermaid(graph: &IssueGraphDto) -> String {
    let labels = Labels::new(graph.nodes.iter().map(|n| n.key.as_str()));
    let present: BTreeSet<&str> = graph.nodes.iter().map(|n| n.key.as_str()).collect();
    let mut out = String::from("flowchart LR\n");
    for n in &graph.nodes {
        let _ = writeln!(
            out,
            "  {}[\"{} {}\"]:::{}",
            mermaid_id(&n.key),
            mermaid_text(labels.short(&n.key)),
            mermaid_text(&clip(&n.title, TITLE_MAX)),
            n.status.class(),
        );
        if n.context {
            let _ = writeln!(out, "  class {} context", mermaid_id(&n.key));
        }
    }
    for n in &graph.nodes {
        if let Some(p) = n.parent.as_deref().filter(|p| present.contains(p)) {
            let _ = writeln!(out, "  {} -.- {}", mermaid_id(p), mermaid_id(&n.key));
        }
        for b in n.blocked_by.iter().filter(|b| present.contains(b.as_str())) {
            let _ = writeln!(out, "  {} --> {}", mermaid_id(b), mermaid_id(&n.key));
        }
    }
    out.push_str(MERMAID_CLASSES);
    out
}

/// The plan as text: each lane with its issues by wave, then the hand-offs.
pub fn plan_tree(plan: &IssuePlanDto) -> String {
    let labels = Labels::new(plan.items.iter().map(|i| i.key.as_str()));
    let mut out = String::new();
    for (l, lane) in plan.lanes.iter().enumerate() {
        let _ = writeln!(out, "{} (load {})", lane.name, lane.load);
        let items: Vec<&PlanItemDto> = plan.items.iter().filter(|i| i.lane == l).collect();
        if items.is_empty() {
            out.push_str("  (nothing)\n");
        }
        for i in items {
            let mut s = format!(
                "  wave {}  {} {}",
                i.wave + 1,
                labels.short(&i.key),
                clip(&i.title, TITLE_MAX)
            );
            if i.size != 1 {
                let _ = write!(s, "  (size {})", i.size);
            }
            let from_others: Vec<String> = plan
                .handoffs
                .iter()
                .filter(|h| h.to == i.key)
                .map(|h| {
                    format!(
                        "{} from {}",
                        labels.short(&h.from),
                        plan.lanes[h.from_lane].name
                    )
                })
                .collect();
            if !from_others.is_empty() {
                let _ = write!(s, "  ← waits on {}", from_others.join(", "));
            }
            if !i.waiting_on.is_empty() {
                let _ = write!(s, "  ← outside the plan: {}", labels.list(&i.waiting_on));
            }
            if i.pinned {
                s.push_str("  (assigned)");
            }
            let _ = writeln!(out, "{s}");
        }
    }
    if plan.handoffs.is_empty() {
        out.push_str("\nNo hand-offs between lanes.\n");
    } else {
        let _ = writeln!(out, "\nHand-offs ({}):", plan.handoffs.len());
        for h in &plan.handoffs {
            let _ = writeln!(
                out,
                "  {} ({}) → {} ({})",
                labels.short(&h.from),
                plan.lanes[h.from_lane].name,
                labels.short(&h.to),
                plan.lanes[h.to_lane].name
            );
        }
    }
    out
}

/// The plan as a Mermaid swimlane: one subgraph per lane, nodes tagged with their wave,
/// hand-offs drawn thick and red.
pub fn plan_mermaid(plan: &IssuePlanDto) -> String {
    let labels = Labels::new(plan.items.iter().map(|i| i.key.as_str()));
    let mut out = String::from("flowchart LR\n");
    for (l, lane) in plan.lanes.iter().enumerate() {
        let _ = writeln!(
            out,
            "  subgraph lane{l}[\"{} · load {}\"]",
            mermaid_text(&lane.name),
            lane.load
        );
        out.push_str("    direction LR\n");
        for i in plan.items.iter().filter(|i| i.lane == l) {
            let _ = writeln!(
                out,
                "    {}[\"W{} · {} {}\"]:::{}",
                mermaid_id(&i.key),
                i.wave + 1,
                mermaid_text(labels.short(&i.key)),
                mermaid_text(&clip(&i.title, TITLE_MAX)),
                i.status.class()
            );
        }
        out.push_str("  end\n");
    }
    let mut handoff_links = Vec::new();
    let mut link = 0usize;
    for i in &plan.items {
        for b in &i.blocked_by {
            let cross = plan.handoffs.iter().any(|h| h.from == *b && h.to == i.key);
            let arrow = if cross { "==>" } else { "-->" };
            let _ = writeln!(out, "  {} {arrow} {}", mermaid_id(b), mermaid_id(&i.key));
            if cross {
                handoff_links.push(link.to_string());
            }
            link += 1;
        }
    }
    if !handoff_links.is_empty() {
        let _ = writeln!(
            out,
            "  linkStyle {} stroke:#c62828,stroke-width:3px",
            handoff_links.join(",")
        );
    }
    out.push_str(MERMAID_CLASSES);
    out
}

/// The plan as a Graphviz digraph: one cluster per lane, hand-offs bold and red.
pub fn plan_dot(plan: &IssuePlanDto) -> String {
    let labels = Labels::new(plan.items.iter().map(|i| i.key.as_str()));
    let mut out = String::from(
        "digraph plan {\n  rankdir=LR;\n  node [shape=box, style=\"rounded,filled\", fontname=\"Helvetica\"];\n",
    );
    for (l, lane) in plan.lanes.iter().enumerate() {
        let _ = writeln!(out, "  subgraph cluster_{l} {{");
        let _ = writeln!(
            out,
            "    label=\"{} · load {}\";",
            dot_escape(&lane.name),
            lane.load
        );
        for i in plan.items.iter().filter(|i| i.lane == l) {
            let _ = writeln!(
                out,
                "    \"{}\" [label=\"W{} · {} {}\", fillcolor=\"{}\", URL=\"{}\"];",
                dot_escape(&i.key),
                i.wave + 1,
                dot_escape(labels.short(&i.key)),
                dot_escape(&clip(&i.title, TITLE_MAX)),
                i.status.fill(),
                dot_escape(&i.url),
            );
        }
        out.push_str("  }\n");
    }
    for i in &plan.items {
        for b in &i.blocked_by {
            let cross = plan.handoffs.iter().any(|h| h.from == *b && h.to == i.key);
            let attrs = if cross {
                " [color=\"#c62828\", penwidth=2.5]"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "  \"{}\" -> \"{}\"{attrs};",
                dot_escape(b),
                dot_escape(&i.key)
            );
        }
    }
    out.push_str("}\n");
    out
}
