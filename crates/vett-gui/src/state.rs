//! What the window shows, as plain data: updated by daemon replies and events, read by the
//! view. Nothing here touches egui, so it is tested without a window.

use std::collections::VecDeque;

use vett_api::{EventDto, HealthDto, ProjectDto, ReviewDto, TaskDto};

/// How many daemon events the console keeps.
pub const LOG_CAP: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Up(HealthDto),
    Down(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Tasks,
    Reviews,
}

/// The row the inspector shows, by id so it survives a reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sel {
    Task(String),
    Review(String),
}

/// A finished action, shown in the status bar until the next one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub ok: bool,
    pub text: String,
}

#[derive(Debug)]
pub struct State {
    pub socket: String,
    pub link: Link,
    pub projects: Vec<ProjectDto>,
    /// Index into `projects`; `None` shows every project's tasks.
    pub selected: Option<usize>,
    pub tasks: Vec<TaskDto>,
    pub reviews: Vec<ReviewDto>,
    pub log: VecDeque<EventDto>,
    pub tab: Tab,
    /// Case-insensitive text every listed row must contain somewhere.
    pub filter: String,
    pub sel: Option<Sel>,
    pub notice: Option<Notice>,
    /// Review ids with an action in flight, so their buttons stay disabled.
    pub busy: Vec<String>,
}

impl State {
    pub fn new(socket: String) -> Self {
        Self {
            socket,
            link: Link::Connecting,
            projects: Vec::new(),
            selected: None,
            tasks: Vec::new(),
            reviews: Vec::new(),
            log: VecDeque::new(),
            tab: Tab::Tasks,
            filter: String::new(),
            sel: None,
            notice: None,
            busy: Vec::new(),
        }
    }

    pub fn selected_project(&self) -> Option<&ProjectDto> {
        self.selected.and_then(|i| self.projects.get(i))
    }

    /// Replaces the project list, keeping the selection on the same project when it is still
    /// there.
    pub fn set_projects(&mut self, projects: Vec<ProjectDto>) {
        let keep = self.selected_project().map(|p| p.id.clone());
        self.selected = keep.and_then(|id| projects.iter().position(|p| p.id == id));
        self.projects = projects;
    }

    fn in_project(&self, project_id: &str) -> bool {
        self.selected_project().is_none_or(|p| p.id == project_id)
    }

    /// The tasks of the selected project (all when none is) matching the filter, newest
    /// first.
    pub fn visible_tasks(&self) -> Vec<&TaskDto> {
        let mut out: Vec<&TaskDto> = self
            .tasks
            .iter()
            .filter(|t| self.in_project(&t.project_id))
            .filter(|t| {
                matches(
                    &self.filter,
                    &[
                        &t.name,
                        &t.branch,
                        &t.status,
                        &t.priority,
                        &t.slug,
                        &t.project,
                    ],
                )
            })
            .collect();
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        out
    }

    /// The reviews of the selected project matching the filter, newest first (as the
    /// daemon sends them).
    pub fn visible_reviews(&self) -> Vec<&ReviewDto> {
        self.reviews
            .iter()
            .filter(|r| self.in_project(&r.project_id))
            .filter(|r| {
                let number = format!("#{}", r.number);
                matches(
                    &self.filter,
                    &[&r.title, &r.author, &r.state, &r.repo, &r.short_id, &number],
                )
            })
            .collect()
    }

    pub fn selected_task(&self) -> Option<&TaskDto> {
        match &self.sel {
            Some(Sel::Task(id)) => self.tasks.iter().find(|t| &t.id == id),
            _ => None,
        }
    }

    pub fn selected_review(&self) -> Option<&ReviewDto> {
        match &self.sel {
            Some(Sel::Review(id)) => self.reviews.iter().find(|r| &r.id == id),
            _ => None,
        }
    }

    /// Moves the selection by `delta` rows in the current tab's list, starting at the top.
    pub fn step(&mut self, delta: isize) {
        let ids: Vec<Sel> = match self.tab {
            Tab::Tasks => self
                .visible_tasks()
                .iter()
                .map(|t| Sel::Task(t.id.clone()))
                .collect(),
            Tab::Reviews => self
                .visible_reviews()
                .iter()
                .map(|r| Sel::Review(r.id.clone()))
                .collect(),
        };
        if ids.is_empty() {
            return;
        }
        let at = self
            .sel
            .as_ref()
            .and_then(|s| ids.iter().position(|i| i == s));
        let next = match at {
            None => 0,
            Some(i) => i.saturating_add_signed(delta).min(ids.len() - 1),
        };
        self.sel = Some(ids[next].clone());
    }

    pub fn push_event(&mut self, event: EventDto) {
        if self.log.len() == LOG_CAP {
            self.log.pop_front();
        }
        self.log.push_back(event);
    }

    /// Counts of visible tasks per status, in first-seen order: the header's summary.
    pub fn status_counts(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for t in self.visible_tasks() {
            match out.iter_mut().find(|(s, _)| *s == t.status) {
                Some((_, n)) => *n += 1,
                None => out.push((t.status.clone(), 1)),
            }
        }
        out
    }
}

/// Whether every whitespace-separated word of `filter` occurs (case ignored) in one of
/// `fields`.
pub fn matches(filter: &str, fields: &[&str]) -> bool {
    filter.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        fields.iter().any(|f| f.to_lowercase().contains(&word))
    })
}

/// What a review can do next, from its state.
pub fn can_post(state: &str) -> bool {
    state == "drafted"
}

pub fn can_cancel(state: &str) -> bool {
    matches!(state, "queued" | "running" | "drafted")
}

/// Whether an event can change what the window lists, so a refetch is worth it.
pub fn refreshes(kind: &str) -> bool {
    ["task", "project", "pr", "review"]
        .iter()
        .any(|p| kind.starts_with(p))
}

/// `2026-12-13T07:47:36.772872015Z` → `07:47:36`; anything else as it is.
pub fn clock(at: &str) -> &str {
    at.split_once('T')
        .and_then(|(_, t)| t.get(..8))
        .unwrap_or(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str) -> ProjectDto {
        ProjectDto {
            id: id.into(),
            name: id.into(),
            root: String::new(),
            repo: String::new(),
            default_branch: "main".into(),
            registered_at: String::new(),
        }
    }

    fn task(project: &str, status: &str, updated: &str) -> TaskDto {
        TaskDto {
            id: updated.into(),
            project: project.into(),
            project_id: project.into(),
            repo: String::new(),
            name: String::new(),
            slug: String::new(),
            kind: "dev".into(),
            owner: None,
            branch: String::new(),
            base: String::new(),
            worktree: String::new(),
            owned_paths: Vec::new(),
            status: status.into(),
            pr_number: None,
            issue: None,
            priority: "normal".into(),
            created_at: String::new(),
            updated_at: updated.into(),
        }
    }

    fn event(seq: u64) -> EventDto {
        EventDto {
            seq,
            at: String::new(),
            kind: "task.created".into(),
            project: None,
            payload: serde_json::Value::Null,
        }
    }

    #[test]
    fn selection_follows_the_project_across_a_reload() {
        let mut s = State::new(String::new());
        s.set_projects(vec![project("a"), project("b")]);
        s.selected = Some(1);
        s.set_projects(vec![project("z"), project("a"), project("b")]);
        assert_eq!(s.selected_project().unwrap().id, "b");
        s.set_projects(vec![project("a")]);
        assert_eq!(s.selected, None);
    }

    #[test]
    fn tasks_filter_by_project_newest_first_and_count_by_status() {
        let mut s = State::new(String::new());
        s.set_projects(vec![project("a"), project("b")]);
        s.tasks = vec![
            task("a", "planned", "1"),
            task("b", "done", "2"),
            task("a", "planned", "3"),
        ];
        assert_eq!(s.visible_tasks().len(), 3);
        s.selected = Some(0);
        let ids: Vec<_> = s.visible_tasks().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["3", "1"]);
        assert_eq!(s.status_counts(), [("planned".to_string(), 2)]);
    }

    #[test]
    fn the_log_keeps_the_newest_events() {
        let mut s = State::new(String::new());
        for seq in 0..(LOG_CAP as u64 + 3) {
            s.push_event(event(seq));
        }
        assert_eq!(s.log.len(), LOG_CAP);
        assert_eq!(s.log.front().unwrap().seq, 3);
    }

    #[test]
    fn the_filter_needs_every_word_somewhere() {
        assert!(matches("", &["x"]));
        assert!(matches("GPU front", &["GPUI frontend", "vett/gpui"]));
        assert!(matches("gpui planned", &["GPUI frontend", "planned"]));
        assert!(!matches("gpui done", &["GPUI frontend", "planned"]));
    }

    #[test]
    fn step_moves_within_the_visible_rows() {
        let mut s = State::new(String::new());
        s.tasks = vec![
            task("a", "planned", "1"),
            task("a", "done", "2"),
            task("a", "x", "3"),
        ];
        s.step(1);
        assert_eq!(s.sel, Some(Sel::Task("3".into())));
        s.step(5);
        assert_eq!(s.sel, Some(Sel::Task("1".into())));
        s.step(-1);
        assert_eq!(s.sel, Some(Sel::Task("2".into())));
        s.filter = "planned".into();
        s.step(1);
        assert_eq!(s.sel, Some(Sel::Task("1".into())));
        s.tasks.clear();
        s.step(1);
        assert_eq!(s.selected_task(), None);
    }

    #[test]
    fn review_actions_follow_the_state() {
        assert!(can_post("drafted"));
        assert!(!can_post("posted"));
        assert!(can_cancel("running"));
        assert!(!can_cancel("failed"));
    }

    #[test]
    fn clock_and_refresh_kinds() {
        assert_eq!(clock("2026-12-13T07:47:36.77Z"), "07:47:36");
        assert_eq!(clock("garbage"), "garbage");
        assert!(refreshes("task.created"));
        assert!(!refreshes("build.started"));
    }
}
