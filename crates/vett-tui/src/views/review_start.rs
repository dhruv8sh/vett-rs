//! The review start dialog (`s` in Reviews): the effort, who reviews (a profile or a persona)
//! and the context files, with a preview of what the daemon resolves; `enter` goes on with the
//! start (the review guide questions, then the bulk start call).
//!
//! The Who and Context rows need one project: with pull requests of several projects only
//! the effort and model are chosen, and each project's defaults apply.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};
use vett_api::{
    ContextItemDto, ErrorBody, REVIEW_EFFORTS, ResolvedSelectionDto, ReviewPrRef,
    SelectionCatalogDto,
};

use crate::app::{App, Modal};
use crate::effect::Effect;
use crate::views::launch::{FilePicker, plain, toggle};
use crate::widgets::ModalHit;
use crate::widgets::modal::{Button, button_rects, buttons_line, centered, option_rects};
use crate::widgets::who::{self, PickerKey, Who};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Effort,
    /// `enter` picks; `m` model.
    Who,
    /// `a` adds files, `d` removes the selected one.
    Context,
}

impl Row {
    const ALL: [Row; 3] = [Self::Effort, Self::Who, Self::Context];

    fn step(self, by: isize) -> Self {
        let i = Self::ALL.iter().position(|r| *r == self).unwrap_or(0);
        let n = Self::ALL.len().cast_signed();
        Self::ALL[(i.cast_signed() + by).rem_euclid(n).cast_unsigned()]
    }
}

/// The preview line's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    /// Several projects: nothing to resolve.
    None,
    Pending,
    Ready(ResolvedSelectionDto),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewStartForm {
    pub title: String,
    pub prs: Vec<ReviewPrRef>,
    /// Index into [`REVIEW_EFFORTS`]: the chosen one once touched, else the seed (shown only
    /// until the resolved effort arrives).
    pub effort: usize,
    /// The user changed the effort: it is sent as chosen. Until then the daemon resolves it
    /// (the profile's), and the resolved one is shown.
    pub effort_touched: bool,
    /// `None`: the agent's default.
    pub model: Option<String>,
    /// `m` on the Who row: the model being typed.
    pub model_edit: Option<String>,
    pub focus: Row,
    /// `None` with pull requests of several projects.
    pub who: Option<Who>,
    pub preview: Preview,
    /// The number of the latest resolve request: only its answer is shown.
    pub seq: u64,
    pub ctx_cursor: usize,
    /// The project's files (for `a`), listed from its clone; `None` until listed.
    pub root: Option<String>,
    pub entries: Option<Vec<String>>,
    pub picker: Option<FilePicker>,
}

impl ReviewStartForm {
    /// Asks for the preview of the current selection.
    fn resolve(&mut self) -> Vec<Effect> {
        let Some(who) = &self.who else {
            return Vec::new();
        };
        self.seq += 1;
        self.preview = Preview::Pending;
        vec![Effect::ResolveSelection {
            seq: self.seq,
            project: who.project.clone(),
            kind: "review".to_string(),
            selection: who.selection.clone(),
        }]
    }

    pub fn items(&self) -> Vec<ContextItemDto> {
        match &self.preview {
            Preview::Ready(resolved) => resolved.context.clone(),
            _ => Vec::new(),
        }
    }

    /// The resolved effort (an index), while the user has not chosen one.
    fn resolved_effort(&self) -> Option<usize> {
        match (&self.preview, self.effort_touched) {
            (Preview::Ready(r), false) => r
                .effort
                .as_deref()
                .and_then(|e| REVIEW_EFFORTS.iter().position(|x| *x == e)),
            _ => None,
        }
    }

    /// The effort the row shows.
    pub fn shown_effort(&self) -> usize {
        self.resolved_effort().unwrap_or(self.effort)
    }

    /// The effort to send: `None` while untouched (the daemon resolves it).
    fn sent_effort(&self) -> Option<String> {
        self.effort_touched
            .then(|| REVIEW_EFFORTS[self.effort].to_string())
    }

    fn cycle_effort(&mut self, by: isize) {
        let n = REVIEW_EFFORTS.len().cast_signed();
        self.effort = self.shown_effort();
        self.effort_touched = true;
        self.effort = (self.effort.cast_signed() + by)
            .rem_euclid(n)
            .cast_unsigned();
    }

    /// The resolved profile's name.
    fn who_profile(&self) -> Option<&str> {
        match &self.preview {
            Preview::Ready(r) => r.profile.as_deref(),
            _ => None,
        }
    }

    pub fn picker_rows(&self) -> Vec<&str> {
        match &self.picker {
            Some(p) => p.rows(self.entries.as_ref()),
            None => Vec::new(),
        }
    }
}

/// Opens the dialog for `prs` at `effort`; `project` (id) when they are all in one.
pub fn open(
    app: &mut App,
    title: String,
    prs: Vec<ReviewPrRef>,
    effort: &str,
    project: Option<String>,
) -> Vec<Effect> {
    let effort = REVIEW_EFFORTS
        .iter()
        .position(|e| *e == effort)
        .or_else(|| REVIEW_EFFORTS.iter().position(|e| *e == "medium"))
        .unwrap_or(0);
    let mut form = ReviewStartForm {
        title,
        prs,
        effort,
        effort_touched: false,
        model: None,
        model_edit: None,
        focus: Row::Effort,
        who: project.as_deref().map(Who::new),
        preview: Preview::None,
        seq: 0,
        ctx_cursor: 0,
        root: None,
        entries: None,
        picker: None,
    };
    let mut effects = Vec::new();
    if let Some(project) = project {
        effects.push(Effect::FetchSelection { project });
        effects.extend(form.resolve());
    }
    app.modal = Some(Modal::ReviewStart(Box::new(form)));
    effects
}

/// The project's profiles and personas arrived.
pub fn on_catalog(app: &mut App, project: &str, result: Result<SelectionCatalogDto, ErrorBody>) {
    if let Some(Modal::ReviewStart(form)) = app.modal.as_mut()
        && let Some(who) = form.who.as_mut()
    {
        who.on_catalog(project, result);
    }
}

/// The preview of request `seq` arrived; an older one is dropped.
pub fn on_resolved(app: &mut App, seq: u64, result: Result<ResolvedSelectionDto, ErrorBody>) {
    let Some(Modal::ReviewStart(form)) = app.modal.as_mut() else {
        return;
    };
    if form.seq != seq || form.who.is_none() {
        return;
    }
    form.preview = match result {
        Ok(resolved) => Preview::Ready(resolved),
        Err(e) => Preview::Failed(crate::msg::describe(&e)),
    };
    form.ctx_cursor = form.ctx_cursor.min(form.items().len().saturating_sub(1));
}

/// The project's files arrived (for `a`).
pub fn on_files(app: &mut App, root: &str, entries: Vec<String>) {
    if let Some(Modal::ReviewStart(form)) = app.modal.as_mut()
        && form.root.as_deref() == Some(root)
    {
        form.entries = Some(entries);
        form.picker = Some(FilePicker::default());
    }
}

/// A key while the dialog is open.
pub fn key(app: &mut App, mut form: Box<ReviewStartForm>, key: KeyEvent) -> Vec<Effect> {
    let mut effects = Vec::new();
    if form.picker.is_some() {
        let rows: Vec<String> = form.picker_rows().into_iter().map(str::to_string).collect();
        if let Some(picker) = form.picker.as_mut() {
            let (done, chosen) = picker.key(&rows, key);
            if done {
                form.picker = None;
                if let Some(who) = form.who.as_mut()
                    && !chosen.is_empty()
                {
                    for path in chosen {
                        if !who.selection.context.contains(&path) {
                            who.selection.context.push(path);
                        }
                    }
                    effects = form.resolve();
                }
            }
        }
    } else if let Some(who) = form.who.as_mut().filter(|w| w.picker.is_some()) {
        match who.picker_key(key) {
            PickerKey::Changed => effects = form.resolve(),
            PickerKey::Refused(e) => app.error(e),
            PickerKey::Stay | PickerKey::Closed => {}
        }
    } else if let Some(typed) = form.model_edit.as_mut() {
        match key.code {
            KeyCode::Esc => form.model_edit = None,
            KeyCode::Enter => {
                let model = typed.trim().to_string();
                form.model = (!model.is_empty()).then_some(model);
                form.model_edit = None;
            }
            KeyCode::Backspace => {
                typed.pop();
            }
            KeyCode::Char(c) if plain(key) => typed.push(c),
            _ => {}
        }
    } else {
        match edit_key(app, &mut form, key) {
            Step::Open(fx) => effects = fx,
            Step::Closed(fx) => return fx,
        }
    }
    app.modal = Some(Modal::ReviewStart(form));
    effects
}

/// What a key on the rows did.
enum Step {
    Open(Vec<Effect>),
    /// The dialog closed (started or dismissed).
    Closed(Vec<Effect>),
}

/// A key on the rows.
fn edit_key(app: &mut App, form: &mut ReviewStartForm, key: KeyEvent) -> Step {
    match (form.focus, key.code) {
        (_, KeyCode::Esc | KeyCode::Char('q')) => {
            app.modal = None;
            return Step::Closed(Vec::new());
        }
        (_, KeyCode::Tab) => form.focus = form.focus.step(1),
        (_, KeyCode::BackTab) => form.focus = form.focus.step(-1),
        (Row::Who, KeyCode::Enter) => match form.who.as_mut() {
            Some(who) => {
                if let Err(e) = who.open() {
                    app.info(e);
                }
            }
            None => app.info("pull requests of several projects: each uses its defaults"),
        },
        (_, KeyCode::Enter) => {
            app.modal = None;
            let effort = form.sent_effort();
            let selection = form
                .who
                .as_ref()
                .map(|w| w.selection.clone())
                .unwrap_or_default();
            let prs = std::mem::take(&mut form.prs);
            return Step::Closed(super::reviews::plan_start(
                app,
                prs,
                effort,
                form.model.clone(),
                None,
                selection,
            ));
        }
        (Row::Effort, KeyCode::Right | KeyCode::Down | KeyCode::Char('l' | 'j' | ' ')) => {
            form.cycle_effort(1);
        }
        (Row::Effort, KeyCode::Left | KeyCode::Up | KeyCode::Char('h' | 'k')) => {
            form.cycle_effort(-1);
        }
        (Row::Who, KeyCode::Char('m')) => {
            form.model_edit = Some(form.model.clone().unwrap_or_default());
        }
        (Row::Context, KeyCode::Down | KeyCode::Char('j')) => {
            let n = form.items().len();
            if n > 0 {
                form.ctx_cursor = (form.ctx_cursor + 1).min(n - 1);
            }
        }
        (Row::Context, KeyCode::Up | KeyCode::Char('k')) => {
            form.ctx_cursor = form.ctx_cursor.saturating_sub(1);
        }
        (Row::Context, KeyCode::Char('a')) => return Step::Open(add_files(app, form)),
        (Row::Context, KeyCode::Char('d' | 'x') | KeyCode::Delete | KeyCode::Backspace) => {
            let items = form.items();
            let Some(who) = form.who.as_mut() else {
                return Step::Open(Vec::new());
            };
            return Step::Open(
                match who::remove_context(&mut who.selection, &items, form.ctx_cursor) {
                    Ok(()) => form.resolve(),
                    Err(e) => {
                        app.info(e);
                        Vec::new()
                    }
                },
            );
        }
        _ => {}
    }
    Step::Open(Vec::new())
}

/// `a`: the file picker over the project's clone (listed first; the projects too, if not
/// known yet).
fn add_files(app: &mut App, form: &mut ReviewStartForm) -> Vec<Effect> {
    let Some(project) = form.who.as_ref().map(|w| w.project.clone()) else {
        app.info("pull requests of several projects: each uses its defaults");
        return Vec::new();
    };
    if form.entries.is_some() {
        form.picker = Some(FilePicker::default());
        return Vec::new();
    }
    let root = app
        .settings
        .projects
        .as_ref()
        .and_then(|ps| ps.iter().find(|p| p.id == project))
        .map(|p| p.root.clone());
    if let Some(root) = root {
        app.info("listing the project's files…");
        form.root = Some(root.clone());
        vec![Effect::ListFiles { worktree: root }]
    } else {
        app.info("loading the projects… press a again");
        vec![Effect::FetchProjects]
    }
}

/// A click on option `index`: a picker row is checked, a Who entry highlighted.
pub fn click_option(form: &mut ReviewStartForm, index: usize) {
    if form.picker.is_some() {
        let row = form.picker_rows().get(index).map(|s| (*s).to_string());
        if let (Some(picker), Some(row)) = (form.picker.as_mut(), row) {
            picker.cursor = index;
            toggle(&mut picker.checked, &row);
        }
    } else if let Some(who) = form.who.as_mut().filter(|w| w.picker.is_some()) {
        who.picker = Some(index);
    }
}

/// The wheel over the dialog moves the open picker's highlight.
pub fn wheel(form: &mut ReviewStartForm, down: bool) {
    let len = form.picker_rows().len();
    if let Some(picker) = form.picker.as_mut() {
        picker.cursor = if down {
            (picker.cursor + 1).min(len.saturating_sub(1))
        } else {
            picker.cursor.saturating_sub(1)
        };
    } else if let Some(who) = form.who.as_mut() {
        who.wheel(down);
    }
}

// ---- drawing ----

fn label(text: &str, focused: bool) -> Span<'static> {
    let s = Span::from(format!("{text:<8}"));
    if focused { s.bold().yellow() } else { s.dim() }
}

fn preview(form: &ReviewStartForm) -> Line<'static> {
    match &form.preview {
        Preview::None => Line::from("→ each project's defaults".dim()),
        Preview::Pending => Line::from("→ resolving…".dim()),
        Preview::Failed(e) => Line::from(format!("→ cannot resolve: {e}").red()),
        Preview::Ready(r) => Line::from(
            format!(
                "→ profile {} · persona {} · effort {} · {} context item(s)",
                r.profile.as_deref().unwrap_or("none"),
                r.persona.as_deref().unwrap_or("none"),
                REVIEW_EFFORTS[form.shown_effort()],
                r.context.len()
            )
            .dim(),
        ),
    }
}

/// Draws the dialog and returns its clickable parts.
pub fn render(form: &ReviewStartForm, frame: &mut Frame) -> ModalHit {
    let screen = frame.area();
    let width = screen.width.saturating_sub(4).clamp(30, 96);
    let height = screen.height.saturating_sub(2).clamp(8, 16);
    let area = centered(screen, width, height);
    frame.render_widget(Clear, area);
    let picking = form.picker.is_some() || form.who.as_ref().is_some_and(|w| w.picker.is_some());
    let buttons = if picking {
        vec![
            Button::new("enter", "pick", KeyCode::Enter, Style::new().green()),
            Button::new("esc", "back", KeyCode::Esc, Style::new().red()),
        ]
    } else {
        vec![
            Button::new("enter", "start", KeyCode::Enter, Style::new().green()),
            Button::new("tab", "next row", KeyCode::Tab, Style::new().cyan()),
            Button::new("esc", "close", KeyCode::Esc, Style::new().red()),
        ]
    };
    let (bottom, places) = buttons_line(&buttons);
    let block = Block::bordered()
        .title(Line::from(format!(" {} ", form.title)).bold())
        .title_bottom(bottom)
        .border_style(Style::new().yellow());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut hit = ModalHit {
        area,
        options: Vec::new(),
        buttons: button_rects(area, &places),
    };
    if form.picker.is_some() {
        hit.options = render_file_picker(form, frame, inner);
        return hit;
    }
    if let Some(who) = form.who.as_ref().filter(|w| w.picker.is_some()) {
        hit.options = who::render_picker(who, frame, inner);
        return hit;
    }
    let [effort_area, who_area, context_area, preview_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label("effort", form.focus == Row::Effort),
            Span::from(format!("‹ {} ›", REVIEW_EFFORTS[form.shown_effort()])).cyan(),
            Span::from(match (form.resolved_effort(), form.who_profile()) {
                (Some(_), Some(profile)) => format!(" (from profile {profile})"),
                (Some(_), None) => " (resolved)".to_string(),
                _ => String::new(),
            })
            .dim(),
            Span::from(format!(
                "   model {}",
                form.model.as_deref().unwrap_or("default")
            ))
            .dim(),
        ])),
        effort_area,
    );
    let who_focused = form.focus == Row::Who;
    let mut spans = vec![label("who", who_focused)];
    match (&form.model_edit, &form.who) {
        (Some(typed), _) => {
            spans.push(Span::from("model: ").dim());
            spans.push(Span::from(format!("{typed}▏")).yellow());
        }
        (None, Some(who)) => {
            spans.push(Span::from(format!("‹ {} ›", who.label())).cyan());
            if who_focused {
                spans.push(Span::from("  enter: pick · m: model").dim());
            }
        }
        (None, None) => spans.push(Span::from("each project's defaults").dim()),
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), who_area);
    let ctx_focused = form.focus == Row::Context;
    let mut spans = vec![label("context", ctx_focused)];
    spans.extend(who::context_spans(
        &form.items(),
        form.ctx_cursor,
        ctx_focused,
    ));
    frame.render_widget(Paragraph::new(Line::from(spans)), context_area);
    frame.render_widget(Paragraph::new(preview(form)), preview_area);
    hit
}

/// The file picker of `a` over the dialog; returns its clickable rows.
fn render_file_picker(
    form: &ReviewStartForm,
    frame: &mut Frame,
    inner: Rect,
) -> Vec<(Rect, usize)> {
    let Some(picker) = &form.picker else {
        return Vec::new();
    };
    let [query, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::from("files matching: ").dim(),
            Span::from(format!("{}▏", picker.query)).yellow(),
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
