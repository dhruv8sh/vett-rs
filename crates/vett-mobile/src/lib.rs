//! View-models for the vett Android client.
//!
//! Plain state plus `update(msg)`: no UI toolkit and no I/O, so the models are
//! tested on the host and the same code is driven by the egui views on the
//! phone. See `docs/superpowers/plans/2026-12-13-vett-android-egui.md`.

pub mod badges;

use vett_api::{PRIORITIES, ProjectDto, PullRequestDto, TaskDto};

/// What the dashboard screen shows: the projects, the one picked, its tasks.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Dashboard {
    projects: Vec<ProjectDto>,
    selected: Option<String>,
    tasks: Vec<TaskDto>,
    prs: Vec<PullRequestDto>,
    tab: Tab,
    /// Screens opened over the home tabs; the last one is shown.
    stack: Vec<Screen>,
    connection: Connection,
    /// Failed connection attempts since the last success.
    failures: u32,
}

/// Wait before reconnect attempt `n` (0-based): 1s, 2s, 4s, ... capped at 30s.
#[must_use]
pub fn reconnect_delay_ms(failures: u32) -> u64 {
    const MAX_MS: u64 = 30_000;
    1_000u64
        .checked_shl(failures.min(15))
        .unwrap_or(MAX_MS)
        .min(MAX_MS)
}

/// The two lists on the home screen.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Tasks,
    Prs,
}

/// A detail screen over the home tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Task { id: String },
    Pr { repo: String, number: u64 },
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
    /// A connection attempt started.
    Connecting,
    Connected,
    Disconnected(String),
    Projects(Vec<ProjectDto>),
    Tasks(Vec<TaskDto>),
    Prs(Vec<PullRequestDto>),
    SelectProject(String),
    SelectTab(Tab),
    Open(Screen),
    /// The system back gesture or button.
    Back,
    /// Pull to refresh, or an event saying the data changed.
    Refresh,
}

/// What the shell must do after an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    FetchProjects,
    FetchTasks {
        project_id: String,
    },
    FetchPrs {
        repo: String,
    },
    /// Drop the current connection and open a new one after `delay_ms`.
    Reconnect {
        delay_ms: u64,
    },
    /// Back on the home screen: leave the app (Android finishes the activity).
    Exit,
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

    #[must_use]
    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// The detail screen shown, or `None` on the home tabs.
    #[must_use]
    pub fn screen(&self) -> Option<&Screen> {
        self.stack.last()
    }

    #[must_use]
    pub fn task(&self, id: &str) -> Option<&TaskDto> {
        self.tasks.iter().find(|t| t.id == id)
    }

    #[must_use]
    pub fn pr(&self, repo: &str, number: u64) -> Option<&PullRequestDto> {
        self.prs
            .iter()
            .find(|p| p.repo == repo && p.number == number)
    }

    /// The selected project's open PRs, the ones needing attention first
    /// (failing CI or conflicts, then changes requested, then the rest, drafts
    /// last), then most recently updated.
    #[must_use]
    pub fn prs(&self) -> Vec<&PullRequestDto> {
        let Some(repo) = self.selected().map(|p| p.repo.as_str()) else {
            return Vec::new();
        };
        let mut prs: Vec<&PullRequestDto> = self
            .prs
            .iter()
            .filter(|p| p.repo == repo && p.state == vett_api::ItemStateDto::Open)
            .collect();
        prs.sort_by(|a, b| {
            badges::pr_attention(a)
                .cmp(&badges::pr_attention(b))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        prs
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
            Msg::Connecting => {
                self.connection = Connection::Connecting;
                Vec::new()
            }
            Msg::Connected => {
                self.connection = Connection::Connected;
                self.failures = 0;
                vec![Effect::FetchProjects]
            }
            Msg::Disconnected(why) => {
                // Several requests failing together are one outage: one reconnect.
                let already = matches!(self.connection, Connection::Offline(_));
                self.connection = Connection::Offline(why);
                if already {
                    return Vec::new();
                }
                let delay_ms = reconnect_delay_ms(self.failures);
                self.failures = self.failures.saturating_add(1);
                vec![Effect::Reconnect { delay_ms }]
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
                self.fetch_project()
            }
            Msg::Tasks(tasks) => {
                self.tasks = tasks;
                Vec::new()
            }
            Msg::Prs(prs) => {
                self.prs = prs;
                Vec::new()
            }
            Msg::SelectTab(tab) => {
                self.tab = tab;
                Vec::new()
            }
            Msg::Open(screen) => {
                if self.stack.last() != Some(&screen) {
                    self.stack.push(screen);
                }
                Vec::new()
            }
            Msg::Back => {
                if self.stack.pop().is_some() {
                    Vec::new()
                } else {
                    vec![Effect::Exit]
                }
            }
            Msg::Refresh => match self.connection {
                Connection::Connected => self.fetch_project(),
                // Pull to refresh while offline: try again now.
                Connection::Offline(_) => vec![Effect::Reconnect { delay_ms: 0 }],
                Connection::Connecting => Vec::new(),
            },
            Msg::SelectProject(id) => {
                if !self.projects.iter().any(|p| p.id == id)
                    || self.selected.as_deref() == Some(&id)
                {
                    return Vec::new();
                }
                self.selected = Some(id);
                self.stack.clear();
                self.fetch_project()
            }
        }
    }

    /// Everything the selected project's screens show.
    fn fetch_project(&self) -> Vec<Effect> {
        let Some(project) = self.selected() else {
            return Vec::new();
        };
        vec![
            Effect::FetchTasks {
                project_id: project.id.clone(),
            },
            Effect::FetchPrs {
                repo: project.repo.clone(),
            },
        ]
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
            "id": id, "name": id, "root": "/r", "repo": format!("o/{id}"),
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
            vec![
                Effect::FetchTasks {
                    project_id: "a".into()
                },
                Effect::FetchPrs { repo: "o/a".into() },
            ]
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
    fn reconnect_backs_off_and_resets_on_success() {
        let mut d = Dashboard::default();
        let delay = |fx: Vec<Effect>| match fx.as_slice() {
            [Effect::Reconnect { delay_ms }] => *delay_ms,
            other => panic!("{other:?}"),
        };
        assert_eq!(delay(d.update(Msg::Disconnected("x".into()))), 1_000);
        // A second failure in the same outage does not schedule another attempt.
        assert_eq!(d.update(Msg::Disconnected("y".into())), []);
        d.update(Msg::Connecting);
        assert_eq!(delay(d.update(Msg::Disconnected("x".into()))), 2_000);
        d.update(Msg::Connected);
        assert_eq!(delay(d.update(Msg::Disconnected("x".into()))), 1_000);
    }

    #[test]
    fn reconnect_delay_is_capped() {
        assert_eq!(reconnect_delay_ms(0), 1_000);
        assert_eq!(reconnect_delay_ms(4), 16_000);
        assert_eq!(reconnect_delay_ms(5), 30_000);
        assert_eq!(reconnect_delay_ms(u32::MAX), 30_000);
    }

    #[test]
    fn refresh_while_offline_reconnects_now() {
        let mut d = Dashboard::default();
        d.update(Msg::Disconnected("x".into()));
        assert_eq!(d.update(Msg::Refresh), [Effect::Reconnect { delay_ms: 0 }]);
    }

    #[test]
    fn offline_keeps_the_last_data() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a")]));
        d.update(Msg::Disconnected("timed out".into()));
        assert_eq!(d.connection(), &Connection::Offline("timed out".into()));
        assert_eq!(d.projects().len(), 1);
    }
    fn pr(
        repo: &str,
        number: u64,
        updated_at: &str,
        ci: Option<&str>,
        draft: bool,
    ) -> PullRequestDto {
        serde_json::from_value(serde_json::json!({
            "repo": repo, "number": number, "title": format!("pr {number}"), "author": "me",
            "state": "open", "draft": draft, "url": "u", "head_ref": "h",
            "updated_at": updated_at,
            "ci_status": ci.map(|state| serde_json::json!({"state": state, "total": 1})),
        }))
        .unwrap()
    }

    #[test]
    fn prs_needing_attention_come_first_and_drafts_last() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a")]));
        d.update(Msg::Prs(vec![
            pr("o/a", 1, "9", Some("success"), false),
            pr("o/a", 2, "1", Some("failure"), false),
            pr("o/a", 3, "9", None, true),
            pr("o/a", 4, "5", None, false),
            pr("o/other", 5, "9", Some("failure"), false),
        ]));
        let numbers: Vec<u64> = d.prs().iter().map(|p| p.number).collect();
        assert_eq!(numbers, [2, 1, 4, 3]);
    }

    #[test]
    fn back_pops_screens_then_exits() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a")]));
        d.update(Msg::Open(Screen::Task { id: "t".into() }));
        d.update(Msg::Open(Screen::Pr {
            repo: "o/a".into(),
            number: 1,
        }));
        assert!(matches!(d.screen(), Some(Screen::Pr { number: 1, .. })));
        assert_eq!(d.update(Msg::Back), []);
        assert_eq!(d.screen(), Some(&Screen::Task { id: "t".into() }));
        assert_eq!(d.update(Msg::Back), []);
        assert_eq!(d.screen(), None);
        assert_eq!(d.update(Msg::Back), [Effect::Exit]);
    }

    #[test]
    fn opening_the_same_screen_twice_needs_one_back() {
        let mut d = Dashboard::default();
        let task = Screen::Task { id: "t".into() };
        d.update(Msg::Open(task.clone()));
        d.update(Msg::Open(task));
        d.update(Msg::Back);
        assert_eq!(d.screen(), None);
    }

    #[test]
    fn switching_project_closes_detail_screens() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a"), project("b")]));
        d.update(Msg::Open(Screen::Task { id: "t".into() }));
        d.update(Msg::SelectProject("b".into()));
        assert_eq!(d.screen(), None);
    }

    #[test]
    fn refresh_refetches_only_when_connected() {
        let mut d = Dashboard::default();
        d.update(Msg::Projects(vec![project("a")]));
        assert_eq!(d.update(Msg::Refresh), []);
        d.update(Msg::Connected);
        assert_eq!(d.update(Msg::Refresh).len(), 2);
    }
}
