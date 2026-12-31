//! Milestones and labels of the registered repositories: listing them, creating labels, and
//! changing an issue's or pull request's milestone or labels (only to ones that already
//! exist), sub-issue parent, dependencies and board Status.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::join_all;
use serde_json::json;

use crate::error::{CoreError, CoreResult, PortError};
use crate::event::{EventKind, NewEvent};
use crate::forge::{
    ForgeItem, IssueComment, ItemKind, ItemState, Label, LabelEdit, Milestone, MilestoneState,
    NewLabel,
};
use crate::milestone::is_high_priority;
use crate::ports::{Forge, Store};
use crate::project::{Project, RepoSlug};
use crate::services::boards::{BoardPrefs, Boards, board_warning};
use crate::services::events::EventLog;
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};

/// What a change did, as applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemChange {
    /// The item is now in `milestone` (`None`: in none).
    Milestone(Option<String>),
    /// The labels added and removed, and the item's `labels` after the change.
    Labels {
        edit: LabelEdit,
        labels: Vec<String>,
    },
    /// The pull request is now a draft (`true`) or ready for review (`false`).
    Draft(bool),
    /// The issue is now a sub-issue of issue `N` (`None`: of none).
    Parent(Option<u64>),
    /// The issue is now blocked by issue `by` (`blocked`), or no longer.
    BlockedBy { by: u64, blocked: bool },
    /// The item now has Status `status` on board `board` (its title).
    Status { board: String, status: String },
    /// These logins were added to the issue's assignees.
    Assignees(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemUpdate {
    pub repo: RepoSlug,
    pub kind: ItemKind,
    pub number: u64,
    pub change: ItemChange,
}

pub struct ForgeMetaService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
    events: Arc<EventLog>,
    boards: Boards,
    prefs: BoardPrefs,
    high_priority: Mutex<HashMap<(RepoSlug, u64), CachedCount>>,
}

/// How long a milestone's open P0/P1 count is reused while its item counts are unchanged.
const HIGH_PRIORITY_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy)]
struct CachedCount {
    at: Instant,
    open_issues: u64,
    closed_issues: u64,
    count: usize,
}

impl ForgeMetaService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>, events: Arc<EventLog>) -> Self {
        let boards = Boards::new(forge.clone(), BoardPrefs::new());
        Self {
            store,
            forge,
            events,
            boards,
            prefs: BoardPrefs::new(),
            high_priority: Mutex::new(HashMap::new()),
        }
    }

    /// Prefers these boards when an item is on several projects.
    #[must_use]
    pub fn with_board_prefs(mut self, prefs: BoardPrefs) -> Self {
        self.boards = Boards::new(self.forge.clone(), prefs.clone());
        self.prefs = prefs;
        self
    }

    /// Milestones of every repository in scope: by repo, open ones first, then by due date
    /// (none last) and title.
    pub async fn list_milestones(&self, scope: Scope) -> CoreResult<Listing<Milestone>> {
        let repos = self.repos(scope).await?;
        let results = join_all(repos.iter().map(|r| self.forge.list_milestones(r))).await;
        let mut listing = collect(&repos, results)?;
        listing.items.sort_by(|a, b| {
            (
                a.repo.to_string(),
                a.state != MilestoneState::Open,
                a.due_on.is_none(),
                a.due_on,
                &a.title,
            )
                .cmp(&(
                    b.repo.to_string(),
                    b.state != MilestoneState::Open,
                    b.due_on.is_none(),
                    b.due_on,
                    &b.title,
                ))
        });
        Ok(listing)
    }

    /// The open P0/P1 count of each open milestone of `milestones`, by `(repo, number)`:
    /// one items fetch per open milestone with open items, all in parallel, each reused for
    /// a minute while the milestone's item counts are unchanged. A best effort: milestones
    /// whose items cannot be fetched are absent, as are closed ones.
    pub async fn open_high_priority(
        &self,
        milestones: &[Milestone],
    ) -> HashMap<(RepoSlug, u64), usize> {
        let mut counts = HashMap::new();
        let mut fetch = Vec::new();
        {
            let cache = self.high_priority.lock().expect("cache lock");
            for m in milestones
                .iter()
                .filter(|m| m.state == MilestoneState::Open)
            {
                let key = (m.repo.clone(), m.number);
                if m.open_issues == 0 {
                    counts.insert(key, 0);
                    continue;
                }
                match cache.get(&key) {
                    Some(c)
                        if c.at.elapsed() < HIGH_PRIORITY_TTL
                            && c.open_issues == m.open_issues
                            && c.closed_issues == m.closed_issues =>
                    {
                        counts.insert(key, c.count);
                    }
                    _ => fetch.push(m),
                }
            }
        }
        let results = join_all(fetch.iter().map(|m| async move {
            let items = self.forge.milestone_items(&m.repo, m.number).await;
            (m, items)
        }))
        .await;
        let mut cache = self.high_priority.lock().expect("cache lock");
        for (m, items) in results {
            let Ok(items) = items else { continue };
            let count = items
                .iter()
                .filter(|i| i.state == ItemState::Open && is_high_priority(&i.labels))
                .count();
            let key = (m.repo.clone(), m.number);
            cache.insert(
                key.clone(),
                CachedCount {
                    at: Instant::now(),
                    open_issues: m.open_issues,
                    closed_issues: m.closed_issues,
                    count,
                },
            );
            counts.insert(key, count);
        }
        counts
    }

    /// Labels of every repository in scope, by repo then name (ignoring case).
    pub async fn list_labels(&self, scope: Scope) -> CoreResult<Listing<Label>> {
        let repos = self.repos(scope).await?;
        let results = join_all(repos.iter().map(|r| self.forge.list_labels(r))).await;
        let mut listing = collect(&repos, results)?;
        listing
            .items
            .sort_by_key(|l| (l.repo.to_string(), l.name.to_lowercase()));
        Ok(listing)
    }

    /// Issue `number` of `repo` with its comments, oldest first. `NotFound` when `repo` is
    /// not a registered project's.
    pub async fn issue(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> CoreResult<(ForgeItem, Vec<IssueComment>)> {
        self.project_of(repo).await?;
        let (issue, comments) = futures::join!(
            self.forge.issue(repo, number),
            self.forge.issue_comments(repo, number)
        );
        Ok((issue?, comments?))
    }

    /// The issues (not pull requests) in milestone `number` of `repo`: open first, then most
    /// recently updated, each with the pull requests that close it, and each issue and
    /// linked PR with its board Status. `NotFound` when `repo` is not a registered project's.
    /// The linked PRs and the board Status are a best effort: when they cannot be fetched
    /// the items come without them (a board failure adds a board warning).
    pub async fn milestone_items(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> CoreResult<Listing<ForgeItem>> {
        self.project_of(repo).await?;
        let (items, linked) = futures::join!(
            self.forge.milestone_items(repo, number),
            self.forge.milestone_linked_prs(repo, number)
        );
        let mut items = items?;
        // A milestone's items are its issues; its PRs are the issues' linked PRs.
        items.retain(|i| i.kind == ItemKind::Issue);
        let mut linked = linked.unwrap_or_default();
        for item in &mut items {
            item.linked_prs = linked.remove(&item.number).unwrap_or_default();
        }
        items.sort_by_key(|i| (i.state != ItemState::Open, Reverse(i.updated_at)));
        // One batch for the items and their linked PRs.
        let mut numbers: Vec<u64> = items
            .iter()
            .flat_map(|i| std::iter::once(i.number).chain(i.linked_prs.iter().map(|p| p.number)))
            .collect();
        numbers.sort_unstable();
        numbers.dedup();
        let mut warnings = Vec::new();
        match self.boards.statuses(repo, &numbers).await {
            Ok(statuses) => {
                for item in &mut items {
                    item.board_status = statuses.get(&item.number).cloned();
                    for pr in &mut item.linked_prs {
                        pr.board_status = statuses.get(&pr.number).cloned();
                    }
                }
            }
            Err(error) => warnings.push(board_warning(repo.clone(), error)),
        }
        // Best effort: without them the items show no parent or blockers.
        let issues: Vec<u64> = items.iter().map(|i| i.number).collect();
        if let Ok(mut links) = self.forge.issue_relations(repo, &issues).await {
            for item in &mut items {
                let l = links.remove(&item.number).unwrap_or_default();
                item.parent = l.parent;
                item.blocked_by = l.blocked_by;
            }
        }
        Ok(Listing { items, warnings })
    }

    /// Moves an item into `repo`'s open milestone titled `milestone`, or out of its
    /// milestone (`None`). `Invalid` when no such open milestone exists.
    pub async fn set_milestone(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        milestone: Option<String>,
    ) -> CoreResult<ItemUpdate> {
        let project = self.project_of(repo).await?;
        if let Some(title) = &milestone {
            let milestones = self.forge.list_milestones(repo).await?;
            if !milestones
                .iter()
                .any(|m| m.state == MilestoneState::Open && &m.title == title)
            {
                return Err(CoreError::Invalid {
                    message: format!("{repo} has no open milestone `{title}`"),
                    hint: Some(
                        "create it with `vett milestone create`, or pick an existing one"
                            .to_string(),
                    ),
                });
            }
        }
        self.forge
            .set_milestone(repo, kind, number, milestone.as_deref())
            .await?;
        let update = ItemUpdate {
            repo: repo.clone(),
            kind,
            number,
            change: ItemChange::Milestone(milestone),
        };
        self.emit(&project, &update).await?;
        Ok(update)
    }

    /// Marks pull request `number` as a draft or ready for review.
    pub async fn set_pr_draft(
        &self,
        repo: &RepoSlug,
        number: u64,
        draft: bool,
    ) -> CoreResult<ItemUpdate> {
        let project = self.project_of(repo).await?;
        self.forge.set_pr_draft(repo, number, draft).await?;
        let update = ItemUpdate {
            repo: repo.clone(),
            kind: ItemKind::Pr,
            number,
            change: ItemChange::Draft(draft),
        };
        self.emit(&project, &update).await?;
        Ok(update)
    }

    /// Adds and removes labels of an item. `Invalid` when the edit is empty, names a label
    /// twice, or names a label `repo` does not have.
    pub async fn edit_labels(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        edit: LabelEdit,
    ) -> CoreResult<ItemUpdate> {
        let project = self.project_of(repo).await?;
        if edit.is_empty() {
            return Err(invalid("no labels to add or remove"));
        }
        let mut seen = HashSet::new();
        if let Some(dup) = edit
            .add
            .iter()
            .chain(&edit.remove)
            .find(|n| !seen.insert(n.as_str()))
        {
            return Err(invalid(format!("label `{dup}` is named more than once")));
        }
        let labels = self.forge.list_labels(repo).await?;
        if let Some(unknown) = edit
            .add
            .iter()
            .chain(&edit.remove)
            .find(|n| !labels.iter().any(|l| &l.name == *n))
        {
            return Err(CoreError::Invalid {
                message: format!("{repo} has no label `{unknown}`"),
                hint: Some("vett never creates labels; pick an existing one".to_string()),
            });
        }
        let labels = self.forge.edit_labels(repo, kind, number, &edit).await?;
        let update = ItemUpdate {
            repo: repo.clone(),
            kind,
            number,
            change: ItemChange::Labels { edit, labels },
        };
        self.emit(&project, &update).await?;
        Ok(update)
    }

    /// Creates a label in `repo`. The name is trimmed; the colour (`#` optional) must be six
    /// hex digits. `Invalid` for an empty name, a comma in it (gh cannot apply such a
    /// label) or a bad colour; `Conflict` when `repo` has a label of that name (ignoring
    /// case, as GitHub does).
    pub async fn create_label(&self, repo: &RepoSlug, label: NewLabel) -> CoreResult<Label> {
        self.project_of(repo).await?;
        let name = label.name.trim().to_string();
        if name.is_empty() {
            return Err(invalid("the label needs a name"));
        }
        if name.contains(',') {
            return Err(invalid(format!(
                "label `{name}` has a comma: gh splits label names on commas"
            )));
        }
        let color = match label.color.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(c) => {
                let hex = c.strip_prefix('#').unwrap_or(c);
                if hex.len() != 6 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
                    return Err(CoreError::Invalid {
                        message: format!("`{c}` is not a colour"),
                        hint: Some("use six hex digits, e.g. a2eeef or #a2eeef".to_string()),
                    });
                }
                Some(hex.to_ascii_lowercase())
            }
        };
        let existing = self.forge.list_labels(repo).await?;
        if let Some(same) = existing.iter().find(|l| l.name.eq_ignore_ascii_case(&name)) {
            return Err(CoreError::Conflict {
                message: format!("{repo} already has label `{}`", same.name),
                hint: None,
            });
        }
        let label = NewLabel {
            name,
            color,
            description: label.description.trim().to_string(),
        };
        Ok(self.forge.create_label(repo, &label).await?)
    }

    /// Makes issue `child` a sub-issue of issue `parent` of the same repository (replacing
    /// its parent), or of none (`None`). `Invalid` when they are the same issue.
    pub async fn set_parent(
        &self,
        repo: &RepoSlug,
        child: u64,
        parent: Option<u64>,
    ) -> CoreResult<ItemUpdate> {
        let project = self.project_of(repo).await?;
        if parent == Some(child) {
            return Err(invalid(format!("#{child} cannot be its own parent")));
        }
        self.forge.set_parent(repo, child, parent).await?;
        let update = ItemUpdate {
            repo: repo.clone(),
            kind: ItemKind::Issue,
            number: child,
            change: ItemChange::Parent(parent),
        };
        self.emit(&project, &update).await?;
        Ok(update)
    }

    /// Marks issue `number` as blocked by issue `by` of the same repository (`blocked`), or
    /// no longer. `Invalid` when they are the same issue.
    pub async fn set_blocked_by(
        &self,
        repo: &RepoSlug,
        number: u64,
        by: u64,
        blocked: bool,
    ) -> CoreResult<ItemUpdate> {
        let project = self.project_of(repo).await?;
        if number == by {
            return Err(invalid(format!("#{number} cannot block itself")));
        }
        self.forge.set_blocked_by(repo, number, by, blocked).await?;
        let update = ItemUpdate {
            repo: repo.clone(),
            kind: ItemKind::Issue,
            number,
            change: ItemChange::BlockedBy { by, blocked },
        };
        self.emit(&project, &update).await?;
        Ok(update)
    }

    /// Adds `logins` to the assignees of issue `number`. `Invalid` when there are none.
    pub async fn add_assignees(
        &self,
        repo: &RepoSlug,
        number: u64,
        logins: Vec<String>,
    ) -> CoreResult<ItemUpdate> {
        let project = self.project_of(repo).await?;
        if logins.iter().all(|l| l.trim().is_empty()) {
            return Err(invalid("no one to assign".to_string()));
        }
        self.forge.add_assignees(repo, number, &logins).await?;
        let update = ItemUpdate {
            repo: repo.clone(),
            kind: ItemKind::Issue,
            number,
            change: ItemChange::Assignees(logins),
        };
        self.emit(&project, &update).await?;
        Ok(update)
    }

    /// Comments `body` on issue or pull request `number`; the comment's URL. `Invalid` when
    /// the body is empty.
    pub async fn comment(&self, repo: &RepoSlug, number: u64, body: &str) -> CoreResult<String> {
        self.project_of(repo).await?;
        if body.trim().is_empty() {
            return Err(invalid("the comment is empty".to_string()));
        }
        Ok(self.forge.add_comment(repo, number, body).await?)
    }

    /// Sets the Status of an existing issue or pull request on the board configured for
    /// `repo` (adding it to the board first when it is not on it). `Invalid` when no board
    /// is configured or the board has no such Status.
    pub async fn set_board_status(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        status: &str,
    ) -> CoreResult<ItemUpdate> {
        let project = self.project_of(repo).await?;
        let status = status.trim();
        let Some(board) = self.prefs.get(repo) else {
            return Err(CoreError::Invalid {
                message: format!("no board is configured for {repo}, so there is no Status to set"),
                hint: Some(format!(
                    "set `board` under [projects.\"{repo}\"] in the vett config"
                )),
            });
        };
        let info = self.forge.board(repo, board).await?;
        if !info.statuses.iter().any(|s| s == status) {
            return Err(CoreError::Invalid {
                message: format!("board {} has no Status `{status}`", info.title),
                hint: Some(format!("pick one of: {}", info.statuses.join(", "))),
            });
        }
        let path = match kind {
            ItemKind::Issue => "issues",
            ItemKind::Pr => "pull",
        };
        let url = format!("https://github.com/{repo}/{path}/{number}");
        // Adding an item already on the board returns it, so this also moves existing ones.
        self.forge
            .add_to_board(repo, board, &url, Some(status))
            .await?;
        let update = ItemUpdate {
            repo: repo.clone(),
            kind,
            number,
            change: ItemChange::Status {
                board: info.title,
                status: status.to_string(),
            },
        };
        self.emit(&project, &update).await?;
        Ok(update)
    }

    async fn emit(&self, project: &Project, update: &ItemUpdate) -> CoreResult<()> {
        let mut payload = json!({
            "repo": update.repo.to_string(),
            "kind": update.kind.as_str(),
            "number": update.number,
        });
        match &update.change {
            ItemChange::Milestone(m) => payload["milestone"] = json!(m),
            ItemChange::Labels { edit, .. } => {
                payload["add"] = json!(edit.add);
                payload["remove"] = json!(edit.remove);
            }
            ItemChange::Draft(draft) => payload["draft"] = json!(draft),
            ItemChange::Parent(parent) => payload["parent"] = json!(parent),
            ItemChange::BlockedBy { by, blocked } => {
                payload["blocked_by"] = json!(by);
                payload["blocked"] = json!(blocked);
            }
            ItemChange::Status { board, status } => {
                payload["board"] = json!(board);
                payload["status"] = json!(status);
            }
            ItemChange::Assignees(logins) => payload["assignees"] = json!(logins),
        }
        self.events
            .emit(NewEvent {
                kind: EventKind::ForgeItemUpdated,
                project: Some(project.id),
                payload,
            })
            .await?;
        Ok(())
    }

    /// A registered project of `repo`: vett only touches repositories it was given.
    async fn project_of(&self, repo: &RepoSlug) -> CoreResult<Project> {
        let mut projects = self.store.list_projects().await?;
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        projects
            .into_iter()
            .find(|p| p.repo.as_ref() == Some(repo))
            .ok_or_else(|| CoreError::NotFound {
                what: format!("a project for {repo}"),
            })
    }

    async fn repos(&self, scope: Scope) -> CoreResult<Vec<RepoSlug>> {
        let mut seen = HashSet::new();
        Ok(scope_projects(&*self.store, scope)
            .await?
            .into_iter()
            .filter_map(|p| p.repo)
            .filter(|r| seen.insert(r.clone()))
            .collect())
    }
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::Invalid {
        message: message.into(),
        hint: None,
    }
}

fn collect<T>(
    repos: &[RepoSlug],
    results: Vec<Result<Vec<T>, PortError>>,
) -> CoreResult<Listing<T>> {
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    for (repo, result) in repos.iter().zip(results) {
        match result {
            Ok(found) => items.extend(found),
            Err(error) => warnings.push(RepoWarning {
                repo: repo.clone(),
                error,
                board: false,
            }),
        }
    }
    Listing { items, warnings }.fail_if_all_failed(repos.len())
}
