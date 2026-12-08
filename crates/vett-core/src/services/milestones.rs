//! Managing a registered repository's milestones: create, edit, close, reopen and delete
//! them, propose the next version, and roll open items from one milestone to another.

use std::sync::Arc;

use serde_json::json;

use crate::error::{CoreError, CoreResult};
use crate::event::{EventKind, NewEvent};
use crate::forge::{
    ForgeItem, ItemKind, ItemState, Milestone, MilestoneEdit, MilestoneState, NewMilestone,
};
use crate::milestone::{Bump, Version, is_high_priority};
use crate::ports::{Forge, Store};
use crate::project::{Project, RepoSlug};
use crate::services::events::EventLog;
use crate::services::settings::SettingsService;

/// The setting that makes milestone titles versions.
pub const SEMVER_KEY: &str = "milestones.semver";

/// A milestone with its open issues and pull requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MilestoneDetail {
    pub milestone: Milestone,
    /// Open issues and pull requests, issues first, then by number.
    pub open_items: Vec<ForgeItem>,
    /// How many of `open_items` are labelled P0 or P1.
    pub open_high_priority: usize,
}

/// Open items moved (or, for a dry run, to move) from one milestone to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roll {
    pub from: Milestone,
    pub to: Milestone,
    /// Issues first, then by number.
    pub items: Vec<ForgeItem>,
    /// `false` for a dry run: nothing moved.
    pub applied: bool,
}

/// How `close` treats open items.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloseOptions {
    /// Moves the open items to this milestone first.
    pub roll_to: Option<String>,
    /// Closes even with open items (left where they are).
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closed {
    pub milestone: Milestone,
    /// The items moved by `roll_to`.
    pub rolled: Option<Roll>,
}

pub struct MilestoneService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
    events: Arc<EventLog>,
    settings: Arc<SettingsService>,
}

impl MilestoneService {
    pub fn new(
        store: Arc<dyn Store>,
        forge: Arc<dyn Forge>,
        events: Arc<EventLog>,
        settings: Arc<SettingsService>,
    ) -> Self {
        Self {
            store,
            forge,
            events,
            settings,
        }
    }

    /// The milestone of `repo` titled `selector`, else numbered `selector` (`7` or `#7`).
    pub async fn find(&self, repo: &RepoSlug, selector: &str) -> CoreResult<Milestone> {
        self.project_of(repo).await?;
        self.find_in(repo, selector).await
    }

    /// The milestone with its open issues and pull requests.
    pub async fn show(&self, repo: &RepoSlug, selector: &str) -> CoreResult<MilestoneDetail> {
        let milestone = self.find(repo, selector).await?;
        let open_items = self.open_items(&milestone).await?;
        let open_high_priority = open_items
            .iter()
            .filter(|i| is_high_priority(&i.labels))
            .count();
        Ok(MilestoneDetail {
            milestone,
            open_items,
            open_high_priority,
        })
    }

    /// What release notes for the milestone are written from: its closed issues and the
    /// merged pull requests that closed them. Changes nothing.
    pub async fn release_brief(
        &self,
        repo: &RepoSlug,
        selector: &str,
    ) -> CoreResult<(Project, crate::authoring::ReleaseBrief)> {
        let project = self.project_of(repo).await?;
        let milestone = self.find_in(repo, selector).await?;
        // Pull requests assigned to the milestone directly count too, not only those
        // closing its issues; the brief keeps each once.
        let items = self.all_items(&milestone).await?;
        let linked = self
            .forge
            .milestone_linked_prs(repo, milestone.number)
            .await?;
        let brief = crate::authoring::release_brief(&milestone, &items, &linked)?;
        Ok((project, brief))
    }

    /// Creates a milestone. `Invalid` for an empty title (or, with `milestones.semver`, one
    /// that is not a version; versions are written `vX.Y.Z`), `Conflict` when the title is
    /// taken.
    pub async fn create(&self, repo: &RepoSlug, mut new: NewMilestone) -> CoreResult<Milestone> {
        let project = self.project_of(repo).await?;
        new.title = self.check_title(&project, &new.title).await?;
        let existing = self.forge.list_milestones(repo).await?;
        if let Some(m) = existing.iter().find(|m| m.title == new.title) {
            return Err(CoreError::Conflict {
                message: format!("{repo} already has milestone {} (#{})", m.title, m.number),
                hint: None,
            });
        }
        Ok(self.forge.create_milestone(repo, &new).await?)
    }

    /// Changes a milestone's title, description or due date. `Invalid` when nothing changes
    /// or the new title is not allowed (see [`Self::create`]).
    pub async fn edit(
        &self,
        repo: &RepoSlug,
        selector: &str,
        mut edit: MilestoneEdit,
    ) -> CoreResult<Milestone> {
        let project = self.project_of(repo).await?;
        if edit.is_empty() {
            return Err(invalid("nothing to change"));
        }
        let milestone = self.find_in(repo, selector).await?;
        if let Some(title) = &edit.title {
            let title = self.check_title(&project, title).await?;
            let existing = self.forge.list_milestones(repo).await?;
            if existing
                .iter()
                .any(|m| m.title == title && m.number != milestone.number)
            {
                return Err(CoreError::Conflict {
                    message: format!("{repo} already has milestone {title}"),
                    hint: None,
                });
            }
            edit.title = Some(title);
        }
        Ok(self
            .forge
            .update_milestone(repo, milestone.number, &edit)
            .await?)
    }

    /// Closes a milestone. `Conflict` while it has open items, unless they are rolled to
    /// `roll_to` first or `force` leaves them.
    pub async fn close(
        &self,
        repo: &RepoSlug,
        selector: &str,
        options: CloseOptions,
    ) -> CoreResult<Closed> {
        let project = self.project_of(repo).await?;
        let milestone = self.find_in(repo, selector).await?;
        let rolled = match &options.roll_to {
            Some(to) => Some(self.roll_in(&project, &milestone, to, None, false).await?),
            None if options.force => None,
            None => {
                let open = self.open_items(&milestone).await?;
                if !open.is_empty() {
                    let numbers: Vec<String> =
                        open.iter().map(|i| format!("#{}", i.number)).collect();
                    return Err(CoreError::Conflict {
                        message: format!(
                            "{} has {} open item{} ({})",
                            milestone.title,
                            open.len(),
                            if open.len() == 1 { "" } else { "s" },
                            numbers.join(", ")
                        ),
                        hint: Some(
                            "move them with --roll-to <milestone>, or close anyway with --force"
                                .to_string(),
                        ),
                    });
                }
                None
            }
        };
        let milestone = self
            .set_state(repo, milestone.number, MilestoneState::Closed)
            .await?;
        Ok(Closed { milestone, rolled })
    }

    pub async fn reopen(&self, repo: &RepoSlug, selector: &str) -> CoreResult<Milestone> {
        let milestone = self.find(repo, selector).await?;
        self.set_state(repo, milestone.number, MilestoneState::Open)
            .await
    }

    /// Creates a *draft* release of the milestone: tagged with its title (the version),
    /// named `name`, with notes `body`. `Invalid` for empty notes.
    pub async fn draft_release(
        &self,
        repo: &RepoSlug,
        selector: &str,
        name: &str,
        body: &str,
    ) -> CoreResult<crate::forge::Release> {
        if body.trim().is_empty() {
            return Err(invalid("the release notes are empty"));
        }
        self.project_of(repo).await?;
        let milestone = self.find_in(repo, selector).await?;
        let name = if name.trim().is_empty() {
            milestone.title.clone()
        } else {
            name.trim().to_string()
        };
        let release = crate::forge::NewRelease {
            tag: milestone.title.clone(),
            name,
            body: body.to_string(),
        };
        Ok(self.forge.create_draft_release(repo, &release).await?)
    }

    /// Deletes a milestone; its items are left in none. Returns it as it was.
    pub async fn delete(&self, repo: &RepoSlug, selector: &str) -> CoreResult<Milestone> {
        let milestone = self.find(repo, selector).await?;
        self.forge.delete_milestone(repo, milestone.number).await?;
        Ok(milestone)
    }

    /// The version after the latest versioned milestone of `repo`, open or closed.
    pub async fn next_version(&self, repo: &RepoSlug, bump: Bump) -> CoreResult<Version> {
        self.project_of(repo).await?;
        let milestones = self.forge.list_milestones(repo).await?;
        Ok(Version::next_after(
            milestones.iter().map(|m| m.title.as_str()),
            bump,
        ))
    }

    /// Moves the open issues and pull requests of milestone `from` to the open milestone
    /// `to` (only those numbered in `only`, when given). A dry run moves nothing and lists
    /// what would move.
    pub async fn roll(
        &self,
        repo: &RepoSlug,
        from: &str,
        to: &str,
        only: Option<Vec<u64>>,
        dry_run: bool,
    ) -> CoreResult<Roll> {
        let project = self.project_of(repo).await?;
        let from = self.find_in(repo, from).await?;
        self.roll_in(&project, &from, to, only, dry_run).await
    }

    async fn roll_in(
        &self,
        project: &Project,
        from: &Milestone,
        to: &str,
        only: Option<Vec<u64>>,
        dry_run: bool,
    ) -> CoreResult<Roll> {
        let repo = &from.repo;
        let to = self.find_in(repo, to).await?;
        if to.number == from.number {
            return Err(invalid(format!("cannot roll {} into itself", from.title)));
        }
        if to.state != MilestoneState::Open {
            return Err(CoreError::Invalid {
                message: format!("{} is closed", to.title),
                hint: Some(format!(
                    "reopen it with `vett milestone reopen {}`",
                    to.title
                )),
            });
        }
        let mut items = self.open_items(from).await?;
        if let Some(only) = &only {
            items.retain(|i| only.contains(&i.number));
        }
        if !dry_run {
            for item in &items {
                self.forge
                    .set_milestone(repo, item.kind, item.number, Some(&to.title))
                    .await?;
                self.events
                    .emit(NewEvent {
                        kind: EventKind::ForgeItemUpdated,
                        project: Some(project.id),
                        payload: json!({
                            "repo": repo.to_string(),
                            "kind": item.kind.as_str(),
                            "number": item.number,
                            "milestone": to.title,
                        }),
                    })
                    .await?;
            }
        }
        Ok(Roll {
            from: from.clone(),
            to,
            items,
            applied: !dry_run,
        })
    }

    async fn set_state(
        &self,
        repo: &RepoSlug,
        number: u64,
        state: MilestoneState,
    ) -> CoreResult<Milestone> {
        let edit = MilestoneEdit {
            state: Some(state),
            ..MilestoneEdit::default()
        };
        Ok(self.forge.update_milestone(repo, number, &edit).await?)
    }

    /// Every issue and pull request of `milestone` (any state).
    async fn all_items(&self, milestone: &Milestone) -> CoreResult<Vec<ForgeItem>> {
        let (repo, number) = (&milestone.repo, milestone.number);
        let mut items = self.forge.milestone_items(repo, number).await?;
        items.retain(|i| i.kind == ItemKind::Issue);
        let prs = self.forge.milestone_pull_requests(repo, number).await?;
        items.extend(prs.into_iter().filter(|p| p.kind == ItemKind::Pr));
        Ok(items)
    }

    /// Open issues and pull requests of `milestone`: issues first, then by number.
    async fn open_items(&self, milestone: &Milestone) -> CoreResult<Vec<ForgeItem>> {
        let mut items = self.all_items(milestone).await?;
        items.retain(|i| i.state == ItemState::Open);
        items.sort_by_key(|i| (i.kind.as_str() != "issue", i.number));
        Ok(items)
    }

    async fn find_in(&self, repo: &RepoSlug, selector: &str) -> CoreResult<Milestone> {
        let milestones = self.forge.list_milestones(repo).await?;
        let number = selector
            .strip_prefix('#')
            .unwrap_or(selector)
            .parse::<u64>();
        milestones
            .iter()
            .find(|m| m.title == selector)
            .or_else(|| {
                number
                    .ok()
                    .and_then(|n| milestones.iter().find(|m| m.number == n))
            })
            .cloned()
            .ok_or_else(|| CoreError::NotFound {
                what: format!("milestone `{selector}` of {repo}"),
            })
    }

    /// The title to write: trimmed, not empty and, with `milestones.semver`, a version
    /// (written `vX.Y.Z`).
    async fn check_title(&self, project: &Project, title: &str) -> CoreResult<String> {
        let title = title.trim();
        if title.is_empty() {
            return Err(invalid("the milestone title is empty"));
        }
        if !self.settings.flag(Some(project.id), SEMVER_KEY).await? {
            return Ok(title.to_string());
        }
        title
            .parse::<Version>()
            .map(|v| v.to_string())
            .map_err(|e| CoreError::Invalid {
                message: e.to_string(),
                hint: Some(format!("{SEMVER_KEY} is on for this project")),
            })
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
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::Invalid {
        message: message.into(),
        hint: None,
    }
}
