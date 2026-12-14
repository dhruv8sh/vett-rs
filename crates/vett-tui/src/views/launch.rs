//! The launch form (`l` on a task): a prompt with `@` file autocompletion, who runs it (a
//! profile or persona), its context files, permission mode and effort; then a confirmation (a
//! second, red one for bypass) and a Claude Code session in a new terminal window.
//!
//! The daemon resolves the session (`launch-plan`) when the form opens and again whenever the
//! Who or Context row changes; only the answer to the latest request applies. Launching waits
//! for it. If it failed, the form launches with its own values (no persona, the explicit
//! context), after the confirmation shows the error. A mode, effort or model the user changed
//! is never overwritten by a plan that arrives later.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};
use vett_api::{ContextItemDto, TaskDto};
use vett_launch::{EFFORTS, Mode, files, refs};

use crate::app::{App, Modal};
use crate::effect::{Effect, LaunchSpec};
use crate::widgets::ModalHit;
use crate::widgets::modal::{Button, button_rects, buttons_line, centered, option_rects};
use crate::widgets::who::{self, PickerKey, Who};

/// Suggestions shown at once by the `@` popup.
const SUGGESTIONS: usize = 8;
/// Rows the multi-select file picker lists.
const PICKER_ROWS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Prompt,
    /// The profile or persona (`enter` picks; `m` model, `e` effort).
    Who,
    /// The context files (`a` adds, `d` removes).
    Files,
    Mode,
    Effort,
    Launcher,
    Workspace,
}

impl Field {
    const ALL: [Field; 7] = [
        Self::Prompt,
        Self::Who,
        Self::Files,
        Self::Mode,
        Self::Effort,
        Self::Launcher,
        Self::Workspace,
    ];

    fn step(self, by: isize, has_workspace: bool) -> Self {
        let mut cur = self;
        for _ in 0..Self::ALL.len() {
            let i = Self::ALL.iter().position(|f| *f == cur).unwrap_or(0);
            let n = Self::ALL.len().cast_signed();
            cur = Self::ALL[(i.cast_signed() + by).rem_euclid(n).cast_unsigned()];
            if has_workspace || cur != Self::Workspace {
                return cur;
            }
        }
        cur
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    Edit,
    /// "Launch?" shown over the form.
    Confirm,
    /// Bypass: the user must type `yes`.
    Bypass {
        typed: String,
    },
}

/// The daemon's resolution of the session (`launch-plan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Request `LaunchForm::plan_seq` is in flight: launching waits.
    Pending,
    Ready {
        profile: Option<String>,
    },
    /// The last request failed: the form's own values are launched, and the error is shown.
    Failed(String),
}

/// Fields the user changed: a plan arriving later leaves them alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Touched {
    pub mode: bool,
    pub effort: bool,
    pub model: bool,
    pub launcher: bool,
    pub open_at_root: bool,
}

/// `ctrl-f`: check several of the worktree's files at once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilePicker {
    pub query: String,
    pub cursor: usize,
    pub checked: Vec<String>,
}

impl FilePicker {
    /// The matches of the query among `entries`.
    pub fn rows<'a>(&self, entries: Option<&'a Vec<String>>) -> Vec<&'a str> {
        match entries {
            Some(entries) => files::filter(entries, &self.query, PICKER_ROWS),
            None => Vec::new(),
        }
    }

    /// A key in the picker: `(done, chosen)`. `done` on `enter` (with the paths chosen: the
    /// checked ones, else the highlighted one) and on `esc` (none); the caller closes it.
    pub fn key(&mut self, rows: &[String], key: KeyEvent) -> (bool, Vec<String>) {
        match key.code {
            KeyCode::Esc => return (true, Vec::new()),
            KeyCode::Enter => {
                let mut chosen = self.checked.clone();
                if chosen.is_empty()
                    && let Some(row) = rows.get(self.cursor)
                {
                    chosen.push(row.clone());
                }
                return (true, chosen);
            }
            KeyCode::Down if !rows.is_empty() => {
                self.cursor = (self.cursor + 1).min(rows.len() - 1);
            }
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Char(' ') => {
                if let Some(row) = rows.get(self.cursor) {
                    toggle(&mut self.checked, row);
                }
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.cursor = 0;
            }
            KeyCode::Char(c) if plain(key) => {
                self.query.push(c);
                self.cursor = 0;
            }
            _ => {}
        }
        (false, Vec::new())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct LaunchForm {
    pub task_id: String,
    pub slug: String,
    pub project: String,
    pub project_id: String,
    pub project_root: Option<String>,
    pub worktree: String,
    pub prompt: String,
    /// `None`: claude's default.
    pub model: Option<String>,
    /// `m` on the Who row: the model being typed.
    pub model_edit: Option<String>,
    /// The persona's text (from `launch-plan`).
    pub persona: Option<String>,
    /// The project's launch profile and `context.launch` files were filled in (once, when
    /// its settings are known, or by a plan).
    pub prefilled: bool,
    /// The Who row (and the explicit context of the Context row).
    pub who: Who,
    /// The session's context files as resolved (profile, settings and explicit ones).
    pub context: Vec<String>,
    /// Files attached in the form (the picker), relative to the worktree; not sent to the
    /// daemon, which reads context from the project's clone.
    pub files: Vec<String>,
    /// Over the Context row: `context`, then the attached `files` not among them.
    pub file_cursor: usize,
    pub mode: Mode,
    /// `None`: agent's default.
    pub effort: Option<&'static str>,
    /// Selected launcher id (`claude`, `codex`, `vscode-claude`, `vscode-codex`, ...).
    pub launcher: String,
    /// When `true` and using a VS Code launcher, opens VS Code at `project_root` instead of
    /// `worktree` and directs the agent prompt to `worktree`.
    pub open_at_root: bool,
    /// Project/global setting `agent.launch.vscode_at_root`, applied when switching to `vscode-*`.
    pub default_vscode_at_root: bool,
    pub touched: Touched,
    pub plan: Plan,
    /// The number of the latest `launch-plan` request.
    pub plan_seq: u64,
    pub focus: Field,
    /// The worktree's files; `None` until listed.
    pub entries: Option<Vec<String>>,
    /// The highlighted `@` suggestion.
    pub ac_cursor: usize,
    /// `esc` closed the popup for the mention being typed.
    pub ac_dismissed: bool,
    pub picker: Option<FilePicker>,
    pub stage: Stage,
}

impl LaunchForm {
    pub fn new(task: &TaskDto) -> Self {
        Self {
            task_id: task.id.clone(),
            slug: task.slug.clone(),
            project: task.project.clone(),
            project_id: task.project_id.clone(),
            project_root: None,
            worktree: task.worktree.clone(),
            prompt: String::new(),
            model: None,
            model_edit: None,
            persona: None,
            prefilled: false,
            who: Who::new(&task.project_id),
            context: Vec::new(),
            files: Vec::new(),
            file_cursor: 0,
            mode: Mode::Default,
            effort: None,
            launcher: "claude".to_string(),
            open_at_root: false,
            default_vscode_at_root: false,
            touched: Touched::default(),
            plan: Plan::Pending,
            plan_seq: 0,
            focus: Field::Prompt,
            entries: None,
            ac_cursor: 0,
            ac_dismissed: false,
            picker: None,
            stage: Stage::Edit,
        }
    }

    /// Asks the daemon to resolve the session again; earlier answers are then ignored.
    fn request_plan(&mut self) -> Effect {
        self.plan_seq += 1;
        self.plan = Plan::Pending;
        Effect::LaunchPlan {
            task_id: self.task_id.clone(),
            project: self.project.clone(),
            mentions: refs::extract(&self.prompt),
            seq: self.plan_seq,
            selection: self.who.selection.clone(),
        }
    }

    /// The resolved context, each with where it comes from (`flag`: named in this form;
    /// `default`: a profile's or the settings').
    pub fn context_items(&self) -> Vec<ContextItemDto> {
        self.context
            .iter()
            .map(|path| ContextItemDto {
                path: path.clone(),
                origin: if self.who.selection.context.contains(path) {
                    "flag".to_string()
                } else {
                    "default".to_string()
                },
            })
            .collect()
    }

    /// The Context row: the resolved items, then the attached files.
    pub fn rows(&self) -> Vec<ContextItemDto> {
        let mut rows = self.context_items();
        for f in &self.files {
            if !self.context.contains(f) {
                rows.push(ContextItemDto {
                    path: f.clone(),
                    origin: "attached".to_string(),
                });
            }
        }
        rows
    }

    /// The `@` suggestions for the mention being typed at the end of the prompt, if the
    /// popup is open.
    pub fn suggestions(&self) -> Vec<&str> {
        if self.focus != Field::Prompt
            || self.stage != Stage::Edit
            || self.picker.is_some()
            || self.ac_dismissed
        {
            return Vec::new();
        }
        match (files::typing_mention(&self.prompt), &self.entries) {
            (Some(query), Some(entries)) => files::filter(entries, query, SUGGESTIONS),
            _ => Vec::new(),
        }
    }

    /// Replaces the mention being typed with suggestion `index`. A file is followed by a
    /// space (done); a directory is not, so typing goes on inside it.
    pub fn complete(&mut self, index: usize) {
        let Some(path) = self.suggestions().get(index).map(|s| (*s).to_string()) else {
            return;
        };
        let Some(query) = files::typing_mention(&self.prompt) else {
            return;
        };
        let cut = self.prompt.len() - query.len() - 1;
        self.prompt.truncate(cut);
        self.prompt.push_str(&refs::mention(&path));
        if !path.ends_with('/') {
            self.prompt.push(' ');
        }
        self.ac_cursor = 0;
    }

    /// The matches of the file picker's query.
    pub fn picker_rows(&self) -> Vec<&str> {
        match &self.picker {
            Some(p) => p.rows(self.entries.as_ref()),
            None => Vec::new(),
        }
    }

    fn attach(&mut self, path: String) {
        if !self.files.contains(&path) {
            self.files.push(path);
        }
    }

    fn type_char(&mut self, c: char) {
        self.prompt.push(c);
        self.ac_dismissed = false;
        self.ac_cursor = 0;
    }

    fn cycle_mode(&mut self, by: isize) {
        let all = Mode::ALL;
        let i = all.iter().position(|m| *m == self.mode).unwrap_or(0);
        let n = all.len().cast_signed();
        self.mode = all[(i.cast_signed() + by).rem_euclid(n).cast_unsigned()];
        self.touched.mode = true;
    }

    fn cycle_effort(&mut self, by: isize) {
        let mut all: Vec<Option<&'static str>> = vec![None];
        all.extend(EFFORTS.map(Some));
        let i = all.iter().position(|e| *e == self.effort).unwrap_or(0);
        let n = all.len().cast_signed();
        self.effort = all[(i.cast_signed() + by).rem_euclid(n).cast_unsigned()];
        self.touched.effort = true;
    }

    fn is_vscode(&self) -> bool {
        self.launcher.starts_with("vscode")
    }

    fn cycle_launcher(&mut self, by: isize) {
        let reg = vett_launch::launchers::default_registry();
        let ids: Vec<String> = reg.list().iter().map(|l| l.id().to_string()).collect();
        if ids.is_empty() {
            return;
        }
        let i = ids.iter().position(|id| *id == self.launcher).unwrap_or(0);
        let n = ids.len().cast_signed();
        self.launcher
            .clone_from(&ids[(i.cast_signed() + by).rem_euclid(n).cast_unsigned()]);
        self.touched.launcher = true;
        if !self.touched.open_at_root {
            self.open_at_root = self.is_vscode() && self.default_vscode_at_root;
        }
    }

    fn toggle_workspace(&mut self) {
        self.open_at_root = !self.open_at_root;
        self.touched.open_at_root = true;
    }

    fn spec(&self) -> LaunchSpec {
        let mut files = self.context.clone();
        for f in &self.files {
            if !files.contains(f) {
                files.push(f.clone());
            }
        }
        let workspace = (self.is_vscode() && self.open_at_root)
            .then(|| self.project_root.clone())
            .flatten();
        LaunchSpec {
            task_id: self.task_id.clone(),
            slug: self.slug.clone(),
            project: self.project.clone(),
            worktree: self.worktree.clone(),
            workspace,
            launcher: self.launcher.clone(),
            prompt: self.prompt.trim_end().to_string(),
            files,
            mode: self.mode,
            effort: self.effort.map(str::to_string),
            model: self.model.clone(),
            persona: self.persona.clone(),
        }
    }

    /// Fills in what the daemon resolved for the task: the profile, the project's settings,
    /// the persona and the context. Fields the user changed stay as they are; a
    /// `bypassPermissions` mode from a profile still goes through the confirmations.
    fn apply(&mut self, plan: vett_api::TaskLaunchPlanDto) {
        if !self.touched.mode
            && let Some(mode) = Mode::parse(&plan.mode)
        {
            self.mode = mode;
        }
        if !self.touched.effort {
            self.effort = EFFORTS
                .iter()
                .copied()
                .find(|e| Some(*e) == plan.effort.as_deref());
        }
        if !self.touched.model {
            self.model = plan.model;
        }
        self.persona = plan.persona;
        self.context = plan.context;
        if self.project_root.is_none() {
            self.project_root = plan.project_root;
        }
        // The task's issue starts an empty prompt; a prompt already there is left alone.
        if self.prompt.trim().is_empty()
            && let Some(issue) = plan.issue
        {
            self.prompt = issue;
        }
        self.file_cursor = self.file_cursor.min(self.rows().len().saturating_sub(1));
        self.prefilled = true;
        self.plan = Plan::Ready {
            profile: plan.profile,
        };
    }

    /// Fills in the project's launch profile (mode, effort, model) and its `context.launch`
    /// files until the plan arrives (which then replaces them); fields the user changed stay.
    fn prefill(&mut self, app: &App) {
        use super::settings::{setting, text};
        let project = Some(self.project_id.as_str());
        if !self.touched.mode
            && let Some(mode) =
                text(app, project, "agent.launch.permission_mode").and_then(|m| Mode::parse(&m))
        {
            self.mode = mode;
        }
        if !self.touched.effort {
            let effort = text(app, project, "agent.launch.effort");
            self.effort = EFFORTS
                .iter()
                .copied()
                .find(|e| Some(*e) == effort.as_deref());
        }
        if !self.touched.model {
            self.model = text(app, project, "agent.launch.model");
        }
        if !self.touched.launcher
            && let Some(launcher) = text(app, project, "agent.launch.launcher")
        {
            self.launcher = launcher;
        }
        self.default_vscode_at_root =
            super::settings::flag(app, project, "agent.launch.vscode_at_root", false);
        if !self.touched.open_at_root {
            self.open_at_root = self.is_vscode() && self.default_vscode_at_root;
        }
        self.context = setting(app, project, "context.launch")
            .map(vett_api::SettingDto::files)
            .unwrap_or_default();
        self.prefilled = true;
    }

    /// `d` on the Context row: an attached file is dropped; a resolved item is removed from
    /// the selection (see [`who::remove_context`]) and the session resolved again.
    fn remove_row(&mut self, app: &mut App) -> Vec<Effect> {
        let items = self.context_items();
        let index = self.file_cursor;
        let effects = if index < items.len() {
            if let Err(e) = who::remove_context(&mut self.who.selection, &items, index) {
                app.info(e);
                return Vec::new();
            }
            // Shown at once; the plan confirms it.
            self.context.remove(index);
            vec![self.request_plan()]
        } else {
            let path = self.rows().get(index).map(|r| r.path.clone());
            if let Some(path) = path {
                self.files.retain(|f| *f != path);
            }
            Vec::new()
        };
        self.file_cursor = self.file_cursor.min(self.rows().len().saturating_sub(1));
        effects
    }
}

/// Settings of `scope` (a project id, or `global`) arrived: fill in an open form of that
/// project that is not yet.
pub fn on_settings(app: &mut App, scope: &str) {
    let Some(Modal::Launch(mut form)) = app.modal.take() else {
        return;
    };
    if !form.prefilled && form.project_id == scope {
        form.prefill(app);
    }
    app.modal = Some(Modal::Launch(form));
}

/// The daemon's answer to plan request `seq` for the task's launch (profile, persona,
/// context): applied to the form still open on that task, if it is the latest request.
pub fn on_plan(
    app: &mut App,
    task_id: &str,
    seq: u64,
    result: Result<vett_api::TaskLaunchPlanDto, vett_api::ErrorBody>,
) {
    let Some(Modal::Launch(form)) = app.modal.as_mut() else {
        return;
    };
    if form.task_id != task_id || form.plan_seq != seq {
        return;
    }
    match result {
        Ok(plan) => form.apply(plan),
        Err(e) => {
            let error = crate::msg::describe(&e);
            // Launching then uses the form's own values: no persona, the explicit context.
            form.persona = None;
            form.context.clone_from(&form.who.selection.context);
            form.plan = Plan::Failed(error.clone());
            app.error(format!("cannot resolve the launch profile: {error}"));
        }
    }
}

/// The project's profiles and personas arrived.
pub fn on_catalog(
    app: &mut App,
    project: &str,
    result: &Result<vett_api::SelectionCatalogDto, vett_api::ErrorBody>,
) {
    if let Some(Modal::Launch(form)) = app.modal.as_mut() {
        form.who.on_catalog(project, result.clone());
    }
}

/// `l`: the launch form for `task`, and the listing of its worktree's files.
pub fn open(app: &mut App, task: &TaskDto) -> Vec<Effect> {
    open_with_prompt(app, task, String::new())
}

/// [`open`] with the prompt prefilled (still editable).
pub fn open_with_prompt(app: &mut App, task: &TaskDto, prompt: String) -> Vec<Effect> {
    if task.status == "abandoned" {
        app.error(format!("{} is abandoned", task.slug));
        return Vec::new();
    }
    let mut form = LaunchForm::new(task);
    form.prompt = prompt;
    form.project_root = app
        .data
        .projects
        .as_deref()
        .and_then(|ps| ps.iter().find(|p| p.id == task.project_id))
        .map(|p| p.root.clone());
    let worktree = form.worktree.clone();
    let mut effects = vec![
        Effect::ListFiles { worktree },
        form.request_plan(),
        Effect::FetchSelection {
            project: form.project_id.clone(),
        },
    ];
    if app.settings.cache.contains_key(&task.project_id) {
        form.prefill(app);
    } else {
        effects.extend(super::settings::ensure(app, Some(&task.project_id)));
    }
    app.modal = Some(Modal::Launch(Box::new(form)));
    effects
}

/// The open launch form is for a worktree seeded from a pull request's head (possibly a
/// fork): its `CLAUDE.md`, `AGENTS.md` and tool config are unreviewed, so the form starts
/// in `default` mode whatever the project's profile says, and says why.
pub fn start_untrusted(app: &mut App) {
    if let Some(Modal::Launch(form)) = &mut app.modal {
        form.mode = Mode::Default;
        form.touched.mode = true;
    } else {
        return;
    }
    {
        app.info(
            "this worktree holds the PR's unreviewed code (agent config included): launching in default mode",
        );
    }
}

/// The worktree's files arrived (for the form still open on that worktree).
pub fn on_files(app: &mut App, worktree: &str, entries: Vec<String>) {
    if let Some(Modal::Launch(form)) = app.modal.as_mut()
        && form.worktree == worktree
    {
        form.entries = Some(entries);
    }
}

fn newline(key: KeyEvent) -> bool {
    (key.code == KeyCode::Enter
        && key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT))
        || (key.code == KeyCode::Char('j') && key.modifiers.contains(KeyModifiers::CONTROL))
}

pub(crate) fn plain(key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// A key while the form is open.
pub fn key(app: &mut App, mut form: Box<LaunchForm>, key: KeyEvent) -> Vec<Effect> {
    let mut effects = Vec::new();
    match form.stage.clone() {
        Stage::Confirm => match key.code {
            KeyCode::Char('y' | 'Y') if form.mode.is_bypass() => {
                form.stage = Stage::Bypass {
                    typed: String::new(),
                };
            }
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => return launch(app, form),
            KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => form.stage = Stage::Edit,
            _ => {}
        },
        Stage::Bypass { mut typed } => match key.code {
            KeyCode::Esc => form.stage = Stage::Edit,
            KeyCode::Enter if typed.trim() == "yes" => return launch(app, form),
            KeyCode::Enter => {
                app.error("type yes to launch with bypassPermissions, or esc to go back");
                form.stage = Stage::Bypass { typed };
            }
            KeyCode::Backspace => {
                typed.pop();
                form.stage = Stage::Bypass { typed };
            }
            KeyCode::Char(c) if plain(key) => {
                typed.push(c);
                form.stage = Stage::Bypass { typed };
            }
            _ => form.stage = Stage::Bypass { typed },
        },
        Stage::Edit if form.picker.is_some() => picker_key(&mut form, key),
        Stage::Edit if form.who.picker.is_some() => match form.who.picker_key(key) {
            PickerKey::Changed => effects.push(form.request_plan()),
            PickerKey::Refused(e) => app.error(e),
            PickerKey::Stay | PickerKey::Closed => {}
        },
        Stage::Edit if form.model_edit.is_some() => model_key(&mut form, key),
        Stage::Edit => match edit_key(app, &mut form, key) {
            Some(fx) => effects = fx,
            None => return Vec::new(),
        },
    }
    app.modal = Some(Modal::Launch(form));
    effects
}

/// `m` on the Who row: typing the model; `enter` sets it (empty: claude's default).
fn model_key(form: &mut LaunchForm, key: KeyEvent) {
    let Some(typed) = form.model_edit.as_mut() else {
        return;
    };
    match key.code {
        KeyCode::Esc => form.model_edit = None,
        KeyCode::Enter => {
            let model = typed.trim().to_string();
            form.model = (!model.is_empty()).then_some(model);
            form.touched.model = true;
            form.model_edit = None;
        }
        KeyCode::Backspace => {
            typed.pop();
        }
        KeyCode::Char(c) if plain(key) => typed.push(c),
        _ => {}
    }
}

/// A key in the form itself; `None` when it closed the form.
fn edit_key(app: &mut App, form: &mut LaunchForm, key: KeyEvent) -> Option<Vec<Effect>> {
    let popup = form.suggestions().len();
    if newline(key) {
        if form.focus == Field::Prompt {
            form.type_char('\n');
        }
        return Some(Vec::new());
    }
    if key.code == KeyCode::Char('f') && key.modifiers.contains(KeyModifiers::CONTROL) {
        open_picker(app, form);
        return Some(Vec::new());
    }
    match key.code {
        KeyCode::Esc if popup > 0 => form.ac_dismissed = true,
        KeyCode::Esc => return None,
        KeyCode::Tab | KeyCode::Enter if popup > 0 => form.complete(form.ac_cursor),
        KeyCode::Down if popup > 0 => form.ac_cursor = (form.ac_cursor + 1) % popup,
        KeyCode::Up if popup > 0 => form.ac_cursor = (form.ac_cursor + popup - 1) % popup,
        KeyCode::Enter if form.focus == Field::Who => {
            if let Err(e) = form.who.open() {
                app.info(e);
            }
        }
        KeyCode::Enter => match &form.plan {
            Plan::Pending => app.info("wait: the launch profile is being resolved…"),
            Plan::Ready { .. } | Plan::Failed(_) => form.stage = Stage::Confirm,
        },
        KeyCode::Tab => form.focus = form.focus.step(1, form.is_vscode()),
        KeyCode::BackTab => form.focus = form.focus.step(-1, form.is_vscode()),
        _ => return Some(field_key(app, form, key)),
    }
    Some(Vec::new())
}

fn open_picker(app: &mut App, form: &mut LaunchForm) {
    if form.entries.is_some() {
        form.picker = Some(FilePicker::default());
    } else {
        app.info("still listing the worktree's files…");
    }
}

fn field_key(app: &mut App, form: &mut LaunchForm, key: KeyEvent) -> Vec<Effect> {
    let rows = form.rows().len();
    match (form.focus, key.code) {
        (Field::Prompt, KeyCode::Backspace) => {
            form.prompt.pop();
            form.ac_dismissed = false;
        }
        (Field::Prompt, KeyCode::Char(c)) if plain(key) => form.type_char(c),
        (Field::Who, KeyCode::Char('m')) => {
            form.model_edit = Some(form.model.clone().unwrap_or_default());
        }
        (Field::Who, KeyCode::Char('e')) => form.cycle_effort(1),
        (Field::Files, KeyCode::Char('a')) => open_picker(app, form),
        (Field::Files, KeyCode::Down | KeyCode::Char('j')) if rows > 0 => {
            form.file_cursor = (form.file_cursor + 1).min(rows - 1);
        }
        (Field::Files, KeyCode::Up | KeyCode::Char('k')) => {
            form.file_cursor = form.file_cursor.saturating_sub(1);
        }
        (Field::Files, KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('d' | 'x')) => {
            return form.remove_row(app);
        }
        (Field::Mode, KeyCode::Right | KeyCode::Down | KeyCode::Char('l' | 'j' | ' ')) => {
            form.cycle_mode(1);
        }
        (Field::Mode, KeyCode::Left | KeyCode::Up | KeyCode::Char('h' | 'k')) => {
            form.cycle_mode(-1);
        }
        (Field::Effort, KeyCode::Right | KeyCode::Down | KeyCode::Char('l' | 'j' | ' ')) => {
            form.cycle_effort(1);
        }
        (Field::Effort, KeyCode::Left | KeyCode::Up | KeyCode::Char('h' | 'k')) => {
            form.cycle_effort(-1);
        }
        (Field::Launcher, KeyCode::Right | KeyCode::Down | KeyCode::Char('l' | 'j' | ' ')) => {
            form.cycle_launcher(1);
        }
        (Field::Launcher, KeyCode::Left | KeyCode::Up | KeyCode::Char('h' | 'k')) => {
            form.cycle_launcher(-1);
        }
        (
            Field::Workspace,
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Char('h' | 'j' | 'k' | 'l' | ' '),
        ) => {
            form.toggle_workspace();
        }
        _ => {}
    }
    Vec::new()
}

fn picker_key(form: &mut LaunchForm, key: KeyEvent) {
    let rows: Vec<String> = form.picker_rows().into_iter().map(str::to_string).collect();
    let Some(picker) = form.picker.as_mut() else {
        return;
    };
    let (done, chosen) = picker.key(&rows, key);
    if !done {
        return;
    }
    let enter = key.code == KeyCode::Enter;
    form.picker = None;
    for path in chosen {
        form.attach(path);
    }
    if enter {
        form.focus = Field::Files;
    }
}

pub(crate) fn toggle(checked: &mut Vec<String>, row: &str) {
    if let Some(i) = checked.iter().position(|c| c == row) {
        checked.remove(i);
    } else {
        checked.push(row.to_string());
    }
}

/// A click on option `index` of the open form: an `@` suggestion is inserted; a picker row
/// is checked or unchecked; a Who entry is highlighted.
pub fn click_option(form: &mut LaunchForm, index: usize) {
    if form.picker.is_some() {
        let row = form.picker_rows().get(index).map(|s| (*s).to_string());
        if let (Some(picker), Some(row)) = (form.picker.as_mut(), row) {
            picker.cursor = index;
            toggle(&mut picker.checked, &row);
        }
    } else if form.who.picker.is_some() {
        form.who.picker = Some(index);
    } else {
        form.complete(index);
    }
}

/// The wheel over the open form moves the popup's or picker's highlight.
pub fn wheel(form: &mut LaunchForm, down: bool) {
    if form.who.picker.is_some() {
        form.who.wheel(down);
        return;
    }
    let len = if form.picker.is_some() {
        form.picker_rows().len()
    } else {
        form.suggestions().len()
    };
    if len == 0 {
        return;
    }
    let cursor = match form.picker.as_mut() {
        Some(p) => &mut p.cursor,
        None => &mut form.ac_cursor,
    };
    *cursor = if down {
        (*cursor + 1).min(len - 1)
    } else {
        cursor.saturating_sub(1)
    };
}

fn launch(app: &mut App, form: Box<LaunchForm>) -> Vec<Effect> {
    // Never with a plan still being resolved (it could change the mode or the persona).
    if form.plan == Plan::Pending {
        app.info("wait: the launch profile is being resolved…");
        let mut form = form;
        form.stage = Stage::Edit;
        app.modal = Some(Modal::Launch(form));
        return Vec::new();
    }
    app.modal = None;
    app.info(format!(
        "opening {} ({}) for {}…",
        form.launcher,
        form.mode.as_str(),
        form.slug
    ));
    vec![Effect::Launch(form.spec())]
}

// ---- drawing ----

fn mode_style(mode: Mode) -> Style {
    if mode.is_bypass() {
        Style::new().red().bold()
    } else {
        Style::new().cyan()
    }
}

/// Draws the form and returns its clickable parts.
pub fn render(form: &LaunchForm, frame: &mut Frame) -> ModalHit {
    let screen = frame.area();
    let width = screen.width.saturating_sub(4).clamp(30, 96);
    let height = screen.height.saturating_sub(2).clamp(12, 28);
    let area = centered(screen, width, height);
    frame.render_widget(Clear, area);
    let buttons = if form.picker.is_some() {
        vec![
            Button::new("space", "toggle", KeyCode::Char(' '), Style::new().cyan()),
            Button::new("enter", "attach", KeyCode::Enter, Style::new().green()),
            Button::new("esc", "back", KeyCode::Esc, Style::new().red()),
        ]
    } else if form.who.picker.is_some() {
        vec![
            Button::new("enter", "pick", KeyCode::Enter, Style::new().green()),
            Button::new("esc", "back", KeyCode::Esc, Style::new().red()),
        ]
    } else {
        vec![
            Button::new("enter", "launch", KeyCode::Enter, Style::new().green()),
            Button::new("tab", "next field", KeyCode::Tab, Style::new().cyan()),
            Button::new("esc", "close", KeyCode::Esc, Style::new().red()),
        ]
    };
    let (bottom, places) = buttons_line(&buttons);
    let border = if form.mode.is_bypass() {
        Style::new().red()
    } else {
        Style::new().yellow()
    };
    let block = Block::bordered()
        .title(Line::from(format!(" Launch {}: {} ", form.launcher, form.slug)).bold())
        .title_bottom(bottom)
        .border_style(border);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut hit = ModalHit {
        area,
        options: Vec::new(),
        buttons: button_rects(area, &places),
    };
    if form.picker.is_some() {
        hit.options = render_picker(form, frame, inner);
    } else if form.who.picker.is_some() {
        hit.options = who::render_picker(&form.who, frame, inner);
    } else {
        hit.options = render_fields(form, frame, inner);
    }
    match &form.stage {
        Stage::Edit => {}
        Stage::Confirm => hit = render_confirm(form, frame, area),
        Stage::Bypass { typed } => hit = render_bypass(typed, frame, area),
    }
    hit
}

fn label(text: &str, focused: bool) -> Span<'static> {
    let s = Span::from(format!("{text:<8}"));
    if focused { s.bold().yellow() } else { s.dim() }
}

/// The prompt's lines hard-wrapped to `width`, the cursor after the last one if focused.
fn prompt_lines(prompt: &str, width: usize, focused: bool) -> Vec<String> {
    let mut text = prompt.to_string();
    if focused {
        text.push('▏');
    }
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let chars: Vec<char> = line.chars().collect();
        if chars.is_empty() {
            lines.push(String::new());
        }
        for chunk in chars.chunks(width.max(1)) {
            lines.push(chunk.iter().collect());
        }
    }
    lines
}

fn render_fields(form: &LaunchForm, frame: &mut Frame, inner: Rect) -> Vec<(Rect, usize)> {
    let show_workspace = form.is_vscode();
    let [
        help,
        prompt_area,
        who_area,
        files_area,
        mode_area,
        effort_area,
        launcher_area,
        workspace_area,
        preview_area,
    ] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(show_workspace)),
        Constraint::Length(1),
    ])
    .areas(inner);
    frame.render_widget(
        Paragraph::new(
            "@ completes a file · alt-enter or ctrl-j: new line · ctrl-f: pick files".dim(),
        ),
        help,
    );
    let (pinner, last_y) = render_prompt_area(form, frame, prompt_area);

    let who_focused = form.focus == Field::Who;
    let mut spans = vec![label("who", who_focused)];
    if let Some(typed) = &form.model_edit {
        spans.push(Span::from("model: ").dim());
        spans.push(Span::from(format!("{typed}▏")).yellow());
        spans.push(Span::from("  (enter sets, empty: default · esc)").dim());
    } else {
        spans.push(Span::from(format!("‹ {} ›", form.who.label())).cyan());
        if who_focused {
            spans.push(Span::from("  enter: pick · m: model · e: effort").dim());
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), who_area);

    let files_focused = form.focus == Field::Files;
    let mut spans = vec![label("context", files_focused)];
    spans.extend(who::context_spans(
        &form.rows(),
        form.file_cursor,
        files_focused,
    ));
    frame.render_widget(Paragraph::new(Line::from(spans)), files_area);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label("mode", form.focus == Field::Mode),
            Span::styled(format!("‹ {} ›", form.mode.as_str()), mode_style(form.mode)),
            Span::from(format!("  {}", form.mode.describe())).dim(),
        ])),
        mode_area,
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label("effort", form.focus == Field::Effort),
            Span::from(format!("‹ {} ›", form.effort.unwrap_or("default"))).cyan(),
            Span::from(format!(
                "   model {}",
                form.model.as_deref().unwrap_or("default")
            ))
            .dim(),
        ])),
        effort_area,
    );
    let launcher_note = vett_launch::launchers::default_registry()
        .get(&form.launcher)
        .ok()
        .map_or_else(String::new, |l| l.description().to_string());
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label("via", form.focus == Field::Launcher),
            Span::from(format!("‹ {} ›", form.launcher)).cyan(),
            Span::from(format!("  {launcher_note}")).dim(),
        ])),
        launcher_area,
    );
    if show_workspace {
        render_workspace_row(form, frame, workspace_area);
    }
    frame.render_widget(Paragraph::new(preview(form)), preview_area);
    render_popup(form, frame, pinner, last_y)
}

fn render_prompt_area(form: &LaunchForm, frame: &mut Frame, area: Rect) -> (Rect, u16) {
    let focused = form.focus == Field::Prompt;
    let box_style = if focused {
        Style::new().yellow()
    } else {
        Style::new().dim()
    };
    let pblock = Block::bordered().title(" prompt ").border_style(box_style);
    let pinner = pblock.inner(area);
    let lines = prompt_lines(&form.prompt, usize::from(pinner.width), focused);
    let skip = lines.len().saturating_sub(usize::from(pinner.height));
    let shown: Vec<Line> = lines.into_iter().skip(skip).map(Line::from).collect();
    let last_y = pinner.y + u16::try_from(shown.len()).unwrap_or(0);
    frame.render_widget(Paragraph::new(shown).block(pblock), area);
    (pinner, last_y)
}

fn render_workspace_row(form: &LaunchForm, frame: &mut Frame, area: Rect) {
    let (choice, note) = if form.open_at_root {
        (
            "project root",
            "opens main checkout; prompt points agent to worktree",
        )
    } else {
        ("task worktree", "opens VS Code directly at the worktree")
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label("open", form.focus == Field::Workspace),
            Span::from(format!("‹ {choice} ›")).cyan(),
            Span::from(format!("  {note}")).dim(),
        ])),
        area,
    );
}

/// The preview line: what the daemon resolved, or that it is resolving, or why it failed.
fn preview(form: &LaunchForm) -> Line<'static> {
    match &form.plan {
        Plan::Pending => Line::from("→ resolving the launch profile…".dim()),
        Plan::Failed(e) => Line::from(format!("→ persona: unavailable ({e})").red()),
        Plan::Ready { profile } => Line::from(
            format!(
                "→ profile {} · persona {} · {} context file(s)",
                profile.as_deref().unwrap_or("none"),
                if form.persona.is_some() {
                    "yes"
                } else {
                    "none"
                },
                form.context.len()
            )
            .dim(),
        ),
    }
}

/// The `@` suggestions under the prompt's last line.
fn render_popup(
    form: &LaunchForm,
    frame: &mut Frame,
    pinner: Rect,
    last_y: u16,
) -> Vec<(Rect, usize)> {
    let suggestions = form.suggestions();
    if suggestions.is_empty() {
        return Vec::new();
    }
    let rows = u16::try_from(suggestions.len()).unwrap_or(0);
    let width = suggestions
        .iter()
        .map(|s| u16::try_from(s.chars().count()).unwrap_or(u16::MAX))
        .max()
        .unwrap_or(10)
        .saturating_add(4)
        .min(pinner.width);
    let screen = frame.area();
    let y = last_y.min(screen.bottom().saturating_sub(rows + 2));
    let area = Rect::new(pinner.x, y, width, rows + 2).intersection(screen);
    frame.render_widget(Clear, area);
    let block = Block::bordered().border_style(Style::new().cyan());
    let inner = block.inner(area);
    let items: Vec<ListItem> = suggestions.iter().map(|s| ListItem::new(*s)).collect();
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(form.ac_cursor));
    frame.render_stateful_widget(list, area, &mut state);
    option_rects(inner, state.offset(), suggestions.len())
}

fn render_picker(form: &LaunchForm, frame: &mut Frame, inner: Rect) -> Vec<(Rect, usize)> {
    let Some(picker) = &form.picker else {
        return Vec::new();
    };
    let [query, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::from("files matching: ").dim(),
            Span::from(format!("{}▏", picker.query)).yellow(),
            Span::from(format!("   {} checked", picker.checked.len())).dim(),
        ])),
        query,
    );
    let rows = form.picker_rows();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|r| {
            let mark = if picker.checked.iter().any(|c| c == r) {
                "[x] "
            } else {
                "[ ] "
            };
            ListItem::new(format!("{mark}{r}"))
        })
        .collect();
    let list = List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default().with_selected(Some(picker.cursor));
    frame.render_stateful_widget(list, list_area, &mut state);
    option_rects(list_area, state.offset(), rows.len())
}

fn small_box(
    frame: &mut Frame,
    outer: Rect,
    title: &str,
    lines: Vec<Line<'static>>,
    buttons: &[Button],
    border: Style,
) -> ModalHit {
    let height = u16::try_from(lines.len()).unwrap_or(0).saturating_add(2);
    let area = centered(outer, outer.width.saturating_sub(6), height);
    frame.render_widget(Clear, area);
    let (hint, places) = buttons_line(buttons);
    let block = Block::bordered()
        .title(Line::from(format!(" {title} ")).bold())
        .title_bottom(hint)
        .border_style(border);
    frame.render_widget(Paragraph::new(lines).block(block), area);
    ModalHit {
        area: outer,
        options: Vec::new(),
        buttons: button_rects(area, &places),
    }
}

fn render_confirm(form: &LaunchForm, frame: &mut Frame, outer: Rect) -> ModalHit {
    let spec = form.spec();
    let files = if spec.files.is_empty() {
        "none".to_string()
    } else {
        spec.files
            .iter()
            .map(|f| refs::mention(f))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let in_line = match &spec.workspace {
        Some(root) => format!("  in    {root} (task worktree: {})", form.worktree),
        None => format!("  in    {}", form.worktree),
    };
    let lines = vec![
        Line::from(format!("Open {} for {}?", form.launcher, form.slug)),
        Line::from(in_line),
        Line::from(vec![
            Span::from("  mode  "),
            Span::styled(form.mode.as_str().to_string(), mode_style(form.mode)),
            Span::from(format!(" ({})", form.mode.describe())).dim(),
        ]),
        Line::from(format!(
            "  effort {}  model {}",
            form.effort.unwrap_or("default"),
            form.model.as_deref().unwrap_or("default")
        )),
        Line::from(format!("  files {files}")),
    ];
    let mut lines = lines;
    match &form.plan {
        Plan::Failed(e) => {
            lines.push(Line::from(
                format!("  persona: unavailable ({e})").red().bold(),
            ));
            lines.push(Line::from(
                "  launching with the form's own values, without the profile's persona".red(),
            ));
        }
        _ => lines.push(Line::from(format!(
            "  persona {}",
            if form.persona.is_some() {
                "yes"
            } else {
                "none"
            }
        ))),
    }
    let border = if form.mode.is_bypass() {
        Style::new().red()
    } else {
        Style::new().yellow()
    };
    small_box(
        frame,
        outer,
        "Launch?",
        lines,
        &[
            Button::new("y", "launch", KeyCode::Char('y'), Style::new().green()),
            Button::new("n/esc", "back", KeyCode::Esc, Style::new().red()),
        ],
        border,
    )
}

fn render_bypass(typed: &str, frame: &mut Frame, outer: Rect) -> ModalHit {
    let lines = vec![
        Line::from("bypassPermissions lets claude run ANY command without asking,".red()),
        Line::from("including deleting files and pushing code.".red()),
        Line::default(),
        Line::from(vec![
            Span::from("Type yes to launch anyway: "),
            Span::from(format!("{typed}▏")).red().bold(),
        ]),
    ];
    small_box(
        frame,
        outer,
        "Bypass permissions?",
        lines,
        &[
            Button::new("enter", "launch", KeyCode::Enter, Style::new().red()),
            Button::new("esc", "back", KeyCode::Esc, Style::new().green()),
        ],
        Style::new().red().bold(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Field, LaunchForm, Plan, Stage};
    use crate::app::Modal;
    use crate::app::update;
    use crate::effect::{Effect, LaunchSpec};
    use crate::msg::{Done, Msg};
    use crate::testutil::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use vett_launch::{Mode, files};

    fn entries() -> Vec<String> {
        files::with_dirs(["src/main.rs", "src/lib.rs", "README.md", "docs/guide.md"])
    }

    /// The Tasks view with the launch form open on `fix-login`, its files listed.
    fn form_app() -> crate::app::App {
        let mut app = app();
        update(&mut app, key('5'));
        let fx = update(&mut app, key('l'));
        assert!(
            fx.contains(&Effect::ListFiles {
                worktree: "/wt/fix-login".into()
            }),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::Files {
                worktree: "/wt/fix-login".into(),
                entries: entries(),
            },
        );
        update(
            &mut app,
            plan(vett_api::TaskLaunchPlanDto {
                profile: None,
                mode: "default".into(),
                effort: None,
                model: None,
                persona: None,
                context: Vec::new(),
                issue: None,
                warnings: Vec::new(),
                project_root: None,
            }),
        );
        app
    }

    /// The answer to the form's latest plan request.
    fn plan(dto: vett_api::TaskLaunchPlanDto) -> Msg {
        plan_result(Ok(dto))
    }

    fn plan_result(result: Result<vett_api::TaskLaunchPlanDto, vett_api::ErrorBody>) -> Msg {
        Msg::LaunchPlan {
            task_id: "task-fix-login".into(),
            seq: 1,
            result,
        }
    }

    fn form(app: &crate::app::App) -> &LaunchForm {
        match &app.modal {
            Some(Modal::Launch(f)) => f,
            other => panic!("no launch form: {other:?}"),
        }
    }

    fn with_mods(code: KeyCode, mods: KeyModifiers) -> Msg {
        Msg::Key(KeyEvent::new(code, mods))
    }

    #[test]
    fn at_opens_a_filtered_popup_and_tab_inserts_the_mention() {
        let mut app = form_app();
        type_text(&mut app, "fix @ma");
        assert_eq!(form(&app).suggestions(), ["src/main.rs"]);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(form(&app).prompt, "fix @src/main.rs ");
        assert_eq!(form(&app).suggestions(), Vec::<&str>::new());
        assert_eq!(
            form(&app).focus,
            Field::Prompt,
            "tab completed, did not move"
        );

        // A directory keeps the popup open inside it.
        type_text(&mut app, "@sr");
        assert_eq!(form(&app).suggestions()[0], "src/");
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(form(&app).prompt, "fix @src/main.rs @src/");
        assert_eq!(
            form(&app).suggestions(),
            ["src/lib.rs", "src/main.rs"],
            "now inside src/"
        );
        update(&mut app, code(KeyCode::Down));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(form(&app).prompt, "fix @src/main.rs @src/main.rs ");

        // esc closes the popup, not the form; enter then asks to launch.
        type_text(&mut app, "@g");
        assert_ne!(form(&app).suggestions(), Vec::<&str>::new());
        update(&mut app, code(KeyCode::Esc));
        assert_eq!(form(&app).suggestions(), Vec::<&str>::new());
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(form(&app).stage, Stage::Confirm);
    }

    #[test]
    fn typing_keys_go_into_the_prompt_and_alt_enter_is_a_new_line() {
        let mut app = form_app();
        type_text(&mut app, "q1/j");
        update(&mut app, with_mods(KeyCode::Enter, KeyModifiers::ALT));
        update(&mut app, ctrl('j'));
        type_text(&mut app, "x");
        assert_eq!(form(&app).prompt, "q1/j\n\nx");
        assert!(!app.quit);
        update(&mut app, code(KeyCode::Backspace));
        assert_eq!(form(&app).prompt, "q1/j\n\n");
    }

    #[test]
    fn the_task_profile_reaches_the_launch_and_bypass_still_asks() {
        let mut app = app();
        update(&mut app, key('5'));
        let fx = update(&mut app, key('l'));
        assert!(
            fx.contains(&Effect::LaunchPlan {
                task_id: "task-fix-login".into(),
                project: "vett".into(),
                mentions: Vec::new(),
                seq: 1,
                selection: vett_api::SelectionRequestDto::default(),
            }),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::LaunchPlan {
                task_id: "task-fix-login".into(),
                seq: 1,
                result: Ok(vett_api::TaskLaunchPlanDto {
                    profile: Some("fast".into()),
                    mode: "bypassPermissions".into(),
                    effort: Some("low".into()),
                    model: Some("haiku".into()),
                    persona: Some("Be terse.".into()),
                    context: vec!["docs/arch.md".into()],
                    issue: None,
                    warnings: Vec::new(),
                    project_root: None,
                }),
            },
        );
        assert_eq!(form(&app).mode, Mode::BypassPermissions);
        type_text(&mut app, "go");
        update(&mut app, code(KeyCode::Enter));
        // Bypass from a profile: a second confirmation, typed.
        let fx = update(&mut app, key('y'));
        assert!(matches!(form(&app).stage, Stage::Bypass { .. }), "{fx:?}");
        type_text(&mut app, "yes");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&Effect::Launch(LaunchSpec {
                task_id: "task-fix-login".into(),
                slug: "fix-login".into(),
                project: "vett".into(),
                worktree: "/wt/fix-login".into(),
                workspace: None,
                launcher: "claude".into(),
                prompt: "go".into(),
                files: vec!["docs/arch.md".into()],
                mode: Mode::BypassPermissions,
                effort: Some("low".into()),
                model: Some("haiku".into()),
                persona: Some("Be terse.".into()),
            })),
            "{fx:?}"
        );
    }

    #[test]
    fn confirm_then_launch_with_mode_effort_and_files() {
        let mut app = form_app();
        type_text(&mut app, "fix @README.md ");
        update(&mut app, ctrl('f'));
        type_text(&mut app, "md");
        update(&mut app, key(' '));
        update(&mut app, code(KeyCode::Down));
        update(&mut app, key(' '));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(form(&app).files, ["README.md", "docs/guide.md"]);
        assert_eq!(form(&app).focus, Field::Files);
        update(&mut app, key('d'));
        assert_eq!(form(&app).files, ["docs/guide.md"]);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(form(&app).focus, Field::Mode);
        update(&mut app, code(KeyCode::Right));
        assert_eq!(form(&app).mode, Mode::AcceptEdits);
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, code(KeyCode::Right));
        update(&mut app, code(KeyCode::Right));
        assert_eq!(form(&app).effort, Some("medium"));

        update(&mut app, code(KeyCode::Enter));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("Launch?"), "{screen}");
        // n goes back to the form, keeping everything.
        update(&mut app, key('n'));
        assert_eq!(form(&app).stage, Stage::Edit);
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('y'));
        assert_eq!(app.modal, None);
        assert!(
            fx.contains(&Effect::Launch(LaunchSpec {
                task_id: "task-fix-login".into(),
                slug: "fix-login".into(),
                project: "vett".into(),
                worktree: "/wt/fix-login".into(),
                workspace: None,
                launcher: "claude".into(),
                prompt: "fix @README.md".into(),
                files: vec!["docs/guide.md".into()],
                mode: Mode::AcceptEdits,
                effort: Some("medium".into()),
                model: None,
                persona: None,
            })),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::Done(Done::Launched {
                slug: "fix-login".into(),
                terminal: "kitty".into(),
                warning: None,
            }),
        );
        assert!(app.status.as_ref().unwrap().text.contains("kitty"));
    }

    #[test]
    fn bypass_needs_a_second_red_confirmation_typed_yes() {
        let mut app = form_app();
        update(&mut app, code(KeyCode::BackTab));
        update(&mut app, code(KeyCode::BackTab));
        update(&mut app, code(KeyCode::BackTab));
        assert_eq!(form(&app).focus, Field::Mode);
        for _ in 0..4 {
            update(&mut app, code(KeyCode::Right));
        }
        assert_eq!(form(&app).mode, Mode::BypassPermissions);
        let buf = render_buffer(&app, 120, 30);
        let (x, y) = find_text(&buf, "‹ bypassPermissions ›").unwrap();
        assert_eq!(buf[(x + 2, y)].fg, ratatui::style::Color::Red);

        update(&mut app, code(KeyCode::Enter));
        assert_eq!(update(&mut app, key('y')), Vec::<Effect>::new());
        assert!(matches!(form(&app).stage, Stage::Bypass { .. }));
        assert!(render(&app, 120, 30).contains("Type yes to launch anyway"));
        assert_eq!(update(&mut app, code(KeyCode::Enter)), Vec::<Effect>::new());
        assert!(app.status.as_ref().unwrap().error);
        type_text(&mut app, "ye");
        assert_eq!(update(&mut app, code(KeyCode::Enter)), Vec::<Effect>::new());
        type_text(&mut app, "s");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Launch(s) if s.mode == Mode::BypassPermissions
            )),
            "{fx:?}"
        );
    }

    #[test]
    fn bypass_esc_goes_back_without_launching() {
        let mut app = form_app();
        if let Some(Modal::Launch(f)) = app.modal.as_mut() {
            f.mode = Mode::BypassPermissions;
        }
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('y'));
        type_text(&mut app, "yes");
        update(&mut app, code(KeyCode::Esc));
        assert_eq!(form(&app).stage, Stage::Edit);
        update(&mut app, code(KeyCode::Esc));
        assert_eq!(app.modal, None, "esc in the form closes it");
    }

    #[test]
    fn clicking_a_suggestion_inserts_it_and_the_wheel_moves_the_highlight() {
        let mut app = form_app();
        type_text(&mut app, "see @md");
        let buf = render_buffer(&app, 120, 30);
        let (x, y) = find_text(&buf, "docs/guide.md").unwrap();
        update(&mut app, wheel_down(x, y));
        assert_eq!(form(&app).ac_cursor, 1);
        render_buffer(&app, 120, 30);
        update(&mut app, click(x, y));
        assert_eq!(form(&app).prompt, "see @docs/guide.md ");
    }

    #[test]
    fn clicking_picker_rows_checks_them() {
        let mut app = form_app();
        update(&mut app, ctrl('f'));
        type_text(&mut app, "lib");
        let buf = render_buffer(&app, 120, 30);
        let (x, y) = find_text(&buf, "[ ] src/lib.rs").unwrap();
        update(&mut app, click(x, y));
        assert!(render(&app, 120, 30).contains("[x] src/lib.rs"));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(form(&app).files, ["src/lib.rs"]);
    }

    #[test]
    fn abandoned_tasks_are_not_launched_and_stale_file_lists_are_ignored() {
        let mut app = app();
        update(
            &mut app,
            Msg::Loaded(crate::msg::Loaded::Tasks(vec![task("old", "abandoned")])),
        );
        update(&mut app, key('5'));
        assert_eq!(update(&mut app, key('l')), Vec::<Effect>::new());
        assert_eq!(app.modal, None);
        assert!(app.status.as_ref().unwrap().text.contains("abandoned"));

        let mut app = app_with_form_unlisted();
        update(
            &mut app,
            Msg::Files {
                worktree: "/wt/other".into(),
                entries: entries(),
            },
        );
        assert_eq!(form(&app).entries, None);
        type_text(&mut app, "@");
        assert_eq!(form(&app).suggestions(), Vec::<&str>::new(), "no files yet");
    }

    fn app_with_form_unlisted() -> crate::app::App {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('l'));
        app
    }

    #[test]
    fn launching_waits_for_the_plan_and_a_failed_plan_is_shown_and_confirmed() {
        let mut app = app_with_form_unlisted();
        type_text(&mut app, "go");
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(form(&app).stage, Stage::Edit, "no confirm while resolving");
        assert!(app.status.as_ref().unwrap().text.contains("wait"));
        // An answer to an older request is ignored.
        update(
            &mut app,
            Msg::LaunchPlan {
                task_id: "task-fix-login".into(),
                seq: 0,
                result: Ok(vett_api::TaskLaunchPlanDto {
                    profile: None,
                    mode: "bypassPermissions".into(),
                    effort: None,
                    model: None,
                    persona: Some("old".into()),
                    context: Vec::new(),
                    issue: None,
                    warnings: Vec::new(),
                    project_root: None,
                }),
            },
        );
        assert_eq!(form(&app).plan, Plan::Pending);
        assert_eq!(form(&app).mode, Mode::Default);

        update(
            &mut app,
            plan_result(Err(vett_api::ErrorBody::new(
                vett_api::ErrorCode::NotFound,
                "persona terse not found",
            ))),
        );
        assert!(render(&app, 120, 30).contains("persona: unavailable"));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(form(&app).stage, Stage::Confirm);
        let screen = render(&app, 120, 30);
        assert!(
            screen.contains("persona: unavailable (persona terse not found)"),
            "{screen}"
        );
        let fx = update(&mut app, key('y'));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Launch(s) if s.persona.is_none() && s.mode == Mode::Default
            )),
            "{fx:?}"
        );
    }

    #[test]
    fn a_plan_arriving_late_keeps_the_fields_the_user_changed() {
        let mut app = app_with_form_unlisted();
        update(&mut app, code(KeyCode::BackTab));
        update(&mut app, code(KeyCode::BackTab));
        update(&mut app, code(KeyCode::BackTab));
        assert_eq!(form(&app).focus, Field::Mode);
        update(&mut app, code(KeyCode::Right));
        assert_eq!(form(&app).mode, Mode::AcceptEdits);
        update(
            &mut app,
            plan(vett_api::TaskLaunchPlanDto {
                profile: Some("fast".into()),
                mode: "bypassPermissions".into(),
                effort: Some("low".into()),
                model: Some("haiku".into()),
                persona: Some("Be terse.".into()),
                context: vec!["docs/arch.md".into()],
                issue: None,
                warnings: Vec::new(),
                project_root: None,
            }),
        );
        let f = form(&app);
        assert_eq!(f.mode, Mode::AcceptEdits, "the user's mode stays");
        assert_eq!(f.effort, Some("low"), "untouched: from the plan");
        assert_eq!(f.model.as_deref(), Some("haiku"));
        assert_eq!(f.persona.as_deref(), Some("Be terse."));
        assert_eq!(f.context, ["docs/arch.md"]);
    }

    /// The form of `fix-login` before its plan arrived.
    fn form_app_without_plan() -> crate::app::App {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('l'));
        app
    }

    fn issue_plan() -> vett_api::TaskLaunchPlanDto {
        vett_api::TaskLaunchPlanDto {
            profile: None,
            mode: "default".into(),
            effort: None,
            model: None,
            persona: None,
            context: Vec::new(),
            issue: Some("This task is for issue #42".into()),
            warnings: Vec::new(),
            project_root: None,
        }
    }

    #[test]
    fn the_task_issue_fills_an_empty_prompt_but_never_replaces_one() {
        let mut app = form_app_without_plan();
        update(&mut app, plan(issue_plan()));
        assert_eq!(form(&app).prompt, "This task is for issue #42");

        let mut app = form_app_without_plan();
        type_text(&mut app, "mine");
        update(&mut app, plan(issue_plan()));
        assert_eq!(form(&app).prompt, "mine");
    }

    #[test]
    fn renders_fields() {
        let app = form_app();
        let screen = render(&app, 120, 30);
        for text in [
            "Launch claude: fix-login",
            "prompt",
            "‹ default ›",
            "ctrl-f",
            "[enter launch]",
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
    }

    #[test]
    fn cycling_launcher_selects_codex_and_vscode_launchers() {
        let mut app = form_app();
        update(&mut app, code(KeyCode::BackTab));
        assert_eq!(form(&app).focus, Field::Launcher);
        assert_eq!(form(&app).launcher, "claude");
        update(&mut app, code(KeyCode::Right));
        assert_eq!(form(&app).launcher, "codex");
        update(&mut app, code(KeyCode::Right));
        assert_eq!(form(&app).launcher, "vscode-claude");
        update(&mut app, code(KeyCode::Right));
        assert_eq!(form(&app).launcher, "vscode-codex");
    }

    #[test]
    fn vscode_open_at_root_toggles_and_sets_workspace_on_launch_spec() {
        let mut app = form_app_without_plan();
        update(
            &mut app,
            plan(vett_api::TaskLaunchPlanDto {
                profile: None,
                mode: "default".into(),
                effort: None,
                model: None,
                persona: None,
                context: Vec::new(),
                issue: None,
                warnings: Vec::new(),
                project_root: Some("/src/vett".into()),
            }),
        );
        // Move to `via` and switch to `vscode-claude`.
        update(&mut app, code(KeyCode::BackTab));
        assert_eq!(form(&app).focus, Field::Launcher);
        update(&mut app, code(KeyCode::Right));
        update(&mut app, code(KeyCode::Right));
        assert_eq!(form(&app).launcher, "vscode-claude");

        // Tab now visits `open` (`Field::Workspace`) and toggles to `project root`.
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(form(&app).focus, Field::Workspace);
        assert!(!form(&app).open_at_root);
        let screen = render(&app, 120, 30);
        assert!(screen.contains("‹ task worktree ›"), "{screen}");

        update(&mut app, key(' '));
        assert!(form(&app).open_at_root);
        let screen = render(&app, 120, 30);
        assert!(screen.contains("‹ project root ›"), "{screen}");

        update(&mut app, code(KeyCode::Enter));
        let screen = render(&app, 120, 30);
        assert!(
            screen.contains("/src/vett (task worktree: /wt/fix-login)"),
            "{screen}"
        );

        let fx = update(&mut app, key('y'));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Launch(s)
                    if s.launcher == "vscode-claude"
                    && s.workspace.as_deref() == Some("/src/vett")
            )),
            "{fx:?}"
        );
    }
}
