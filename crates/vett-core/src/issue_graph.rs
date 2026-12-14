//! The dependency graph across issues: sub-issue parents and `blocked by` edges, the views
//! built on it (ready, blocked, critical path, cycles) and a split of the open work into
//! parallel lanes. Pure: the forge fetches [`GraphIssue`]s, everything else happens here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::forge::{BoardStatus, ItemState, LinkedPr};
use crate::project::RepoSlug;

/// One issue in one repository.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct IssueKey {
    pub repo: RepoSlug,
    pub number: u64,
}

impl IssueKey {
    pub fn new(repo: RepoSlug, number: u64) -> Self {
        Self { repo, number }
    }
}

impl fmt::Display for IssueKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

/// An issue with its links, as the forge reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphIssue {
    pub key: IssueKey,
    pub title: String,
    pub state: ItemState,
    pub url: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub assignees: Vec<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    /// Title of the milestone, if any.
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub board_status: Option<BoardStatus>,
    /// The issue this one is a sub-issue of.
    #[serde(default)]
    pub parent: Option<IssueKey>,
    /// Issues that must be done before this one.
    #[serde(default)]
    pub blocked_by: Vec<IssueKey>,
    /// Pull requests that close it (any state).
    #[serde(default)]
    pub closing_prs: Vec<LinkedPr>,
    /// Only known as another issue's parent or blocker: its own fields and links were not
    /// fetched.
    #[serde(default)]
    pub stub: bool,
}

impl GraphIssue {
    /// An issue known only by reference (another issue's parent or blocker).
    pub fn stub(key: IssueKey, title: String, state: ItemState, url: String) -> Self {
        Self {
            key,
            title,
            state,
            url,
            author: String::new(),
            assignees: Vec::new(),
            labels: Vec::new(),
            milestone: None,
            board_status: None,
            parent: None,
            blocked_by: Vec::new(),
            closing_prs: Vec::new(),
            stub: true,
        }
    }

    pub fn is_open(&self) -> bool {
        self.state == ItemState::Open
    }

    /// How much work it is: from a `size:N`, `size:M`, `estimate:N` or `points:N` label;
    /// 1 when there is none.
    pub fn size(&self) -> u32 {
        size_from_labels(&self.labels)
    }

    /// Someone is on it: its board Status says in progress or in review, or an open pull
    /// request closes it.
    pub fn in_progress(&self) -> bool {
        let on_board = self.board_status.as_ref().is_some_and(|s| {
            let name = s.name.to_ascii_lowercase();
            name.contains("progress") || name.contains("review")
        });
        on_board || self.closing_prs.iter().any(|p| p.state == ItemState::Open)
    }
}

/// The size a set of labels gives an issue: the first of `size:N`, `size/N`, `size-N`,
/// `estimate:N`, `points:N` or `sp:N` (N a number or XS, S, M, L, XL, XXL); 1 otherwise.
pub fn size_from_labels(labels: &[String]) -> u32 {
    const PREFIXES: [&str; 6] = ["size:", "size/", "size-", "estimate:", "points:", "sp:"];
    labels
        .iter()
        .find_map(|label| {
            let label = label.to_ascii_lowercase();
            let rest = PREFIXES.iter().find_map(|p| label.strip_prefix(p))?.trim();
            match rest {
                "xs" | "s" => Some(1),
                "m" => Some(2),
                "l" => Some(3),
                "xl" => Some(5),
                "xxl" => Some(8),
                n => n.parse::<u32>().ok().filter(|&n| n > 0),
            }
        })
        .unwrap_or(1)
}

/// Where an issue stands, for colouring and for the views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    /// Open, nothing open blocks it, and nobody is on it yet.
    Ready,
    /// Open, and at least one open issue blocks it.
    Blocked,
    /// Open, unblocked, and in progress or in review (board Status, or an open closing PR).
    InProgress,
    /// Open, unblocked, with open sub-issues: it is done when they are.
    Epic,
    /// Closed.
    Done,
}

/// Which issues by state. `None` in [`GraphFilter::state`] is the default: open issues, and
/// closed ones only while they block an open one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateSel {
    Open,
    Closed,
    All,
}

/// Which issues a view shows. All filters combine (and); an empty filter shows the open
/// graph.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphFilter {
    #[serde(default)]
    pub state: Option<StateSel>,
    /// Milestone title (case-insensitive).
    #[serde(default)]
    pub milestone: Option<String>,
    /// Labels it must all have (case-insensitive).
    #[serde(default)]
    pub labels: Vec<String>,
    /// A login among its assignees (case-insensitive).
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    /// Board Status name (case-insensitive).
    #[serde(default)]
    pub status: Option<String>,
    /// Its sub-tree, and everything that (transitively) blocks or depends on it.
    #[serde(default)]
    pub root: Option<IssueKey>,
    /// Text in the title (case-insensitive), or `#N` / `N`.
    #[serde(default)]
    pub query: Option<String>,
}

impl GraphFilter {
    fn matches(&self, issue: &GraphIssue) -> bool {
        let eq = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        if let Some(m) = &self.milestone
            && !issue.milestone.as_deref().is_some_and(|im| eq(im, m))
        {
            return false;
        }
        if !self
            .labels
            .iter()
            .all(|l| issue.labels.iter().any(|il| eq(il, l)))
        {
            return false;
        }
        if let Some(a) = &self.assignee
            && !issue.assignees.iter().any(|ia| eq(ia, a))
        {
            return false;
        }
        if let Some(a) = &self.author
            && !eq(&issue.author, a)
        {
            return false;
        }
        if let Some(s) = &self.status
            && !issue.board_status.as_ref().is_some_and(|b| eq(&b.name, s))
        {
            return false;
        }
        if let Some(q) = &self.query {
            let q = q.trim();
            let number = q.trim_start_matches('#').parse::<u64>().ok();
            let in_title = issue.title.to_lowercase().contains(&q.to_lowercase());
            if !(in_title || number == Some(issue.key.number)) {
                return false;
            }
        }
        true
    }
}

/// An issue that open issues block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedIssue {
    pub key: IssueKey,
    /// Its open blockers.
    pub by: Vec<IssueKey>,
}

/// The longest chain of open blockers among a milestone's open issues, first blocker first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriticalPath {
    /// `None`: issues in no milestone.
    pub milestone: Option<String>,
    pub path: Vec<IssueKey>,
}

/// One issue in a [`GraphReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportNode {
    pub issue: GraphIssue,
    pub status: NodeStatus,
    /// Not selected by the filter: shown because it blocks a selected issue.
    pub context: bool,
}

/// The filtered graph and the views of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphReport {
    /// Selected issues, then context issues, each in key order.
    pub nodes: Vec<ReportNode>,
    /// Selected open issues with no open blockers and no open sub-issues.
    pub ready: Vec<IssueKey>,
    pub blocked: Vec<BlockedIssue>,
    /// One per milestone with a chain of at least two issues, longest first.
    pub critical_paths: Vec<CriticalPath>,
    /// Groups of issues that block each other in a circle (each sorted); errors in the graph.
    pub cycles: Vec<Vec<IssueKey>>,
}

/// How many developers to plan for: a count, or their logins (existing assignees keep their
/// issues).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Devs {
    Count(usize),
    Named(Vec<String>),
}

/// One issue placed in a [`Plan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub key: IssueKey,
    pub title: String,
    pub status: NodeStatus,
    /// Wave, from 0: every in-plan blocker is in an earlier wave.
    pub wave: usize,
    /// Index into [`Plan::lanes`].
    pub lane: usize,
    pub size: u32,
    /// Kept in its lane because of an existing assignee.
    pub pinned: bool,
    /// In the lane a previous plan gave it ([`IssueGraph::plan_keeping`]).
    #[serde(default)]
    pub kept: bool,
    /// Its blockers in the plan.
    pub blocked_by: Vec<IssueKey>,
    /// Open blockers outside the plan (filtered out): it waits on them too.
    pub waiting_on: Vec<IssueKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lane {
    /// The developer's login, or `lane N`.
    pub name: String,
    /// Sum of its issues' sizes.
    pub load: u32,
}

/// A blocker and the issue it blocks, in different lanes: one developer waits on another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub from: IssueKey,
    pub to: IssueKey,
    pub from_lane: usize,
    pub to_lane: usize,
}

/// The open work split into waves (what can run in parallel) and lanes (who does it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub lanes: Vec<Lane>,
    pub waves: usize,
    /// Ordered by lane, wave, then key.
    pub items: Vec<PlanItem>,
    pub handoffs: Vec<Handoff>,
    /// Issues left out because they are in a cycle.
    pub cycles: Vec<Vec<IssueKey>>,
}

/// Issues and their parent and blocker edges. Edges to issues not in the graph are dropped.
#[derive(Debug, Clone, Default)]
pub struct IssueGraph {
    nodes: BTreeMap<IssueKey, GraphIssue>,
    children: BTreeMap<IssueKey, Vec<IssueKey>>,
    dependents: BTreeMap<IssueKey, Vec<IssueKey>>,
}

impl IssueGraph {
    /// A graph of `issues`; a fully fetched issue wins over a stub of it.
    pub fn new(issues: impl IntoIterator<Item = GraphIssue>) -> Self {
        let mut nodes: BTreeMap<IssueKey, GraphIssue> = BTreeMap::new();
        for issue in issues {
            match nodes.get(&issue.key) {
                Some(have) if !have.stub || issue.stub => {}
                _ => {
                    nodes.insert(issue.key.clone(), issue);
                }
            }
        }
        let keys: BTreeSet<IssueKey> = nodes.keys().cloned().collect();
        let mut children: BTreeMap<IssueKey, Vec<IssueKey>> = BTreeMap::new();
        let mut dependents: BTreeMap<IssueKey, Vec<IssueKey>> = BTreeMap::new();
        for issue in nodes.values_mut() {
            if issue.parent.as_ref().is_some_and(|p| !keys.contains(p)) {
                issue.parent = None;
            }
            issue.blocked_by.retain(|b| keys.contains(b));
            issue.blocked_by.sort();
            issue.blocked_by.dedup();
            if let Some(p) = &issue.parent {
                children
                    .entry(p.clone())
                    .or_default()
                    .push(issue.key.clone());
            }
            for b in &issue.blocked_by {
                dependents
                    .entry(b.clone())
                    .or_default()
                    .push(issue.key.clone());
            }
        }
        Self {
            nodes,
            children,
            dependents,
        }
    }

    pub fn get(&self, key: &IssueKey) -> Option<&GraphIssue> {
        self.nodes.get(key)
    }

    pub fn issues(&self) -> impl Iterator<Item = &GraphIssue> {
        self.nodes.values()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn is_open(&self, key: &IssueKey) -> bool {
        self.nodes.get(key).is_some_and(GraphIssue::is_open)
    }

    /// Its blockers that are still open.
    pub fn open_blockers(&self, key: &IssueKey) -> Vec<IssueKey> {
        self.nodes
            .get(key)
            .map(|i| {
                i.blocked_by
                    .iter()
                    .filter(|b| self.is_open(b))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Its direct sub-issues.
    pub fn children(&self, key: &IssueKey) -> &[IssueKey] {
        self.children.get(key).map_or(&[], Vec::as_slice)
    }

    /// The issues it blocks directly.
    pub fn dependents(&self, key: &IssueKey) -> &[IssueKey] {
        self.dependents.get(key).map_or(&[], Vec::as_slice)
    }

    fn has_open_children(&self, key: &IssueKey) -> bool {
        self.children(key).iter().any(|c| self.is_open(c))
    }

    pub fn status(&self, key: &IssueKey) -> NodeStatus {
        let Some(issue) = self.nodes.get(key) else {
            return NodeStatus::Done;
        };
        if !issue.is_open() {
            NodeStatus::Done
        } else if !self.open_blockers(key).is_empty() {
            NodeStatus::Blocked
        } else if self.has_open_children(key) {
            NodeStatus::Epic
        } else if issue.in_progress() {
            NodeStatus::InProgress
        } else {
            NodeStatus::Ready
        }
    }

    /// Open, no open blockers, and no open sub-issues (an epic is done when its sub-issues
    /// are, not started on its own).
    pub fn is_ready(&self, key: &IssueKey) -> bool {
        self.is_open(key) && self.open_blockers(key).is_empty() && !self.has_open_children(key)
    }

    /// `root`, its sub-tree, and everything that transitively blocks or depends on any of
    /// them. Empty when `root` is not in the graph.
    pub fn root_set(&self, root: &IssueKey) -> BTreeSet<IssueKey> {
        let mut tree = BTreeSet::new();
        if !self.nodes.contains_key(root) {
            return tree;
        }
        walk(root, &mut tree, |k| self.children(k).to_vec());
        let mut up = BTreeSet::new();
        let mut down = BTreeSet::new();
        for k in &tree {
            walk(k, &mut up, |k| self.nodes[k].blocked_by.clone());
            walk(k, &mut down, |k| self.dependents(k).to_vec());
        }
        tree.extend(up);
        tree.extend(down);
        tree
    }

    /// The issues `filter` selects.
    pub fn select(&self, filter: &GraphFilter) -> BTreeSet<IssueKey> {
        let scope = filter.root.as_ref().map(|r| self.root_set(r));
        let matching: Vec<&GraphIssue> = self
            .nodes
            .values()
            .filter(|i| scope.as_ref().is_none_or(|s| s.contains(&i.key)))
            .filter(|i| filter.matches(i))
            .collect();
        match filter.state {
            Some(StateSel::All) => matching.iter().map(|i| i.key.clone()).collect(),
            Some(StateSel::Open) => matching
                .iter()
                .filter(|i| i.is_open())
                .map(|i| i.key.clone())
                .collect(),
            Some(StateSel::Closed) => matching
                .iter()
                .filter(|i| !i.is_open())
                .map(|i| i.key.clone())
                .collect(),
            None => matching
                .iter()
                .filter(|i| i.is_open() || self.dependents(&i.key).iter().any(|d| self.is_open(d)))
                .map(|i| i.key.clone())
                .collect(),
        }
    }

    /// Groups of issues that block each other in a circle (strongly connected components of
    /// the blocker edges with more than one issue, or an issue blocking itself).
    pub fn cycles(&self) -> Vec<Vec<IssueKey>> {
        let mut tarjan = Tarjan::default();
        for key in self.nodes.keys() {
            if !tarjan.index.contains_key(key) {
                tarjan.visit(self, key);
            }
        }
        let mut cycles: Vec<Vec<IssueKey>> = tarjan
            .components
            .into_iter()
            .filter(|c| {
                c.len() > 1
                    || self
                        .nodes
                        .get(&c[0])
                        .is_some_and(|i| i.blocked_by.contains(&c[0]))
            })
            .map(|mut c| {
                c.sort();
                c
            })
            .collect();
        cycles.sort();
        cycles
    }

    /// The filtered graph with its views.
    pub fn report(&self, filter: &GraphFilter) -> GraphReport {
        let selected = self.select(filter);
        let all_cycles = self.cycles();
        let in_cycle: BTreeSet<&IssueKey> = all_cycles.iter().flatten().collect();
        let context: BTreeSet<IssueKey> = selected
            .iter()
            .flat_map(|k| self.open_blockers(k))
            .filter(|b| !selected.contains(b))
            .collect();
        let node = |key: &IssueKey, context: bool| ReportNode {
            issue: self.nodes[key].clone(),
            status: self.status(key),
            context,
        };
        let nodes = selected
            .iter()
            .map(|k| node(k, false))
            .chain(context.iter().map(|k| node(k, true)))
            .collect();
        let ready = selected
            .iter()
            .filter(|k| self.is_ready(k))
            .cloned()
            .collect();
        let blocked = selected
            .iter()
            .filter(|k| self.is_open(k))
            .filter_map(|k| {
                let by = self.open_blockers(k);
                (!by.is_empty()).then(|| BlockedIssue { key: k.clone(), by })
            })
            .collect();
        let mut by_milestone: BTreeMap<Option<String>, Vec<IssueKey>> = BTreeMap::new();
        for k in selected
            .iter()
            .filter(|k| self.is_open(k) && !in_cycle.contains(k))
        {
            by_milestone
                .entry(self.nodes[k].milestone.clone())
                .or_default()
                .push(k.clone());
        }
        let mut critical_paths: Vec<CriticalPath> = by_milestone
            .into_iter()
            .map(|(milestone, keys)| CriticalPath {
                milestone,
                path: self.longest_chain(&keys.into_iter().collect()),
            })
            .filter(|c| c.path.len() > 1)
            .collect();
        critical_paths.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let cycles = all_cycles
            .into_iter()
            .filter(|c| c.iter().any(|k| selected.contains(k)))
            .collect();
        GraphReport {
            nodes,
            ready,
            blocked,
            critical_paths,
            cycles,
        }
    }

    /// The longest blocker chain among `keys` (blocker edges within `keys` only; `keys` must
    /// be acyclic), first blocker first. Ties go to the chain ending at the lowest key.
    fn longest_chain(&self, keys: &BTreeSet<IssueKey>) -> Vec<IssueKey> {
        let order = self.topo_order(keys);
        let mut best: HashMap<&IssueKey, (usize, Option<&IssueKey>)> = HashMap::new();
        for k in &order {
            let mut here = (1, None);
            for b in self.nodes[k]
                .blocked_by
                .iter()
                .filter(|b| keys.contains(*b))
            {
                let len = best[b].0 + 1;
                if len > here.0 {
                    here = (len, Some(b));
                }
            }
            best.insert(k, here);
        }
        let Some(mut end) = keys
            .iter()
            .max_by(|a, b| best[a].0.cmp(&best[b].0).then(b.cmp(a)))
        else {
            return Vec::new();
        };
        let mut path = vec![end.clone()];
        while let Some(prev) = best[end].1 {
            path.push(prev.clone());
            end = prev;
        }
        path.reverse();
        path
    }

    /// `keys` with every blocker (in `keys`) before what it blocks; ties in key order.
    fn topo_order<'a>(&'a self, keys: &'a BTreeSet<IssueKey>) -> Vec<&'a IssueKey> {
        let mut pending: BTreeMap<&IssueKey, usize> = keys
            .iter()
            .map(|k| {
                let n = self.nodes[k]
                    .blocked_by
                    .iter()
                    .filter(|b| keys.contains(*b))
                    .count();
                (k, n)
            })
            .collect();
        let mut ready: BTreeSet<&IssueKey> = pending
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(k, _)| *k)
            .collect();
        let mut order = Vec::with_capacity(keys.len());
        while let Some(k) = ready.pop_first() {
            order.push(k);
            for d in self.dependents(k).iter().filter(|d| keys.contains(*d)) {
                let n = pending.get_mut(d).expect("dependent is in keys");
                *n -= 1;
                if *n == 0 {
                    ready.insert(d);
                }
            }
        }
        order
    }

    /// Splits the selected open work among `devs`. Epics (issues with open sub-issues) are
    /// left out, as are issues in cycles.
    pub fn plan(&self, filter: &GraphFilter, devs: &Devs) -> Plan {
        self.plan_keeping(filter, devs, &BTreeMap::new())
    }

    /// [`Self::plan`], keeping each issue of `keep` in the lane it names (a previous plan's)
    /// unless evening out the lanes needs it moved: re-planning shows what changed instead
    /// of reshuffling everyone.
    pub fn plan_keeping(
        &self,
        filter: &GraphFilter,
        devs: &Devs,
        keep: &BTreeMap<IssueKey, String>,
    ) -> Plan {
        let selected = self.select(filter);
        let all_cycles = self.cycles();
        let in_cycle: BTreeSet<&IssueKey> = all_cycles.iter().flatten().collect();
        let keys: BTreeSet<IssueKey> = selected
            .iter()
            .filter(|k| self.is_open(k) && !self.has_open_children(k) && !in_cycle.contains(k))
            .cloned()
            .collect();
        let cycles = all_cycles
            .iter()
            .filter(|c| c.iter().any(|k| selected.contains(k)))
            .cloned()
            .collect();
        let in_plan = |k: &IssueKey| keys.contains(k);

        let wave = self.waves(&keys);
        let waves = wave.values().max().map_or(0, |w| w + 1);
        let (mut lanes, pins) = self.lanes_and_pins(&keys, devs);
        let kept: HashMap<IssueKey, usize> = keep
            .iter()
            .filter(|(k, _)| keys.contains(*k) && !pins.contains_key(*k))
            .filter_map(|(k, name)| {
                let lane = lanes
                    .iter()
                    .position(|l| l.name.eq_ignore_ascii_case(name))?;
                Some((k.clone(), lane))
            })
            .collect();
        let mut packing = Packing::new(self, &keys, pins, kept, lanes.len());
        packing.place_components(&wave);
        packing.rebalance();
        let Packing {
            pins,
            kept,
            lane_of,
            loads,
            ..
        } = packing;
        let size = |k: &IssueKey| self.nodes[k].size();
        for (l, lane) in lanes.iter_mut().enumerate() {
            lane.load = loads[l];
        }
        let mut items: Vec<PlanItem> = keys
            .iter()
            .map(|k| {
                let issue = &self.nodes[k];
                PlanItem {
                    key: k.clone(),
                    title: issue.title.clone(),
                    status: self.status(k),
                    wave: wave[k],
                    lane: lane_of[k],
                    size: size(k),
                    pinned: pins.contains_key(k),
                    kept: kept.get(k) == Some(&lane_of[k]),
                    blocked_by: issue
                        .blocked_by
                        .iter()
                        .filter(|b| in_plan(b))
                        .cloned()
                        .collect(),
                    waiting_on: self
                        .open_blockers(k)
                        .into_iter()
                        .filter(|b| !in_plan(b))
                        .collect(),
                }
            })
            .collect();
        items.sort_by(|a, b| (a.lane, a.wave, &a.key).cmp(&(b.lane, b.wave, &b.key)));
        let mut handoffs: Vec<Handoff> = items
            .iter()
            .flat_map(|i| {
                i.blocked_by.iter().filter_map(|b| {
                    let from_lane = lane_of[b];
                    (from_lane != i.lane).then(|| Handoff {
                        from: b.clone(),
                        to: i.key.clone(),
                        from_lane,
                        to_lane: i.lane,
                    })
                })
            })
            .collect();
        handoffs.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
        Plan {
            lanes,
            waves,
            items,
            handoffs,
            cycles,
        }
    }

    /// The wave of each of `keys`: 0 without blockers in `keys`, else one after its
    /// latest blocker's.
    fn waves<'a>(&'a self, keys: &'a BTreeSet<IssueKey>) -> HashMap<&'a IssueKey, usize> {
        let mut wave: HashMap<&IssueKey, usize> = HashMap::new();
        for k in self.topo_order(keys) {
            let w = self.nodes[k]
                .blocked_by
                .iter()
                .filter(|b| keys.contains(*b))
                .map(|b| wave[b] + 1)
                .max()
                .unwrap_or(0);
            wave.insert(k, w);
        }
        wave
    }

    /// The lanes, and the issues existing assignees keep. Named developers each get a lane;
    /// with a count, assignees claim lanes (in key order of their first issue) until none
    /// are left.
    fn lanes_and_pins(
        &self,
        keys: &BTreeSet<IssueKey>,
        devs: &Devs,
    ) -> (Vec<Lane>, HashMap<IssueKey, usize>) {
        let lane = |name: String| Lane { name, load: 0 };
        let mut pins = HashMap::new();
        match devs {
            Devs::Named(names) => {
                for k in keys {
                    let found = self.nodes[k]
                        .assignees
                        .iter()
                        .find_map(|a| names.iter().position(|n| n.eq_ignore_ascii_case(a)));
                    if let Some(l) = found {
                        pins.insert(k.clone(), l);
                    }
                }
                let mut lanes: Vec<Lane> = names.iter().map(|n| lane(n.clone())).collect();
                if lanes.is_empty() {
                    lanes.push(lane("lane 1".into()));
                }
                (lanes, pins)
            }
            Devs::Count(count) => {
                let count = (*count).max(1);
                let mut claimed: Vec<String> = Vec::new();
                for k in keys {
                    for a in &self.nodes[k].assignees {
                        let l = match claimed.iter().position(|c| c.eq_ignore_ascii_case(a)) {
                            Some(l) => l,
                            None if claimed.len() < count => {
                                claimed.push(a.clone());
                                claimed.len() - 1
                            }
                            None => continue,
                        };
                        pins.insert(k.clone(), l);
                        break;
                    }
                }
                let lanes = (0..count)
                    .map(|l| lane(claimed.get(l).cloned().unwrap_or(format!("lane {}", l + 1))))
                    .collect();
                (lanes, pins)
            }
        }
    }

    /// Connected groups of `keys` over blocker edges, each sorted, in order of first key.
    fn components(&self, keys: &BTreeSet<IssueKey>) -> Vec<Vec<IssueKey>> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for k in keys {
            if seen.contains(k) {
                continue;
            }
            let mut comp = BTreeSet::new();
            walk(k, &mut comp, |k| {
                self.nodes[k]
                    .blocked_by
                    .iter()
                    .chain(self.dependents(k))
                    .filter(|n| keys.contains(*n))
                    .cloned()
                    .collect()
            });
            seen.extend(comp.iter().cloned());
            out.push(comp.into_iter().collect());
        }
        out
    }

    /// How the number of hand-offs changes when `key` moves to lane `to`.
    fn handoff_delta(
        &self,
        key: &IssueKey,
        to: usize,
        lane_of: &HashMap<IssueKey, usize>,
        keys: &BTreeSet<IssueKey>,
    ) -> i64 {
        let from = lane_of[key];
        self.nodes[key]
            .blocked_by
            .iter()
            .chain(self.dependents(key))
            .filter(|n| keys.contains(*n))
            .map(|n| {
                let l = lane_of[n];
                i64::from(l != to) - i64::from(l != from)
            })
            .sum()
    }
}

/// Lanes being filled by [`IssueGraph::plan`]: who has which issue, and each lane's load.
struct Packing<'g> {
    graph: &'g IssueGraph,
    keys: &'g BTreeSet<IssueKey>,
    /// Issues kept in their lane by an existing assignee.
    pins: HashMap<IssueKey, usize>,
    /// Issues placed first in a previous plan's lane; only evening out the lanes moves them.
    kept: HashMap<IssueKey, usize>,
    lane_of: HashMap<IssueKey, usize>,
    loads: Vec<u32>,
    /// A balanced lane's load: the total split evenly, rounded up.
    cap: u32,
}

impl<'g> Packing<'g> {
    fn new(
        graph: &'g IssueGraph,
        keys: &'g BTreeSet<IssueKey>,
        pins: HashMap<IssueKey, usize>,
        kept: HashMap<IssueKey, usize>,
        lanes: usize,
    ) -> Self {
        let mut packing = Self {
            graph,
            keys,
            lane_of: HashMap::new(),
            loads: vec![0; lanes],
            cap: 0,
            pins: HashMap::new(),
            kept: HashMap::new(),
        };
        for (k, l) in pins.iter().chain(&kept) {
            packing.put(k, *l);
        }
        packing.pins = pins;
        packing.kept = kept;
        let total: u32 = keys.iter().map(|k| packing.size(k)).sum();
        packing.cap = total.div_ceil(u32::try_from(lanes).unwrap_or(u32::MAX).max(1));
        packing
    }

    fn size(&self, key: &IssueKey) -> u32 {
        self.graph.nodes[key].size()
    }

    /// Placed before the components: by an assignee or a previous plan.
    fn placed_first(&self, key: &IssueKey) -> bool {
        self.pins.contains_key(key) || self.kept.contains_key(key)
    }

    fn lane_first(&self, key: &IssueKey) -> Option<usize> {
        self.pins.get(key).or_else(|| self.kept.get(key)).copied()
    }

    fn lanes(&self) -> std::ops::Range<usize> {
        0..self.loads.len()
    }

    fn least(&self) -> usize {
        self.lanes()
            .min_by_key(|&l| (self.loads[l], l))
            .expect("a lane")
    }

    fn fits(&self, lane: usize, weight: u32) -> bool {
        self.loads[lane] + weight <= self.cap
    }

    fn put(&mut self, key: &IssueKey, lane: usize) {
        if let Some(old) = self.lane_of.insert(key.clone(), lane) {
            self.loads[old] -= self.size(key);
        }
        self.loads[lane] += self.size(key);
    }

    /// Places whole connected components (no hand-offs), largest first, in the lane of
    /// their assignees or the emptiest one; splits a component only when it does not fit.
    fn place_components(&mut self, wave: &HashMap<&IssueKey, usize>) {
        let mut components = self.graph.components(self.keys);
        let free_weight = |p: &Self, c: &[IssueKey]| -> u32 {
            c.iter()
                .filter(|k| !p.placed_first(k))
                .map(|k| p.size(k))
                .sum()
        };
        components.sort_by_key(|c| (std::cmp::Reverse(free_weight(self, c)), c[0].clone()));
        for comp in &components {
            let weight = free_weight(self, comp);
            if weight == 0 {
                continue;
            }
            let mut pinned = vec![0u32; self.loads.len()];
            for k in comp {
                if let Some(l) = self.lane_first(k) {
                    pinned[l] += self.size(k);
                }
            }
            let preferred = self
                .lanes()
                .filter(|&l| pinned[l] > 0)
                .max_by_key(|&l| (pinned[l], std::cmp::Reverse(l)));
            let whole = preferred
                .filter(|&l| self.fits(l, weight))
                .or_else(|| Some(self.least()).filter(|&l| self.fits(l, weight)));
            let mut free: Vec<&IssueKey> = comp.iter().filter(|k| !self.placed_first(k)).collect();
            if let Some(l) = whole {
                for k in free {
                    self.put(k, l);
                }
                continue;
            }
            free.sort_by_key(|k| (wave[*k], (*k).clone()));
            for k in free {
                self.follow_blockers(k);
            }
        }
    }

    /// Puts `key` in the lane holding most of its blockers when it fits there, else in the
    /// emptiest lane.
    fn follow_blockers(&mut self, key: &IssueKey) {
        let mut by_lane = vec![0u32; self.loads.len()];
        for b in &self.graph.nodes[key].blocked_by {
            if let Some(&l) = self.lane_of.get(b) {
                by_lane[l] += self.size(b);
            }
        }
        let size = self.size(key);
        let lane = self
            .lanes()
            .filter(|&l| by_lane[l] > 0 && self.fits(l, size))
            .max_by_key(|&l| (by_lane[l], std::cmp::Reverse(l)))
            .unwrap_or_else(|| self.least());
        self.put(key, lane);
    }

    /// Evens out the lanes: moves the issue that adds the fewest hand-offs from the fullest
    /// lane to the emptiest while that narrows the gap.
    fn rebalance(&mut self) {
        for _ in 0..self.keys.len() * self.loads.len() {
            let hi = self
                .lanes()
                .max_by_key(|&l| (self.loads[l], std::cmp::Reverse(l)))
                .expect("a lane");
            let lo = self.least();
            let gap = self.loads[hi] - self.loads[lo];
            let best = self
                .keys
                .iter()
                .filter(|k| {
                    self.lane_of[*k] == hi && !self.pins.contains_key(*k) && self.size(k) < gap
                })
                .min_by_key(|k| {
                    (
                        self.kept.contains_key(*k),
                        self.graph.handoff_delta(k, lo, &self.lane_of, self.keys),
                        // A leaf moves more cheaply than an issue others wait on.
                        self.graph.dependents(k).len(),
                        (*k).clone(),
                    )
                });
            let Some(k) = best else { break };
            self.put(k, lo);
        }
    }
}

/// Adds `start` and everything reachable from it through `next` to `seen`.
fn walk(
    start: &IssueKey,
    seen: &mut BTreeSet<IssueKey>,
    next: impl Fn(&IssueKey) -> Vec<IssueKey>,
) {
    let mut stack = vec![start.clone()];
    while let Some(k) = stack.pop() {
        if seen.insert(k.clone()) {
            stack.extend(next(&k).into_iter().filter(|n| !seen.contains(n)));
        }
    }
}

/// Tarjan's strongly connected components over blocker edges.
#[derive(Default)]
struct Tarjan {
    next: usize,
    index: HashMap<IssueKey, usize>,
    low: HashMap<IssueKey, usize>,
    stack: Vec<IssueKey>,
    on_stack: BTreeSet<IssueKey>,
    components: Vec<Vec<IssueKey>>,
}

impl Tarjan {
    fn visit(&mut self, graph: &IssueGraph, key: &IssueKey) {
        self.index.insert(key.clone(), self.next);
        self.low.insert(key.clone(), self.next);
        self.next += 1;
        self.stack.push(key.clone());
        self.on_stack.insert(key.clone());
        for b in &graph.nodes[key].blocked_by {
            if !self.index.contains_key(b) {
                self.visit(graph, b);
                let low = self.low[key].min(self.low[b]);
                self.low.insert(key.clone(), low);
            } else if self.on_stack.contains(b) {
                let low = self.low[key].min(self.index[b]);
                self.low.insert(key.clone(), low);
            }
        }
        if self.low[key] == self.index[key] {
            let mut component = Vec::new();
            while let Some(k) = self.stack.pop() {
                self.on_stack.remove(&k);
                let done = k == *key;
                component.push(k);
                if done {
                    break;
                }
            }
            self.components.push(component);
        }
    }
}
