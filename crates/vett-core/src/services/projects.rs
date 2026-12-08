use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use crate::error::{CoreError, CoreResult, PortErrorKind};
use crate::event::{EventKind, NewEvent};
use crate::ids::ProjectId;
use crate::ports::{Clock, IdGen, Store, Vcs};
use crate::project::{Project, RepoSlug};
use crate::services::events::EventLog;

pub struct ProjectService {
    store: Arc<dyn Store>,
    vcs: Arc<dyn Vcs>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
    /// Serializes check-then-act sequences in `register` and `remove`, so concurrent
    /// clients cannot both pass the existence check and then collide on insert.
    write_lock: futures::lock::Mutex<()>,
}

impl ProjectService {
    pub fn new(
        store: Arc<dyn Store>,
        vcs: Arc<dyn Vcs>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
    ) -> Self {
        Self {
            store,
            vcs,
            clock,
            ids,
            events,
            write_lock: futures::lock::Mutex::new(()),
        }
    }

    pub async fn list(&self) -> CoreResult<Vec<Project>> {
        let mut projects = self.store.list_projects().await?;
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(projects)
    }

    /// Registers the repository containing `path`, or returns it if already registered.
    pub async fn register(&self, path: &Path) -> CoreResult<Project> {
        let _guard = self.write_lock.lock().await;
        let info = self.vcs.discover(path).await?;
        let existing = self.store.list_projects().await?;
        if let Some(found) = existing.iter().find(|p| p.root == info.root) {
            return Ok(found.clone());
        }
        let name = match &info.repo {
            Some(repo) => unique_name(repo, &existing),
            None => unique_local_name(&info.root, &existing),
        };
        let project = Project {
            id: ProjectId(self.ids.new_uuid()),
            name,
            root: info.root,
            repo: info.repo,
            default_branch: info.default_branch,
            registered_at: self.clock.now(),
        };
        self.store.insert_project(&project).await?;
        self.events
            .emit(NewEvent {
                kind: EventKind::ProjectRegistered,
                project: Some(project.id),
                payload: json!({
                    "name": project.name,
                    "repo": project.repo.as_ref().map_or_else(String::new, ToString::to_string),
                    "root": project.root.display().to_string(),
                }),
            })
            .await?;
        Ok(project)
    }

    /// The project owning `cwd`, registering it on first use.
    pub async fn resolve_current(&self, cwd: &Path) -> CoreResult<Project> {
        self.register(cwd).await
    }

    /// Looks up by name, id, or root path.
    pub async fn find(&self, selector: &str) -> CoreResult<Project> {
        self.store
            .list_projects()
            .await?
            .into_iter()
            .find(|p| {
                p.name == selector || p.id.to_string() == selector || p.root == Path::new(selector)
            })
            .ok_or_else(|| CoreError::NotFound {
                what: format!("project `{selector}`"),
            })
    }

    pub async fn remove(&self, selector: &str) -> CoreResult<Project> {
        let _guard = self.write_lock.lock().await;
        let project = self.find(selector).await?;
        self.store.delete_project(project.id).await.map_err(|e| {
            if e.kind == PortErrorKind::Conflict {
                CoreError::Conflict {
                    message: format!("project `{}` still has tasks", project.name),
                    hint: Some("projects with tasks cannot be removed yet".to_string()),
                }
            } else {
                e.into()
            }
        })?;
        self.events
            .emit(NewEvent {
                kind: EventKind::ProjectRemoved,
                project: Some(project.id),
                payload: json!({ "name": project.name }),
            })
            .await?;
        Ok(project)
    }
}

/// `widget`, then `owner-widget`, then `owner-widget-2`, ...
fn unique_name(repo: &RepoSlug, existing: &[Project]) -> String {
    let taken = |name: &str| existing.iter().any(|p| p.name == name);
    if !taken(&repo.name) {
        return repo.name.clone();
    }
    let base = format!("{}-{}", repo.owner, repo.name);
    dedup_name(&base, existing)
}

/// Directory basename for local-only repos without a GitHub remote (`my-app`, `my-app-2`, ...).
fn unique_local_name(root: &Path, existing: &[Project]) -> String {
    let base = root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("project");
    dedup_name(base, existing)
}

fn dedup_name(base: &str, existing: &[Project]) -> String {
    let taken = |name: &str| existing.iter().any(|p| p.name == name);
    if !taken(base) {
        return base.to_string();
    }
    let mut n = 2;
    loop {
        let candidate = format!("{base}-{n}");
        if !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}
