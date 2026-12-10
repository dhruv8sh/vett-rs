//! `GET /v1/forge/issues/graph` and `GET /v1/forge/issues/plan`.

use axum::Json;
use axum::extract::State;
use vett_api::{GraphStateParam, IssueGraphDto, IssueGraphParams, IssuePlanDto};
use vett_core::issue_graph::{Devs, GraphFilter, IssueGraph, IssueKey, StateSel};
use vett_core::project::RepoSlug;
use vett_core::services::forge_query::{RepoWarning, Scope};

use super::resolve_scope_in;
use crate::convert;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// The graph of the repositories in scope and the filter of `p`.
async fn load(
    s: &AppState,
    p: &IssueGraphParams,
) -> Result<(IssueGraph, GraphFilter, Vec<RepoWarning>), ApiError> {
    let scope = resolve_scope_in(s, p.scope, p.cwd.as_deref(), p.projects.as_deref()).await?;
    let projects = match &scope {
        Scope::All => s.projects.list().await?,
        Scope::Project(project) => vec![project.clone()],
        Scope::Projects(projects) => projects.clone(),
    };
    let repos: std::collections::BTreeSet<RepoSlug> =
        projects.into_iter().filter_map(|p| p.repo).collect();
    let only_repo = (repos.len() == 1)
        .then(|| repos.into_iter().next())
        .flatten();
    let root = p
        .root
        .as_deref()
        .map(|r| parse_root(r, only_repo.as_ref()))
        .transpose()?;
    let state = p.state.map(|st| match st {
        GraphStateParam::Open => StateSel::Open,
        GraphStateParam::Closed => StateSel::Closed,
        GraphStateParam::All => StateSel::All,
    });
    let closed = matches!(state, Some(StateSel::Closed | StateSel::All));
    let me = async || -> Result<String, ApiError> { Ok(s.forge.current_user().await?) };
    let who = async |v: &Option<String>| -> Result<Option<String>, ApiError> {
        match v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            Some("@me") => Ok(Some(me().await?)),
            Some(v) => Ok(Some(v.trim_start_matches('@').to_string())),
            None => Ok(None),
        }
    };
    let filter = GraphFilter {
        state,
        milestone: nonempty(p.milestone.as_deref()),
        labels: p
            .labels
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect(),
        assignee: who(&p.assignee).await?,
        author: who(&p.author).await?,
        status: nonempty(p.status.as_deref()),
        root,
        query: nonempty(p.query.as_deref()),
    };
    let (graph, warnings) = s.forge_query.issue_graph(scope, closed, p.refresh).await?;
    if let Some(root) = &filter.root
        && graph.get(root).is_none()
    {
        return Err(ApiError::not_found(format!(
            "issue {root} is not in the graph (closed issues need `state=all`)"
        )));
    }
    Ok((graph, filter, warnings))
}

fn nonempty(v: Option<&str>) -> Option<String> {
    v.map(str::trim).filter(|v| !v.is_empty()).map(String::from)
}

/// `N`/`#N` in `only_repo`, or `owner/name#N`.
fn parse_root(raw: &str, only_repo: Option<&RepoSlug>) -> Result<IssueKey, ApiError> {
    let bad = || {
        ApiError::usage(format!(
            "`{raw}` is not an issue: use `N` or `owner/name#N`"
        ))
    };
    let (repo, number) = match raw.trim().rsplit_once('#') {
        Some((repo, n)) if !repo.is_empty() => (Some(repo.parse().map_err(|_| bad())?), n),
        Some((_, n)) => (None, n),
        None => (None, raw.trim()),
    };
    let number: u64 = number.parse().map_err(|_| bad())?;
    let repo = match repo {
        Some(repo) => repo,
        None => only_repo.cloned().ok_or_else(|| {
            ApiError::usage(format!(
                "`{raw}` needs its repository when several are in scope: use `owner/name#{number}`"
            ))
        })?,
    };
    Ok(IssueKey::new(repo, number))
}

/// `owner/name#N=lane,…` into issue keys and lane names.
fn parse_keep(raw: Option<&str>) -> Result<std::collections::BTreeMap<IssueKey, String>, ApiError> {
    let mut keep = std::collections::BTreeMap::new();
    for part in raw
        .unwrap_or_default()
        .split(',')
        .filter(|p| !p.trim().is_empty())
    {
        let bad = || ApiError::usage(format!("`{part}` is not `owner/name#N=lane`"));
        let (key, lane) = part.split_once('=').ok_or_else(bad)?;
        let (repo, number) = key.trim().rsplit_once('#').ok_or_else(bad)?;
        let key = IssueKey::new(
            repo.parse().map_err(|_| bad())?,
            number.parse().map_err(|_| bad())?,
        );
        keep.insert(key, lane.trim().to_string());
    }
    Ok(keep)
}

fn parse_devs(raw: Option<&str>) -> Result<Devs, ApiError> {
    let raw = raw.map_or("1", str::trim);
    if let Ok(n) = raw.parse::<usize>() {
        if n == 0 || n > 100 {
            return Err(ApiError::usage("`devs` must be between 1 and 100"));
        }
        return Ok(Devs::Count(n));
    }
    let names: Vec<String> = raw
        .split(',')
        .map(|n| n.trim().trim_start_matches('@'))
        .filter(|n| !n.is_empty())
        .map(String::from)
        .collect();
    if names.is_empty() {
        return Err(ApiError::usage("`devs` must be a number or logins"));
    }
    Ok(Devs::Named(names))
}

pub async fn graph(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<IssueGraphParams>,
) -> Result<Json<IssueGraphDto>, ApiError> {
    let (graph, filter, warnings) = load(&s, &p).await?;
    let report = graph.report(&filter);
    Ok(Json(convert::issue_graph(report, warnings)))
}

pub async fn plan(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<IssueGraphParams>,
) -> Result<Json<IssuePlanDto>, ApiError> {
    let devs = parse_devs(p.devs.as_deref())?;
    let (graph, filter, warnings) = load(&s, &p).await?;
    let keep = parse_keep(p.keep.as_deref())?;
    let plan = graph.plan_keeping(&filter, &devs, &keep);
    Ok(Json(convert::issue_plan(&graph, plan, warnings)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_and_devs_parse() {
        let repo: RepoSlug = "o/r".parse().unwrap();
        assert_eq!(
            parse_root("12", Some(&repo)).unwrap(),
            IssueKey::new(repo.clone(), 12)
        );
        assert_eq!(parse_root("#12", Some(&repo)).unwrap().number, 12);
        assert_eq!(
            parse_root("a/b#3", None).unwrap(),
            IssueKey::new("a/b".parse().unwrap(), 3)
        );
        assert!(parse_root("12", None).is_err());
        assert!(parse_root("x", Some(&repo)).is_err());
        assert_eq!(parse_devs(Some("3")).unwrap(), Devs::Count(3));
        assert_eq!(
            parse_devs(Some("alice, @bob")).unwrap(),
            Devs::Named(vec!["alice".into(), "bob".into()])
        );
        assert!(parse_devs(Some("0")).is_err());
        let keep = parse_keep(Some("o/r#1=alice, o/r#2=lane 2")).unwrap();
        assert_eq!(keep[&IssueKey::new(repo.clone(), 2)], "lane 2");
        assert!(parse_keep(Some("o/r#x=a")).is_err());
        assert!(parse_keep(None).unwrap().is_empty());
    }
}
