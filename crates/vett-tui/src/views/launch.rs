//! The launch form (`l` on a task): a prompt with `@` file autocompletion, attached files,
//! permission mode and effort; then a confirmation (a second, red one for bypass) and a
//! Claude Code session in a new terminal window.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};
use vett_api::TaskDto;
use vett_launch::{EFFORTS, Mode, files, refs};

use crate::app::{App, Modal};
use crate::effect::{Effect, LaunchSpec};
use crate::widgets::ModalHit;
use crate::widgets::modal::{Button, button_rects, buttons_line, centered, option_rects};

/// Suggestions shown at once by the `@` popup.
const SUGGESTIONS: usize = 8;
/// Rows the multi-select file picker lists.
const PICKER_ROWS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Prompt,
    Files,
    Mode,
    Effort,
}

impl Field {
    const ALL: [Field; 4] = [Self::Prompt, Self::Files, Self::Mode, Self::Effort];

    fn step(self, by: isize) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        let n = Self::ALL.len().cast_signed();
        Self::ALL[(i.cast_signed() + by).rem_euclid(n).cast_unsigned()]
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

/// `ctrl-f`: check several of the worktree's files at once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilePicker {
    pub query: String,
    pub cursor: usize,
    pub checked: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchForm {
    pub task_id: String,
    pub slug: String,
    pub project: String,
    pub project_id: String,
    pub worktree: String,
    pub prompt: String,
    /// `agent.launch.model` of the project; `None`: claude's default.
    pub model: Option<String>,
    /// The persona's text of the task's profile (from `launch-plan`).
    pub persona: Option<String>,
    /// The project's launch profile and `context.launch` files were filled in (once, when
    /// its settings are known).
    pub prefilled: bool,
    /// Attached files and directories, relative to the worktree.
    pub files: Vec<String>,
    pub file_cursor: usize,
    pub mode: Mode,
    /// `None`: Claude Code's default.
    pub effort: Option<&'static str>,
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
            worktree: task.worktree.clone(),
            prompt: String::new(),
            model: None,
            persona: None,
            prefilled: false,
            files: Vec::new(),
            file_cursor: 0,
            mode: Mode::Default,
            effort: None,
            focus: Field::Prompt,
            entries: None,
            ac_cursor: 0,
            ac_dismissed: false,
            picker: None,
            stage: Stage::Edit,
        }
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
        match (&self.picker, &self.entries) {
            (Some(p), Some(entries)) => files::filter(entries, &p.query, PICKER_ROWS),
            _ => Vec::new(),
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
    }

    fn cycle_effort(&mut self, by: isize) {
        let mut all: Vec<Option<&'static str>> = vec![None];
        all.extend(EFFORTS.map(Some));
        let i = all.iter().position(|e| *e == self.effort).unwrap_or(0);
        let n = all.len().cast_signed();
        self.effort = all[(i.cast_signed() + by).rem_euclid(n).cast_unsigned()];
    }

    fn spec(&self) -> LaunchSpec {
        LaunchSpec {
            task_id: self.task_id.clone(),
            slug: self.slug.clone(),
            project: self.project.clone(),
            worktree: self.worktree.clone(),
            prompt: self.prompt.trim_end().to_string(),
            files: self.files.clone(),
            mode: self.mode,
            effort: self.effort.map(str::to_string),
            model: self.model.clone(),
            persona: self.persona.clone(),
        }
    }

    /// Fills in what the daemon resolved for the task (flags none): the task profile, the
    /// project's settings and the persona. The user can still change the mode, effort and
    /// files; a `bypassPermissions` mode from a profile still goes through the confirmations.
    fn apply(&mut self, plan: vett_api::TaskLaunchPlanDto) {
        if let Some(mode) = Mode::parse(&plan.mode) {
            self.mode = mode;
        }
        self.effort = EFFORTS
            .iter()
            .copied()
            .find(|e| Some(*e) == plan.effort.as_deref());
        self.model = plan.model;
        self.persona = plan.persona;
        let mut files = plan.context;
        for f in std::mem::take(&mut self.files) {
            if !files.contains(&f) {
                files.push(f);
            }
        }
        self.files = files;
        self.prefilled = true;
    }

    /// Fills in the project's launch profile (mode, effort, model) and its `context.launch`
    /// files, which the user can still change or remove.
    fn prefill(&mut self, app: &App) {
        use super::settings::{setting, text};
        let project = Some(self.project_id.as_str());
        if let Some(mode) =
            text(app, project, "agent.launch.permission_mode").and_then(|m| Mode::parse(&m))
        {
            self.mode = mode;
        }
        let effort = text(app, project, "agent.launch.effort");
        self.effort = EFFORTS
            .iter()
            .copied()
            .find(|e| Some(*e) == effort.as_deref());
        self.model = text(app, project, "agent.launch.model");
        let context = setting(app, project, "context.launch")
            .map(vett_api::SettingDto::files)
            .unwrap_or_default();
        let mut files = context;
        for f in std::mem::take(&mut self.files) {
            if !files.contains(&f) {
                files.push(f);
            }
        }
        self.files = files;
        self.prefilled = true;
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

/// The daemon's answer for the task's launch (profile, persona, context): applied to the
/// form still open on that task.
pub fn on_plan(
    app: &mut App,
    task_id: &str,
    result: Result<vett_api::TaskLaunchPlanDto, vett_api::ErrorBody>,
) {
    let Some(Modal::Launch(form)) = app.modal.as_mut() else {
        return;
    };
    if form.task_id != task_id {
        return;
    }
    match result {
        Ok(plan) => form.apply(plan),
        Err(e) => app.error(format!(
            "cannot resolve the launch profile: {}",
            crate::msg::describe(&e)
        )),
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
    let worktree = form.worktree.clone();
    let mut effects = vec![
        Effect::ListFiles { worktree },
        Effect::LaunchPlan {
            task_id: form.task_id.clone(),
            project: form.project.clone(),
            mentions: refs::extract(&form.prompt),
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

fn plain(key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// A key while the form is open.
pub fn key(app: &mut App, mut form: Box<LaunchForm>, key: KeyEvent) -> Vec<Effect> {
    match form.stage.clone() {
        Stage::Confirm => match key.code {
            KeyCode::Char('y' | 'Y') if form.mode.is_bypass() => {
                form.stage = Stage::Bypass {
                    typed: String::new(),
                };
            }
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => return launch(app, &form),
            KeyCode::Char('n' | 'N' | 'q') | KeyCode::Esc => form.stage = Stage::Edit,
            _ => {}
        },
        Stage::Bypass { mut typed } => match key.code {
            KeyCode::Esc => form.stage = Stage::Edit,
            KeyCode::Enter if typed.trim() == "yes" => return launch(app, &form),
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
        Stage::Edit => {
            if !edit_key(app, &mut form, key) {
                return Vec::new();
            }
        }
    }
    app.modal = Some(Modal::Launch(form));
    Vec::new()
}

/// A key in the form itself; `false` when it closed the form.
fn edit_key(app: &mut App, form: &mut LaunchForm, key: KeyEvent) -> bool {
    let popup = form.suggestions().len();
    if newline(key) {
        if form.focus == Field::Prompt {
            form.type_char('\n');
        }
        return true;
    }
    if key.code == KeyCode::Char('f') && key.modifiers.contains(KeyModifiers::CONTROL) {
        if form.entries.is_some() {
            form.picker = Some(FilePicker::default());
        } else {
            app.info("still listing the worktree's files…");
        }
        return true;
    }
    match key.code {
        KeyCode::Esc if popup > 0 => form.ac_dismissed = true,
        KeyCode::Esc => return false,
        KeyCode::Tab | KeyCode::Enter if popup > 0 => form.complete(form.ac_cursor),
        KeyCode::Down if popup > 0 => form.ac_cursor = (form.ac_cursor + 1) % popup,
        KeyCode::Up if popup > 0 => form.ac_cursor = (form.ac_cursor + popup - 1) % popup,
        KeyCode::Enter => form.stage = Stage::Confirm,
        KeyCode::Tab => form.focus = form.focus.step(1),
        KeyCode::BackTab => form.focus = form.focus.step(-1),
        _ => field_key(form, key),
    }
    true
}

fn field_key(form: &mut LaunchForm, key: KeyEvent) {
    match (form.focus, key.code) {
        (Field::Prompt, KeyCode::Backspace) => {
            form.prompt.pop();
            form.ac_dismissed = false;
        }
        (Field::Prompt, KeyCode::Char(c)) if plain(key) => form.type_char(c),
        (Field::Files, KeyCode::Down | KeyCode::Char('j')) if !form.files.is_empty() => {
            form.file_cursor = (form.file_cursor + 1).min(form.files.len() - 1);
        }
        (Field::Files, KeyCode::Up | KeyCode::Char('k')) => {
            form.file_cursor = form.file_cursor.saturating_sub(1);
        }
        (Field::Files, KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('d' | 'x')) => {
            if form.file_cursor < form.files.len() {
                form.files.remove(form.file_cursor);
                form.file_cursor = form.file_cursor.min(form.files.len().saturating_sub(1));
            }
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
        _ => {}
    }
}

fn picker_key(form: &mut LaunchForm, key: KeyEvent) {
    let rows: Vec<String> = form.picker_rows().into_iter().map(str::to_string).collect();
    let Some(picker) = form.picker.as_mut() else {
        return;
    };
    match key.code {
        KeyCode::Esc => form.picker = None,
        KeyCode::Enter => {
            let mut chosen = picker.checked.clone();
            if chosen.is_empty()
                && let Some(row) = rows.get(picker.cursor)
            {
                chosen.push(row.clone());
            }
            form.picker = None;
            for path in chosen {
                form.attach(path);
            }
            form.focus = Field::Files;
        }
        KeyCode::Down if !rows.is_empty() => {
            picker.cursor = (picker.cursor + 1).min(rows.len() - 1);
        }
        KeyCode::Up => picker.cursor = picker.cursor.saturating_sub(1),
        KeyCode::Char(' ') => {
            if let Some(row) = rows.get(picker.cursor) {
                toggle(&mut picker.checked, row);
            }
        }
        KeyCode::Backspace => {
            picker.query.pop();
            picker.cursor = 0;
        }
        KeyCode::Char(c) if plain(key) => {
            picker.query.push(c);
            picker.cursor = 0;
        }
        _ => {}
    }
}

fn toggle(checked: &mut Vec<String>, row: &str) {
    if let Some(i) = checked.iter().position(|c| c == row) {
        checked.remove(i);
    } else {
        checked.push(row.to_string());
    }
}

/// A click on option `index` of the open form: an `@` suggestion is inserted; a picker row
/// is checked or unchecked.
pub fn click_option(form: &mut LaunchForm, index: usize) {
    if form.picker.is_some() {
        let row = form.picker_rows().get(index).map(|s| (*s).to_string());
        if let (Some(picker), Some(row)) = (form.picker.as_mut(), row) {
            picker.cursor = index;
            toggle(&mut picker.checked, &row);
        }
    } else {
        form.complete(index);
    }
}

/// The wheel over the open form moves the popup's or picker's highlight.
pub fn wheel(form: &mut LaunchForm, down: bool) {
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

fn launch(app: &mut App, form: &LaunchForm) -> Vec<Effect> {
    app.modal = None;
    app.info(format!(
        "opening claude ({}) for {}…",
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
    let height = screen.height.saturating_sub(2).clamp(10, 26);
    let area = centered(screen, width, height);
    frame.render_widget(Clear, area);
    let buttons = if form.picker.is_some() {
        vec![
            Button::new("space", "toggle", KeyCode::Char(' '), Style::new().cyan()),
            Button::new("enter", "attach", KeyCode::Enter, Style::new().green()),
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
        .title(Line::from(format!(" Launch claude: {} ", form.slug)).bold())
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
    let [help, prompt_area, files_area, mode_area, effort_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    frame.render_widget(
        Paragraph::new(
            "@ completes a file · alt-enter or ctrl-j: new line · ctrl-f: pick files".dim(),
        ),
        help,
    );
    let focused = form.focus == Field::Prompt;
    let box_style = if focused {
        Style::new().yellow()
    } else {
        Style::new().dim()
    };
    let pblock = Block::bordered().title(" prompt ").border_style(box_style);
    let pinner = pblock.inner(prompt_area);
    let lines = prompt_lines(&form.prompt, usize::from(pinner.width), focused);
    let skip = lines.len().saturating_sub(usize::from(pinner.height));
    let shown: Vec<Line> = lines.into_iter().skip(skip).map(Line::from).collect();
    let last_y = pinner.y + u16::try_from(shown.len()).unwrap_or(0);
    frame.render_widget(Paragraph::new(shown).block(pblock), prompt_area);

    let mut spans = vec![label("files", form.focus == Field::Files)];
    if form.files.is_empty() {
        spans.push(Span::from("none (ctrl-f to pick, or type @ in the prompt)").dim());
    }
    for (i, f) in form.files.iter().enumerate() {
        let s = Span::from(refs::mention(f));
        spans.push(if form.focus == Field::Files && i == form.file_cursor {
            s.reversed()
        } else {
            s
        });
        spans.push(Span::from(" "));
    }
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
    render_popup(form, frame, pinner, last_y)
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
    let files = if form.files.is_empty() {
        "none".to_string()
    } else {
        form.files
            .iter()
            .map(|f| refs::mention(f))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let lines = vec![
        Line::from(format!(
            "Open claude in a new terminal window for {}?",
            form.slug
        )),
        Line::from(format!("  in    {}", form.worktree)),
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
    use super::{Field, LaunchForm, Stage};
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
        app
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
            }),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::LaunchPlan {
                task_id: "task-fix-login".into(),
                result: Ok(vett_api::TaskLaunchPlanDto {
                    profile: Some("fast".into()),
                    mode: "bypassPermissions".into(),
                    effort: Some("low".into()),
                    model: Some("haiku".into()),
                    persona: Some("Be terse.".into()),
                    context: vec!["docs/arch.md".into()],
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
}
