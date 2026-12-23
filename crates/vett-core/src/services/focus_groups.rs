//! Focus groups: named sets of projects the person works on together.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{CoreError, CoreResult, PortError};
use crate::event::{EventKind, NewEvent};
use crate::ports::{IdGen, StateStore, Store};
use crate::services::events::EventLog;

/// Where the groups are in the daemon's state.
const KEY: &str = "focus_groups";
/// The longest name, in characters.
pub const MAX_NAME: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusGroup {
    /// Stays the same when it is renamed.
    pub id: String,
    pub name: String,
    /// Names of registered projects.
    pub projects: Vec<String>,
}

pub struct FocusGroupService {
    state: Arc<dyn StateStore>,
    store: Arc<dyn Store>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
    /// Groups are read, changed and written as one.
    write_lock: futures::lock::Mutex<()>,
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::Invalid {
        message: message.into(),
        hint: None,
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn checked(name: &str) -> CoreResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(invalid(format!(
            "a group's name is 1 to {MAX_NAME} characters"
        )));
    }
    Ok(name.to_owned())
}

fn find(groups: &[FocusGroup], name: &str) -> Option<usize> {
    groups.iter().position(|g| same(&g.name, name.trim()))
}

impl FocusGroupService {
    pub fn new(
        state: Arc<dyn StateStore>,
        store: Arc<dyn Store>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
    ) -> Self {
        Self {
            state,
            store,
            ids,
            events,
            write_lock: futures::lock::Mutex::new(()),
        }
    }

    async fn registered(&self) -> CoreResult<Vec<String>> {
        let all = self.store.list_projects().await?;
        Ok(all.into_iter().map(|p| p.name).collect())
    }

    /// Every group by name, without the projects that were removed since.
    pub async fn list(&self) -> CoreResult<Vec<FocusGroup>> {
        let mut groups: Vec<FocusGroup> = match self.state.get_state(KEY).await? {
            Some(v) => serde_json::from_value(v)
                .map_err(|e| PortError::internal(format!("the stored focus groups: {e}")))?,
            None => Vec::new(),
        };
        let registered = self.registered().await?;
        for g in &mut groups {
            g.projects.retain(|p| registered.contains(p));
        }
        groups.sort_by_key(|g| g.name.to_lowercase());
        Ok(groups)
    }

    async fn write(&self, groups: &[FocusGroup], changed: &FocusGroup) -> CoreResult<()> {
        self.state.put_state(KEY, Some(&json!(groups))).await?;
        self.events
            .emit(NewEvent {
                kind: EventKind::FocusGroupsChanged,
                project: None,
                payload: json!({ "id": changed.id, "name": changed.name }),
            })
            .await?;
        Ok(())
    }

    /// Creates the group `name` with `projects`, or gives an existing one those projects or
    /// another name.
    pub async fn put(
        &self,
        name: &str,
        projects: Option<Vec<String>>,
        rename_to: Option<&str>,
    ) -> CoreResult<FocusGroup> {
        let _guard = self.write_lock.lock().await;
        let mut groups = self.list().await?;
        let found = find(&groups, name);
        let projects = match projects {
            Some(wanted) => Some(self.known(&wanted).await?),
            None => None,
        };
        let at = match (found, rename_to, &projects) {
            (Some(at), ..) => at,
            (None, None, Some(_)) => {
                groups.push(FocusGroup {
                    id: self.ids.new_uuid().to_string(),
                    name: checked(name)?,
                    projects: Vec::new(),
                });
                groups.len() - 1
            }
            (None, None, None) => return Err(invalid("a group needs projects")),
            (None, Some(_), _) => return Err(missing(name)),
        };
        if let Some(to) = rename_to {
            let to = checked(to)?;
            if find(&groups, &to).is_some_and(|other| other != at) {
                return Err(CoreError::Conflict {
                    message: format!("there is a group `{to}` already"),
                    hint: None,
                });
            }
            groups[at].name = to;
        }
        if let Some(projects) = projects {
            groups[at].projects = projects;
        }
        let group = groups[at].clone();
        self.write(&groups, &group).await?;
        Ok(group)
    }

    /// `wanted` as registered, each once.
    async fn known(&self, wanted: &[String]) -> CoreResult<Vec<String>> {
        let registered = self.registered().await?;
        let mut out: Vec<String> = Vec::new();
        for w in wanted {
            let known = registered.iter().find(|p| same(p, w));
            let known = known.ok_or_else(|| CoreError::NotFound {
                what: format!("project `{w}`"),
            })?;
            if !out.contains(known) {
                out.push(known.clone());
            }
        }
        if out.is_empty() {
            return Err(invalid("a group needs at least one project"));
        }
        Ok(out)
    }

    pub async fn delete(&self, name: &str) -> CoreResult<FocusGroup> {
        let _guard = self.write_lock.lock().await;
        let mut groups = self.list().await?;
        let at = find(&groups, name).ok_or_else(|| missing(name))?;
        let gone = groups.remove(at);
        self.write(&groups, &gone).await?;
        Ok(gone)
    }
}

fn missing(name: &str) -> CoreError {
    CoreError::NotFound {
        what: format!("focus group `{name}`"),
    }
}
