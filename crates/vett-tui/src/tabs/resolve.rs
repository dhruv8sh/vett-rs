use vett_api::flow::{MatchedRule, TabBaseView, TabConfigFile, TabSpec};
use vett_api::query::{Query, Row};

use crate::app::{App, ViewId};
use crate::widgets::Filter;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTab {
    pub id: String,
    pub title: String,
    pub base_view: ViewId,
    pub custom: Option<TabSpec>,
    pub shortcut: Option<char>,
}

impl ResolvedTab {
    #[must_use]
    pub fn is_custom(&self) -> bool {
        self.custom.is_some()
    }
}

#[must_use]
pub const fn to_view(base: TabBaseView) -> ViewId {
    match base {
        TabBaseView::Dashboard => ViewId::Dashboard,
        TabBaseView::Reviews => ViewId::Reviews,
        TabBaseView::Prs => ViewId::Prs,
        TabBaseView::Builds => ViewId::Builds,
        TabBaseView::Tasks => ViewId::Tasks,
        TabBaseView::Milestones => ViewId::Milestones,
        TabBaseView::Worktrees => ViewId::Worktrees,
        TabBaseView::Settings => ViewId::Settings,
        TabBaseView::Graph => ViewId::Graph,
    }
}

#[must_use]
pub const fn from_view(view: ViewId) -> TabBaseView {
    match view {
        ViewId::Dashboard => TabBaseView::Dashboard,
        ViewId::Reviews => TabBaseView::Reviews,
        ViewId::Prs => TabBaseView::Prs,
        ViewId::Builds => TabBaseView::Builds,
        ViewId::Tasks => TabBaseView::Tasks,
        ViewId::Milestones => TabBaseView::Milestones,
        ViewId::Worktrees => TabBaseView::Worktrees,
        ViewId::Settings => TabBaseView::Settings,
        ViewId::Graph => TabBaseView::Graph,
    }
}

/// Computes the ordered list of visible tabs (built-ins + saved custom tabs + transient deep-link tab).
#[must_use]
pub fn resolve_tabs(config: &TabConfigFile, transient: Option<&TabSpec>) -> Vec<ResolvedTab> {
    let mut builtins: Vec<(usize, ResolvedTab)> = ViewId::ALL
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, v)| !config.hide_builtins.contains(&from_view(*v)))
        .map(|(default_pos, v)| {
            let base = from_view(v);
            let pos = config
                .builtin_positions
                .get(base.as_str())
                .copied()
                .unwrap_or(default_pos);
            (
                pos,
                ResolvedTab {
                    id: base.as_str().to_string(),
                    title: v.title().to_string(),
                    base_view: v,
                    custom: None,
                    shortcut: None,
                },
            )
        })
        .collect();
    builtins.sort_by_key(|(pos, _)| *pos);

    let mut out: Vec<ResolvedTab> = builtins.into_iter().map(|(_, t)| t).collect();

    for spec in &config.tabs {
        if spec.hidden {
            continue;
        }
        let tab = ResolvedTab {
            id: spec.id.clone(),
            title: spec.title.clone(),
            base_view: to_view(spec.base_view),
            custom: Some(spec.clone()),
            shortcut: spec.shortcut,
        };
        match spec.position {
            Some(pos) => {
                let idx = pos.min(out.len());
                out.insert(idx, tab);
            }
            None => out.push(tab),
        }
    }

    if let Some(spec) = transient
        && !out.iter().any(|t| t.id == spec.id)
    {
        let tab = ResolvedTab {
            id: spec.id.clone(),
            title: spec.title.clone(),
            base_view: to_view(spec.base_view),
            custom: Some(spec.clone()),
            shortcut: spec.shortcut,
        };
        match spec.position {
            Some(pos) => {
                let idx = pos.min(out.len());
                out.insert(idx, tab);
            }
            None => out.push(tab),
        }
    }

    // Assign runtime positional numbers 1-9 dynamically across the resolved tab order
    // (skipping tabs with an explicit custom shortcut and digits already claimed explicitly).
    let claimed: Vec<char> = out.iter().filter_map(|t| t.shortcut).collect();
    for (i, tab) in out.iter_mut().enumerate() {
        if tab.shortcut.is_none()
            && i < 9
            && let Some(digit) = char::from_digit(u32::try_from(i + 1).unwrap_or(0), 10)
            && !claimed.contains(&digit)
        {
            tab.shortcut = Some(digit);
        }
    }

    out
}

/// Applies the active custom tab's query & rules to `rows`, preserving sort order when specified.
#[must_use]
pub fn filter_with_tab<'a, T: Row>(
    tab: Option<&TabSpec>,
    rows: Vec<&'a T>,
) -> Vec<(&'a T, Option<MatchedRule>)> {
    let Some(spec) = tab else {
        return rows.into_iter().map(|r| (r, None)).collect();
    };
    let parsed = Query::parse(&spec.query);
    let mut matched: Vec<(&'a T, Option<MatchedRule>)> = rows
        .into_iter()
        .filter_map(|r| spec.match_row(r).map(|m| (r, Some(m))))
        .collect();
    if let Some((key, asc)) = &parsed.sort {
        matched.sort_by(|a, b| {
            let va = a.0.values(key).join(",");
            let vb = b.0.values(key).join(",");
            let o = va.to_lowercase().cmp(&vb.to_lowercase());
            if *asc { o } else { o.reverse() }
        });
    }
    matched
}

/// The one filtering path of a list: the active custom tab's query, sort and rule chip, then
/// the host's query box (`app.host_queries[list_id]`, the GUI textbox). Cursor, selection and
/// every action index this result, so a row the query hides can never be acted on.
#[must_use]
pub fn filter_for_list<'a, T: Row>(
    app: &App,
    list_id: &str,
    tab: Option<&TabSpec>,
    rows: Vec<&'a T>,
) -> Vec<&'a T> {
    let mut matched = filter_with_tab(tab, rows);
    if let Some(spec) = tab
        && !spec.rules.is_empty()
        && let Some(want) = app.active_rule
    {
        matched.retain(|(_, m)| m.as_ref().is_some_and(|m| m.rule_index == Some(want)));
    }
    let mut out: Vec<&'a T> = matched.into_iter().map(|(r, _)| r).collect();
    if let Some(text) = app.host_queries.get(list_id) {
        let q = Query::parse(text);
        out.retain(|r| q.matches(*r));
        if q.sort.is_some() {
            out.sort_by(|a, b| q.sort_cmp(*a, *b).unwrap_or(std::cmp::Ordering::Equal));
        }
    }
    out
}

/// Format the pane row count, showing `shown/total` whenever `/` OR an active custom tab
/// narrows the list.
#[must_use]
pub fn count_text(app: &App, filter: &Filter, shown: usize, total: usize) -> String {
    if app.active_tab_spec().is_some() {
        if shown == total && !filter.is_active() {
            shown.to_string()
        } else {
            format!("{shown}/{total}")
        }
    } else {
        filter.count(shown, total)
    }
}

/// Uses the active custom tab's title when it targets `app.view`, else `default_name`.
#[must_use]
pub fn view_title(app: &App, default_name: &str) -> String {
    match app.active_tab_spec() {
        Some(spec) if to_view(spec.base_view) == app.view => spec.title.clone(),
        _ => default_name.to_string(),
    }
}

/// How many rows of `spec`'s base view the tab shows: its project scope (falling back to the
/// session focus), query and rules applied. This is the TUI header count minus the transient
/// `/` filter. `None` when that data isn't loaded yet or the base view has no list.
#[must_use]
pub fn tab_match_count(app: &App, spec: &TabSpec) -> Option<usize> {
    tab_matched(app, spec).map(|m| m.len())
}

/// How many rows each of `spec`'s rules matches (first match wins), in rule order; the
/// counts the rule chips show, independent of the transient filters and the chosen chip.
#[must_use]
pub fn tab_rule_counts(app: &App, spec: &TabSpec) -> Vec<usize> {
    let matched = tab_matched(app, spec).unwrap_or_default();
    (0..spec.rules.len())
        .map(|i| {
            matched
                .iter()
                .filter(|m| m.as_ref().is_some_and(|m| m.rule_index == Some(i)))
                .count()
        })
        .collect()
}

#[allow(clippy::unnecessary_wraps)] // the arms of `tab_matched` return it as is
fn n<T>(rows: Vec<(T, Option<MatchedRule>)>) -> Option<Vec<Option<MatchedRule>>> {
    Some(rows.into_iter().map(|(_, m)| m).collect())
}

/// The rule each row the tab shows matched, from [`tab_match_count`]'s rows.
fn tab_matched(app: &App, spec: &TabSpec) -> Option<Vec<Option<MatchedRule>>> {
    let d = &app.data;
    let scope: &[String] = if spec.projects.is_empty() {
        &app.focused_projects
    } else {
        &spec.projects
    };
    match spec.base_view {
        TabBaseView::Reviews => {
            let reqs = d.review_requests.as_ref()?;
            let rows: Vec<_> = reqs
                .items
                .iter()
                .filter(|r| {
                    app.matches_project_id_in(scope, &r.project_id)
                        || app.matches_repo_in(scope, &r.repo)
                })
                .collect();
            n(filter_with_tab(Some(spec), rows))
        }
        TabBaseView::Prs => {
            let rows: Vec<_> = d
                .my_prs
                .as_ref()?
                .items
                .iter()
                .filter(|p| app.matches_repo_in(scope, &p.repo))
                .collect();
            n(filter_with_tab(Some(spec), rows))
        }
        TabBaseView::Builds => {
            let rows: Vec<_> = d
                .builds
                .as_ref()?
                .iter()
                .filter(|b| app.matches_project_name_in(scope, b.project.as_deref()))
                .collect();
            n(filter_with_tab(Some(spec), rows))
        }
        TabBaseView::Tasks => {
            let rows: Vec<_> = d
                .tasks
                .as_ref()?
                .iter()
                .filter(|t| app.matches_project_id_in(scope, &t.project_id))
                .collect();
            n(filter_with_tab(Some(spec), rows))
        }
        TabBaseView::Worktrees => {
            let rows: Vec<_> = d
                .worktrees
                .as_ref()?
                .items
                .iter()
                .filter(|w| app.matches_project_name_in(scope, Some(&w.project)))
                .collect();
            n(filter_with_tab(Some(spec), rows))
        }
        TabBaseView::Milestones => {
            use crate::views::milestones::ListRow;
            let rows: Vec<ListRow> = d
                .milestones
                .as_ref()?
                .items
                .iter()
                .filter(|m| app.matches_repo_in(scope, &m.repo))
                .map(ListRow::Milestone)
                .collect();
            n(filter_with_tab(Some(spec), rows.iter().collect()))
        }
        TabBaseView::Dashboard | TabBaseView::Settings | TabBaseView::Graph => None,
    }
}
