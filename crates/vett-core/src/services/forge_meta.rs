//! Milestones and labels of the registered repositories: listing them, and changing an
//! issue's or pull request's milestone or labels (only to ones that already exist).

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::Arc;

use futures::future::join_all;
use serde_json::json;

use crate::error::{CoreError, CoreResult, PortError};
use crate::event::{EventKind, NewEvent};
use crate::forge::{ForgeItem, ItemKind, ItemState, Label, LabelEdit, Milestone, MilestoneState};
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
}

impl ForgeMetaService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>, events: Arc<EventLog>) -> Self {
        let boards = Boards::new(forge.clone(), BoardPrefs::new());
        Self {
            store,
            forge,
            events,
            boards,
        }
    }

    /// Prefers these boards when an item is on several projects.
    #[must_use]
    pub fn with_board_prefs(mut self, prefs: BoardPrefs) -> Self {
        self.boards = Boards::new(self.forge.clone(), prefs);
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
                    hint: Some("vett never creates milestones; pick an existing one".to_string()),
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
