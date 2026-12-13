//! View-models for the vett Android client.
//!
//! Plain state plus `update(msg)`: no UI toolkit and no I/O, so the models are
//! tested on the host and the same code is driven by the GPUI views on the
//! phone. See `docs/superpowers/plans/2026-12-13-vett-gpui-android.md`.

use vett_api::{PRIORITIES, ProjectDto, TaskDto};

/// What the dashboard screen shows: the projects, the one picked, its tasks.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Dashboard {
    projects: Vec<ProjectDto>,
    selected: Option<String>,
    tasks: Vec<TaskDto>,
    connection: Connection,
}

/// The state of the link to the daemon, as the phone sees it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Connecting,
    Connected,
    /// Lost or refused; the message is shown to the user.
    Offline(String),
}

/// An input to the dashboard: a daemon reply, an event, or a tap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    Connected,
    Disconnected(String),
    Projects(Vec<ProjectDto>),
    Tasks(Vec<TaskDto>),
    SelectProject(String),
}

/// What the shell must do after an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    FetchProjects,
    FetchTasks { project_id: String },
}

impl Dashboard {
    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    #[must_use]
    pub fn projects(&self) -> &[ProjectDto] {
        &self.projects
    }

    #[must_use]
    pub fn selected(&self) -> Option<&ProjectDto> {
        let id = self.selected.as_deref()?;
        self.projects.iter().find(|p| p.id == id)
    }

    /// The selected project's tasks, most urgent first, then most recently updated.
    #[must_use]
    pub fn tasks(&self) -> Vec<&TaskDto> {
        let Some(id) = self.selected.as_deref() else {
            return Vec::new();
        };
        let mut tasks: Vec<&TaskDto> = self.tasks.iter().filter(|t| t.project_id == id).collect();
        tasks.sort_by(|a, b| {
            priority_rank(&a.priority)
                .cmp(&priority_rank(&b.priority))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        tasks
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Connected => {
                self.connection = Connection::Connected;
                vec![Effect::FetchProjects]
            }
            Msg::Disconnected(why) => {
                self.connection = Connection::Offline(why);
                Vec::new()
            }
            Msg::Projects(projects) => {
                self.projects = projects;
                let still_there = self
                    .selected
                    .as_deref()
                    .is_some_and(|id| self.projects.iter().any(|p| p.id == id));
                if !still_there {
                    self.selected = self.projects.first().map(|p| p.id.clone());
                }
                self.fetch_tasks()
            }
            Msg::Tasks(tasks) => {
                self.tasks = tasks;
                Vec::new()
            }
            Msg::SelectProject(id) => {
                if !self.projects.iter().any(|p| p.id == id)
                    || self.selected.as_deref() == Some(&id)
                {
                    return Vec::new();
                }
                self.selected = Some(id);
                self.fetch_tasks()
            }
        }
    }

    fn fetch_tasks(&self) -> Vec<Effect> {
        self.selected
            .iter()
            .map(|id| Effect::FetchTasks {
                project_id: id.clone(),
            })
            .collect()
    }
}

/// Unknown priorities sort after every known one.
fn priority_rank(priority: &str) -> usize {
    PRIORITIES
        .iter()
        .position(|p| *p == priority)
        .unwrap_or(PRIORITIES.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str) -> ProjectDto {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "root": "/r", "repo": "o/r",
            "default_branch": "main", "registered_at": "t",
        }))
        .unwrap()
    }

    fn task(name: &str, project_id: &str, priority: &str, updated_at: &str) -> TaskDto {
        serde_json::from_value(serde_json::json!({
            "id": name, "project": project_id, "project_id": project_id, "name": name,
            "slug": name, "kind": "dev", "owner": null, "branch": "b", "base": "main",
            "worktree": "/w", "owned_paths": [], "status": "planned", "priority": priority,
            "created_at": "t", "updated_at": updated_at,
        }))
        .unwrap()
    }

    #[test]
    fn connecting_then_connected_fetches_projects() {
        let mut d = Dashboard::default();
        assert_eq!(d.connection(), &Connection::Connecting);
        assert_eq!(d.update(Msg::Connected), vec![Effect::FetchProjects]);
        assert_eq!(d.connection(), &Connection::Connected);
    }

    #[test]
    fn first_project_is_selected_and_its_tasks_fetched() {
        let mut d = Dashboard::default();
        let fx = d.update(Msg::Projects(vec![project("a"), project("b")]));
        assert_eq!(
            fx,
            vec![Effect::FetchTasks {
                project_id: "a".into()
            }]
        );
        assert_eq!(d.selected().map(|p| p.id.as_str()), Some("a"));
    }

    #[test]
    fn selection_survives_a_refresh_and_falls_back_when_removed() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a"), project("b")]));
        d.update(Msg::SelectProject("b".into()));
        d.update(Msg::Projects(vec![project("a"), project("b")]));
        assert_eq!(d.selected().map(|p| p.id.as_str()), Some("b"));
        d.update(Msg::Projects(vec![project("a")]));
        assert_eq!(d.selected().map(|p| p.id.as_str()), Some("a"));
    }

    #[test]
    fn selecting_unknown_or_same_project_does_nothing() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a")]));
        assert_eq!(d.update(Msg::SelectProject("zz".into())), []);
        assert_eq!(d.update(Msg::SelectProject("a".into())), []);
    }

    #[test]
    fn tasks_are_filtered_and_sorted_by_priority_then_recency() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a"), project("b")]));
        d.update(Msg::Tasks(vec![
            task("old-normal", "a", "normal", "1"),
            task("new-normal", "a", "normal", "2"),
            task("urgent", "a", "urgent", "0"),
            task("weird", "a", "someday", "9"),
            task("other", "b", "urgent", "9"),
        ]));
        let names: Vec<&str> = d.tasks().iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["urgent", "new-normal", "old-normal", "weird"]);
    }

    #[test]
    fn offline_keeps_the_last_data() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a")]));
        d.update(Msg::Disconnected("timed out".into()));
        assert_eq!(d.connection(), &Connection::Offline("timed out".into()));
        assert_eq!(d.projects().len(), 1);
    }
}
