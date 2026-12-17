//! Declarative Flutter-style UI & flow script runner (`--script`).

use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_api::flow::{DeepLink, ScriptReport, ScriptSpec, ScriptStep, StepOutcome};
use vett_api::trace::{TraceKind, TraceSource};
use vett_client::flow::load_tab_spec;

use crate::app::{App, ViewId, step};
use crate::capture::{captures_dir_or_default, render_screen_text, write_bundle};
use crate::effect::Effect;
use crate::msg::{Msg, Resource};
use crate::tabs::{current_view_count, from_view, to_view};
use crate::views;

#[derive(Debug)]
pub enum ScriptTick {
    Continue(Vec<Effect>),
    Wait,
    Finished(ScriptReport),
}

#[derive(Debug)]
pub struct ScriptRunner {
    spec: ScriptSpec,
    cursor: usize,
    waiting_since: Option<Instant>,
    outcomes: Vec<StepOutcome>,
    /// When the first tick ran; the global `timeout_ms` deadline counts from here.
    started: Option<Instant>,
    /// `app.script_error_count` when the previous step began: `AssertNoErrors` only looks at
    /// errors recorded since then.
    prev_step_errors: u64,
    /// Set after a step that may have started work (keys, navigation, effects). The next step
    /// waits for one runner tick (the runtime processes a message in between) and for every
    /// in-flight fetch to settle, so assertions never race the data they check.
    settle: SettleState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettleState {
    Idle,
    /// Must wait at least one tick.
    Pending,
    /// One tick passed; now only in-flight fetches hold the script back.
    TickedOnce,
}

impl ScriptRunner {
    #[must_use]
    pub fn new(spec: ScriptSpec) -> Self {
        Self {
            spec,
            cursor: 0,
            waiting_since: None,
            outcomes: Vec::new(),
            started: None,
            prev_step_errors: 0,
            settle: SettleState::Idle,
        }
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes =
            std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let spec: ScriptSpec = serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid script JSON {}: {e}", path.display()))?;
        Ok(Self::new(spec))
    }

    /// Advances the script by one step (or finishes when all steps pass or one fails).
    pub fn tick(
        &mut self,
        app: &mut App,
        surface: &str,
        captures_dir: Option<&Path>,
    ) -> ScriptTick {
        if self.started.is_none() {
            self.prev_step_errors = app.script_error_count;
        }
        let started = *self.started.get_or_insert_with(Instant::now);
        let Some(step_def) = self.spec.steps.get(self.cursor).cloned() else {
            return ScriptTick::Finished(ScriptReport {
                name: self.spec.name.clone(),
                passed: true,
                outcomes: self.outcomes.clone(),
                failure_bundle: None,
            });
        };

        let label = format!("{step_def:?}")
            .split([' ', '{', '('])
            .next()
            .unwrap_or("Step")
            .to_string();

        let budget = Duration::from_millis(self.spec.timeout_ms);
        if started.elapsed() >= budget {
            let msg = format!("script timed out after {}ms", self.spec.timeout_ms);
            return self.fail(app, &label, &msg, surface, captures_dir);
        }

        match self.settle {
            SettleState::Pending => {
                self.settle = SettleState::TickedOnce;
                return ScriptTick::Wait;
            }
            SettleState::TickedOnce => {
                if Resource::ALL.iter().any(|r| app.refresh.is_inflight(*r)) {
                    return ScriptTick::Wait;
                }
                self.settle = SettleState::Idle;
            }
            SettleState::Idle => {}
        }

        if let ScriptStep::WaitLoaded {
            ref resource,
            timeout_ms,
        } = step_def
        {
            if let Some(bad) = resource.as_deref().filter(|r| !KNOWN_RESOURCES.contains(r)) {
                let msg = format!(
                    "unknown resource `{bad}` (expected one of: {})",
                    KNOWN_RESOURCES.join(", ")
                );
                return self.fail(app, &label, &msg, surface, captures_dir);
            }
            if is_loaded(app, resource.as_deref()) {
                self.waiting_since = None;
                self.record(app, &label, true, None);
                self.cursor += 1;
                return ScriptTick::Continue(Vec::new());
            }
            let started = *self.waiting_since.get_or_insert_with(Instant::now);
            if started.elapsed() < Duration::from_millis(timeout_ms) {
                return ScriptTick::Wait;
            }
            let msg = format!("timed out after {timeout_ms}ms waiting for data");
            return self.fail(app, &label, &msg, surface, captures_dir);
        }

        let errors_before_prev = self.prev_step_errors;
        self.prev_step_errors = app.script_error_count;
        match execute_step(app, &step_def, surface, captures_dir, errors_before_prev) {
            Ok((detail, effects)) => {
                if !effects.is_empty() || is_disturbing(&step_def) {
                    self.settle = SettleState::Pending;
                }
                self.record(app, &label, true, detail);
                self.cursor += 1;
                ScriptTick::Continue(effects)
            }
            Err(err) => self.fail(app, &label, &err, surface, captures_dir),
        }
    }

    fn record(&mut self, app: &App, label: &str, ok: bool, detail: Option<String>) {
        let index = self.cursor;
        if let Some(tap) = &app.trace {
            tap.record(
                TraceSource::Script,
                TraceKind::ScriptStep {
                    index,
                    step: label.to_string(),
                    ok,
                    detail: detail.clone(),
                },
            );
        }
        self.outcomes.push(StepOutcome {
            index,
            step: label.to_string(),
            ok,
            detail,
        });
    }

    fn fail(
        &mut self,
        app: &App,
        label: &str,
        err: &str,
        surface: &str,
        captures_dir: Option<&Path>,
    ) -> ScriptTick {
        self.record(app, label, false, Some(err.to_string()));
        let bundle = captures_dir.and_then(|dir| {
            write_bundle(
                app,
                surface,
                Some(format!(
                    "script step {} ({label}) failed: {err}",
                    self.cursor
                )),
                dir,
                None,
                None,
                None,
            )
            .ok()
            .map(|p| p.display().to_string())
        });
        ScriptTick::Finished(ScriptReport {
            name: self.spec.name.clone(),
            passed: false,
            outcomes: self.outcomes.clone(),
            failure_bundle: bundle,
        })
    }
}

/// Steps that may start fetches or change the screen asynchronously.
const fn is_disturbing(step_def: &ScriptStep) -> bool {
    matches!(
        step_def,
        ScriptStep::OpenTab { .. }
            | ScriptStep::OpenView { .. }
            | ScriptStep::OpenDeepLink { .. }
            | ScriptStep::SetQuery { .. }
            | ScriptStep::FocusProjects { .. }
            | ScriptStep::PressKey { .. }
    )
}

pub(crate) fn execute_step(
    app: &mut App,
    step_def: &ScriptStep,
    surface: &str,
    captures_dir: Option<&Path>,
    errors_before_prev: u64,
) -> Result<(Option<String>, Vec<Effect>), String> {
    match step_def {
        ScriptStep::OpenTab { target } => {
            if app.select_tab_id(target) {
                Ok((Some(target.clone()), Vec::new()))
            } else {
                Err(format!("tab '{target}' not found"))
            }
        }
        ScriptStep::OpenView { view } => {
            app.select_builtin_view(to_view(*view));
            Ok((Some(view.as_str().to_string()), Vec::new()))
        }
        ScriptStep::OpenDeepLink { uri } => {
            let link = DeepLink::parse(uri)?;
            apply_deep_link(app, &link)?;
            Ok((Some(uri.clone()), Vec::new()))
        }
        ScriptStep::SetQuery { query } => {
            app.apply_query_text(query);
            Ok((Some(query.clone()), Vec::new()))
        }
        ScriptStep::FocusProjects { projects } => {
            app.focused_projects.clone_from(projects);
            Ok((Some(projects.join(",")), Vec::new()))
        }
        ScriptStep::SelectRow { index } => {
            let count = current_view_count(app);
            if *index >= count {
                return Err(format!("row {index} out of bounds (count={count})"));
            }
            views::select(app, primary_pane(app.view), *index);
            Ok((Some(format!("index={index}")), Vec::new()))
        }
        ScriptStep::PressKey { key } => {
            let ev = parse_key(key)?;
            let (effects, _) = step(app, Msg::Key(ev));
            Ok((Some(key.clone()), effects))
        }
        ScriptStep::WaitLoaded { .. } => Ok((None, Vec::new())),
        ScriptStep::CaptureTrace { note, out } => {
            let dir = captures_dir.map_or_else(|| captures_dir_or_default(app), Path::to_path_buf);
            let exact = out.as_deref().map(Path::new);
            let path = write_bundle(app, surface, note.clone(), &dir, exact, None, None)
                .map_err(|e| format!("failed to write capture bundle: {e}"))?;
            Ok((Some(path.display().to_string()), Vec::new()))
        }
        ScriptStep::AssertView { .. }
        | ScriptStep::AssertTab { .. }
        | ScriptStep::AssertCount { .. }
        | ScriptStep::AssertText { .. }
        | ScriptStep::AssertNoErrors => {
            execute_assert(app, step_def, errors_before_prev).map(|d| (d, Vec::new()))
        }
    }
}

fn execute_assert(
    app: &App,
    step_def: &ScriptStep,
    errors_before_prev: u64,
) -> Result<Option<String>, String> {
    match step_def {
        ScriptStep::AssertView { view } => {
            let actual = from_view(app.view);
            if actual == *view {
                Ok(None)
            } else {
                Err(format!(
                    "expected view '{}', got '{}'",
                    view.as_str(),
                    actual.as_str()
                ))
            }
        }
        ScriptStep::AssertTab { target } => {
            let actual = app
                .active_tab
                .clone()
                .unwrap_or_else(|| from_view(app.view).as_str().to_string());
            if actual == *target {
                Ok(None)
            } else {
                Err(format!("expected tab '{target}', got '{actual}'"))
            }
        }
        ScriptStep::AssertCount { min, max, exact } => {
            let count = current_view_count(app);
            if let Some(e) = exact
                && count != *e
            {
                return Err(format!("expected exact row count {e}, got {count}"));
            }
            if let Some(m) = min
                && count < *m
            {
                return Err(format!("expected at least {m} rows, got {count}"));
            }
            if let Some(m) = max
                && count > *m
            {
                return Err(format!("expected at most {m} rows, got {count}"));
            }
            Ok(Some(format!("count={count}")))
        }
        ScriptStep::AssertText { contains } => {
            let screen = render_screen_text(app, 120, 38);
            if screen.contains(contains) {
                Ok(None)
            } else {
                Err(format!("screen text did not contain '{contains}'"))
            }
        }
        ScriptStep::AssertNoErrors => {
            // Only errors recorded since the previous step began count.
            if app.script_error_count > errors_before_prev
                && let Some(err) = app.script_errors.back()
            {
                Err(format!("error recorded: {err}"))
            } else {
                Ok(None)
            }
        }
        ScriptStep::OpenTab { .. }
        | ScriptStep::OpenView { .. }
        | ScriptStep::OpenDeepLink { .. }
        | ScriptStep::SetQuery { .. }
        | ScriptStep::FocusProjects { .. }
        | ScriptStep::SelectRow { .. }
        | ScriptStep::PressKey { .. }
        | ScriptStep::WaitLoaded { .. }
        | ScriptStep::CaptureTrace { .. } => {
            Err("internal: non-assert step routed to execute_assert".to_string())
        }
    }
}

/// Applies a [`DeepLink`] to `app`, loading any referenced flow file.
pub fn apply_deep_link(app: &mut App, link: &DeepLink) -> Result<(), String> {
    match link {
        DeepLink::Tab { id } => {
            if app.select_tab_id(id) {
                Ok(())
            } else {
                Err(format!("custom or built-in tab '{id}' not found"))
            }
        }
        DeepLink::View {
            view,
            query,
            projects,
        } => {
            if !projects.is_empty() {
                app.focused_projects.clone_from(projects);
            }
            app.select_builtin_view(to_view(*view));
            if let Some(q) = query {
                app.apply_query_text(q);
            }
            Ok(())
        }
        DeepLink::FlowFile { path } => {
            let spec = load_tab_spec(Path::new(path))?;
            app.open_transient_tab(spec);
            Ok(())
        }
        DeepLink::FlowSpec { spec } => {
            spec.validate()?;
            app.open_transient_tab((**spec).clone());
            Ok(())
        }
        DeepLink::Workflow { config } => {
            config.validate()?;
            app.tab_config = (**config).clone();
            app.normalize_active_tab();
            if let Some(first) = app.tab_config.tabs.first().map(|t| t.id.clone()) {
                app.select_tab_id(&first);
            }
            Ok(())
        }
        DeepLink::Pr { repo, number } => {
            app.select_builtin_view(ViewId::Prs);
            app.apply_query_text(&format!("repo:{repo} #{number}"));
            Ok(())
        }
        DeepLink::Worktree { path } => {
            app.select_builtin_view(ViewId::Worktrees);
            app.apply_query_text(path);
            Ok(())
        }
    }
}

pub(crate) fn primary_pane(view: ViewId) -> crate::widgets::PaneId {
    use crate::widgets::PaneId;
    match view {
        ViewId::Dashboard => PaneId::Projects,
        ViewId::Reviews => PaneId::Runs,
        ViewId::Prs => PaneId::Prs,
        ViewId::Builds => PaneId::Builds,
        ViewId::Tasks => PaneId::Tasks,
        ViewId::Milestones => PaneId::Milestones,
        ViewId::Worktrees => PaneId::Worktrees,
        ViewId::Settings => PaneId::SettingsRows,
        ViewId::Graph => PaneId::Graph,
    }
}

/// Names `WaitLoaded.resource` accepts (omitted: everything the current view shows).
const KNOWN_RESOURCES: &[&str] = &[
    "projects",
    "prs",
    "reviews",
    "worktrees",
    "worktree_states",
    "tasks",
    "builds",
    "milestones",
    "graph",
];

fn is_loaded(app: &App, resource: Option<&str>) -> bool {
    match resource {
        Some("projects") => app.data.projects.is_some(),
        Some("prs") => app.data.my_prs.is_some(),
        Some("reviews") => app.data.reviews.is_some(),
        Some("worktrees") => app.data.worktrees.is_some(),
        Some("worktree_states") => {
            app.data.worktrees.is_some() && app.data.worktree_pending.is_empty()
        }
        Some("tasks") => app.data.tasks.is_some(),
        Some("builds") => app.data.builds.is_some(),
        Some("milestones") => app.data.milestones.is_some(),
        Some("graph") => app.data.issue_graph.is_some(),
        _ => views::shown(app.view)
            .iter()
            .filter(|r| !matches!(r, Resource::WorktreeSizes | Resource::WorktreeStates))
            .all(|r| resource_present(app, *r)),
    }
}

fn resource_present(app: &App, r: Resource) -> bool {
    match r {
        Resource::Status => app.data.status.is_some(),
        Resource::Projects => app.data.projects.is_some(),
        Resource::Builds => app.data.builds.is_some(),
        Resource::Reviews => app.data.reviews.is_some(),
        Resource::Tasks => app.data.tasks.is_some(),
        Resource::MyPrs => app.data.my_prs.is_some(),
        Resource::ReviewRequests => app.data.review_requests.is_some(),
        Resource::Milestones => app.data.milestones.is_some(),
        Resource::Costs => app.data.costs.is_some(),
        Resource::Worktrees | Resource::WorktreeStates => app.data.worktrees.is_some(),
        Resource::WorktreeSizes => app.data.worktree_sizes.is_some(),
        Resource::IssueGraph => app.data.issue_graph.is_some(),
    }
}

/// Parses a human key string like `"enter"`, `"esc"`, `"ctrl+c"`, `"j"`, `"shift+tab"`.
pub fn parse_key(raw: &str) -> Result<KeyEvent, String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let mut mods = KeyModifiers::NONE;
    let mut parts: Vec<&str> = lower.split('+').collect();
    let key_part = parts.pop().ok_or_else(|| "empty key".to_string())?;
    for m in parts {
        match m {
            "ctrl" | "control" => mods |= KeyModifiers::CONTROL,
            "alt" | "opt" => mods |= KeyModifiers::ALT,
            "shift" => mods |= KeyModifiers::SHIFT,
            other => return Err(format!("unknown key modifier '{other}'")),
        }
    }
    let code = match key_part {
        "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "tab" => {
            if mods.contains(KeyModifiers::SHIFT) {
                KeyCode::BackTab
            } else {
                KeyCode::Tab
            }
        }
        "backtab" => KeyCode::BackTab,
        "space" => KeyCode::Char(' '),
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "backspace" => KeyCode::Backspace,
        "delete" | "del" => KeyCode::Delete,
        _ => {
            // Preserve case of the final character if a single char (e.g. 'F', 'B', 'P').
            let orig_last = trimmed.rsplit('+').next().unwrap_or(key_part);
            let mut chars = orig_last.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => KeyCode::Char(c),
                _ => return Err(format!("unknown key '{raw}'")),
            }
        }
    };
    Ok(KeyEvent::new(code, mods))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vett_api::flow::{TabBaseView, TabSpec};

    #[test]
    fn script_can_open_custom_tab_and_assert() {
        let mut app = crate::testutil::app();
        app.tab_config
            .upsert(TabSpec {
                id: "my-prs".into(),
                title: "My PRs".into(),
                position: Some(1),
                base_view: TabBaseView::Prs,
                projects: Vec::new(),
                query: String::new(),
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            })
            .unwrap();
        let spec = ScriptSpec {
            version: 1,
            name: Some("open-tab".into()),
            timeout_ms: 5_000,
            steps: vec![
                ScriptStep::OpenTab {
                    target: "my-prs".into(),
                },
                ScriptStep::AssertTab {
                    target: "my-prs".into(),
                },
                ScriptStep::AssertView {
                    view: TabBaseView::Prs,
                },
                ScriptStep::AssertNoErrors,
            ],
        };
        let mut runner = ScriptRunner::new(spec);
        loop {
            match runner.tick(&mut app, "test", None) {
                ScriptTick::Continue(_) => {}
                ScriptTick::Wait => settle_fetches(&mut app),
                ScriptTick::Finished(rep) => {
                    assert!(rep.passed, "{rep:?}");
                    break;
                }
            }
        }
    }

    /// Stands in for the runtime: the fetches the script waited on complete.
    fn settle_fetches(app: &mut App) {
        for r in Resource::ALL {
            app.refresh.done(r);
        }
    }

    fn run(app: &mut App, steps: Vec<ScriptStep>, timeout_ms: u64) -> ScriptReport {
        let mut runner = ScriptRunner::new(ScriptSpec {
            version: 1,
            name: None,
            timeout_ms,
            steps,
        });
        for _ in 0..1_000 {
            match runner.tick(app, "test", None) {
                ScriptTick::Finished(rep) => return rep,
                ScriptTick::Wait => settle_fetches(app),
                ScriptTick::Continue(_) => {}
            }
        }
        panic!("script did not finish");
    }

    #[test]
    fn wait_loaded_rejects_unknown_resource() {
        let mut app = crate::testutil::app();
        let rep = run(
            &mut app,
            vec![ScriptStep::WaitLoaded {
                resource: Some("prz".into()),
                timeout_ms: 10,
            }],
            5_000,
        );
        assert!(!rep.passed);
        let detail = rep.outcomes.last().unwrap().detail.clone().unwrap();
        assert!(detail.contains("unknown resource `prz`"), "{detail}");
        assert!(detail.contains("worktree_states"), "{detail}");
    }

    #[test]
    fn assert_no_errors_only_sees_errors_since_the_previous_step() {
        let mut app = crate::testutil::app();
        app.error("old failure");
        let rep = run(
            &mut app,
            vec![
                ScriptStep::OpenView {
                    view: TabBaseView::Prs,
                },
                ScriptStep::AssertView {
                    view: TabBaseView::Prs,
                },
                ScriptStep::AssertNoErrors,
            ],
            5_000,
        );
        assert!(rep.passed, "{rep:?}");

        let mut app = crate::testutil::app();
        let rep = run(
            &mut app,
            vec![
                ScriptStep::OpenView {
                    view: TabBaseView::Prs,
                },
                ScriptStep::AssertNoErrors,
            ],
            5_000,
        );
        assert!(rep.passed, "{rep:?}");
        app.error("new failure");
        let count = app.script_error_count;
        assert!(execute_assert(&app, &ScriptStep::AssertNoErrors, count - 1).is_err());
        assert!(execute_assert(&app, &ScriptStep::AssertNoErrors, count).is_ok());
    }

    #[test]
    fn script_fails_once_the_global_deadline_passes() {
        let mut app = crate::testutil::app();
        let rep = run(
            &mut app,
            vec![ScriptStep::WaitLoaded {
                resource: Some("graph".into()),
                timeout_ms: 60_000,
            }],
            0,
        );
        assert!(!rep.passed);
        let detail = rep.outcomes.last().unwrap().detail.clone().unwrap();
        assert!(detail.contains("script timed out"), "{detail}");
    }
}
