//! The new task form (`n` in Tasks, `l` on a milestone issue): name, project, base,
//! priority, and whether to open the launch form for it once created.
//!
//! The base cycles with `space`: the project's default branch, `auto` (the agent picks one;
//! its pick and reason are filled in and stay editable), or a typed branch. Creating waits
//! while the agent is being asked.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use vett_api::{ErrorBody, SuggestBaseDto, TaskDto};

use crate::app::{App, Modal};
use crate::effect::Effect;
use crate::msg::Resource;
use crate::widgets::ModalHit;
use crate::widgets::modal::{Button, button_rects, buttons_line, centered};

/// Where the base comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BaseMode {
    /// The project's default branch.
    #[default]
    Default,
    /// The agent picks it (`base` holds its pick once it answered).
    Auto,
    /// The branch typed in `base`.
    Typed,
    /// Fetched PR head commit (`refs/pull/<pr>/head`).
    PullRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTaskForm {
    pub name: String,
    /// Project name; empty: the project containing vett's working directory.
    pub project: String,
    /// The branch (typed, or the agent's pick); unused with [`BaseMode::Default`].
    pub base: String,
    pub base_mode: BaseMode,
    /// When the agent was asked, while it has not answered.
    pub suggesting: Option<Instant>,
    /// The agent's reason for its pick (or why there is none).
    pub reason: Option<String>,
    /// `urgent`, `high`, `normal` (default) or `low`; `space`, `+` and `-` change it.
    pub priority: String,
    pub launch: bool,
    /// 0 name, 1 project, 2 base, 3 priority, 4 launch.
    pub focus: usize,
    /// The launch form's prompt, prefilled (from an issue); shown as `from`.
    pub prompt: Option<String>,
    /// Where the prompt comes from, e.g. `o/a#12`.
    pub from: Option<String>,
    /// The issue the task is for (`owner/name`, number): context for the agent.
    pub issue: Option<(String, u64)>,
    /// Pull request number when started from the PRs tab; fetches `refs/pull/<pr>/head`.
    pub pr: Option<u64>,
}

impl NewTaskForm {
    pub fn new(name: String, project: String) -> Self {
        Self {
            name,
            project,
            base: String::new(),
            base_mode: BaseMode::Default,
            suggesting: None,
            reason: None,
            priority: "normal".to_string(),
            launch: true,
            focus: 0,
            prompt: None,
            from: None,
            issue: None,
            pr: None,
        }
    }

    fn project_opt(&self) -> Option<String> {
        some(&self.project)
    }

    /// Asks the agent (again): clears the base and returns the effect.
    fn start_suggesting(&mut self, now: Instant) -> Effect {
        self.base_mode = BaseMode::Auto;
        self.base.clear();
        self.reason = None;
        self.suggesting = Some(now);
        Effect::SuggestBase {
            project: self.project_opt(),
            issue: self.issue.clone(),
        }
    }

    /// `space` on the base: default → auto → typed → (PR head if from PR) → default.
    fn cycle_base(&mut self, now: Instant) -> Option<Effect> {
        match self.base_mode {
            BaseMode::Default => return Some(self.start_suggesting(now)),
            BaseMode::Auto => {
                // The pick (if any) stays as the typed branch's start.
                self.base_mode = BaseMode::Typed;
                self.suggesting = None;
                self.reason = None;
            }
            BaseMode::Typed if self.pr.is_some() => {
                self.base_mode = BaseMode::PullRequest;
                self.base.clear();
            }
            BaseMode::Typed | BaseMode::PullRequest => {
                self.base_mode = BaseMode::Default;
                self.base.clear();
            }
        }
        None
    }
}

const FIELDS: usize = 5;
/// Focus index of the priority and launch fields.
const PRIORITY: usize = 3;
const LAUNCH: usize = 4;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn some(s: &str) -> Option<String> {
    (!s.trim().is_empty()).then(|| s.trim().to_string())
}

/// `n`: the form, its project preset to the highlighted task's.
pub fn open(app: &mut App, project: Option<String>) {
    app.modal = Some(Modal::NewTask(NewTaskForm::new(
        String::new(),
        project.unwrap_or_default(),
    )));
}

/// Shows `form`; a form set to auto without a pick asks the agent now.
pub fn show(app: &mut App, mut form: NewTaskForm) -> Vec<Effect> {
    let mut effects = Vec::new();
    if form.base_mode == BaseMode::Auto && form.base.is_empty() && form.suggesting.is_none() {
        effects.push(form.start_suggesting(app.now));
    }
    app.modal = Some(Modal::NewTask(form));
    effects
}

pub fn key(app: &mut App, mut form: NewTaskForm, key: KeyEvent) -> Vec<Effect> {
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let mut effects = Vec::new();
    match key.code {
        KeyCode::Esc => return Vec::new(),
        KeyCode::Enter if form.name.trim().is_empty() => {
            app.error("the task needs a name");
            form.focus = 0;
        }
        KeyCode::Enter if form.suggesting.is_some() => {
            app.error("the agent is still picking the base; wait, or press space on it to stop");
            form.focus = 2;
        }
        KeyCode::Enter => {
            app.info(format!("creating task {}…", form.name.trim()));
            if form.issue.is_some() {
                app.milestones.auto_base.insert(
                    form.project.trim().to_string(),
                    form.base_mode == BaseMode::Auto,
                );
            }
            let (base, pr) = match form.base_mode {
                BaseMode::Default => (None, None),
                BaseMode::PullRequest => (some(&form.base), form.pr),
                BaseMode::Auto | BaseMode::Typed => (some(&form.base), None),
            };
            return vec![Effect::CreateTask {
                name: form.name.trim().to_string(),
                project: form.project_opt(),
                base,
                priority: form.priority.clone(),
                launch: form.launch,
                prompt: form.prompt.clone(),
                issue: form.issue.as_ref().map(|(_, number)| *number),
                pr,
            }];
        }
        KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % FIELDS,
        KeyCode::BackTab | KeyCode::Up => form.focus = (form.focus + FIELDS - 1) % FIELDS,
        KeyCode::Char(' ') if form.focus == LAUNCH => form.launch = !form.launch,
        KeyCode::Char(' ' | '-') if form.focus == PRIORITY => {
            form.priority = super::tasks::step_priority(&form.priority, false).to_string();
        }
        KeyCode::Char('+') if form.focus == PRIORITY => {
            form.priority = super::tasks::step_priority(&form.priority, true).to_string();
        }
        KeyCode::Char(' ') if form.focus == 2 => effects.extend(form.cycle_base(app.now)),
        KeyCode::Backspace => {
            if let Some(text) = text_mut(&mut form) {
                text.pop();
            }
        }
        KeyCode::Char(c) if plain => {
            if form.focus == 2 {
                if form.base_mode == BaseMode::PullRequest {
                    form.base.clear();
                    form.base_mode = BaseMode::Typed;
                } else if form.base_mode == BaseMode::Default {
                    form.base_mode = BaseMode::Typed;
                }
            }
            if let Some(text) = text_mut(&mut form) {
                text.push(c);
            }
        }
        _ => {}
    }
    app.modal = Some(Modal::NewTask(form));
    effects
}

/// The text the focused field edits; none while the agent is being asked.
fn text_mut(form: &mut NewTaskForm) -> Option<&mut String> {
    match form.focus {
        0 => Some(&mut form.name),
        1 => Some(&mut form.project),
        2 if form.suggesting.is_none() => Some(&mut form.base),
        _ => None,
    }
}

/// The agent answered for `project`: fills in its pick, if the form still waits for it.
pub fn on_suggested(
    app: &mut App,
    project: Option<&str>,
    result: Result<SuggestBaseDto, ErrorBody>,
) -> Vec<Effect> {
    let Some(Modal::NewTask(form)) = app.modal.as_mut() else {
        return Vec::new();
    };
    if form.suggesting.is_none()
        || form.base_mode != BaseMode::Auto
        || form.project_opt().as_deref() != project
    {
        return Vec::new();
    }
    form.suggesting = None;
    match result {
        Ok(s) => {
            form.base = s.base;
            form.reason = Some(s.reason);
        }
        Err(e) => {
            let why = crate::msg::describe(&e);
            form.base.clear();
            form.reason = Some(format!("no suggestion ({why}); the default branch is used"));
            app.error(format!("cannot suggest a base: {why}"));
        }
    }
    Vec::new()
}

/// A click on field row `index`: focuses it; on the focused base it cycles, on launch it
/// toggles.
pub fn click_option(app: &mut App, index: usize) -> Vec<Effect> {
    let now = app.now;
    let Some(Modal::NewTask(form)) = app.modal.as_mut() else {
        return Vec::new();
    };
    let mut effects = Vec::new();
    match index {
        2 if form.focus == 2 => effects.extend(form.cycle_base(now)),
        PRIORITY if form.focus == PRIORITY => {
            form.priority = super::tasks::step_priority(&form.priority, false).to_string();
        }
        LAUNCH => form.launch = !form.launch,
        _ => {}
    }
    form.focus = index.min(FIELDS - 1);
    effects
}

/// The task was created: refresh the list, and open the launch form if asked.
pub fn on_created(
    app: &mut App,
    task: &TaskDto,
    launch: bool,
    prompt: Option<String>,
    untrusted: bool,
) -> Vec<Effect> {
    app.info(format!(
        "created task {} on branch {} (from {})",
        task.slug, task.branch, task.base
    ));
    let mut effects = app.request(&[Resource::Tasks]);
    if launch {
        effects.extend(super::launch::open_with_prompt(
            app,
            task,
            prompt.unwrap_or_default(),
        ));
        if untrusted {
            super::launch::start_untrusted(app);
        }
    }
    effects
}

fn label(text: &str, focused: bool) -> Span<'static> {
    let s = Span::from(format!("{text:<9}"));
    if focused { s.bold().yellow() } else { s.dim() }
}

fn base_line(form: &NewTaskForm, now: Instant) -> Line<'static> {
    let focused = form.focus == 2;
    let mut spans = vec![label("base", focused)];
    match (form.base_mode, form.suggesting) {
        (BaseMode::Auto, Some(since)) => {
            let i = (now.saturating_duration_since(since).as_millis() / 100) as usize;
            spans.push(Span::from(format!("{} ", SPINNER[i % SPINNER.len()])).yellow());
            spans.push(Span::from("auto: the agent is picking a branch…").dim());
        }
        (BaseMode::Default, _) => {
            spans.push(Span::from("default branch").dim());
            if focused {
                spans.push(Span::from("▏"));
            }
        }
        (BaseMode::PullRequest, _) => {
            let n = form.pr.unwrap_or_default();
            spans.push(Span::from(format!("PR #{n} head (fetches refs/pull/{n}/head)")).cyan());
        }
        (mode, _) => {
            if form.base.is_empty() && !focused {
                spans.push(
                    Span::from(if mode == BaseMode::Auto {
                        "the project's default branch"
                    } else {
                        "type a branch"
                    })
                    .dim(),
                );
            } else {
                spans.push(Span::from(form.base.clone()));
            }
            if focused {
                spans.push(Span::from("▏"));
            }
            if mode == BaseMode::Auto {
                spans.push(Span::from("  auto").cyan());
            }
        }
    }
    if focused {
        spans.push(Span::from("  space: default / auto / branch").dim());
    }
    Line::from(spans)
}

pub fn render(form: &NewTaskForm, frame: &mut Frame, now: Instant) -> ModalHit {
    let reason = form
        .reason
        .as_ref()
        .filter(|_| form.base_mode == BaseMode::Auto);
    let height = 9 + u16::from(form.from.is_some()) + u16::from(reason.is_some());
    let area = centered(frame.area(), 72, height);
    frame.render_widget(Clear, area);
    let field = |i: usize, name: &str, value: &str, placeholder: &str| {
        let focused = form.focus == i;
        let mut spans = vec![label(name, focused)];
        if value.is_empty() && !focused {
            spans.push(Span::from(placeholder.to_string()).dim());
        } else {
            spans.push(Span::from(value.to_string()));
        }
        if focused {
            spans.push(Span::from("▏"));
        }
        Line::from(spans)
    };
    let check = if form.launch { "[x]" } else { "[ ]" };
    let priority = Line::from(vec![
        label("priority", form.focus == PRIORITY),
        super::tasks::priority_span(&form.priority),
        Span::from(format!(" {}", form.priority)),
        Span::from(if form.focus == PRIORITY {
            "  +/-: raise / lower"
        } else {
            ""
        })
        .dim(),
    ]);
    let launch = Line::from(vec![
        label("launch", form.focus == LAUNCH),
        Span::from(format!("{check} open the launch form when created (space)")),
    ]);
    let mut lines = vec![
        field(0, "name", &form.name, "what the task is, e.g. Fix login"),
        field(
            1,
            "project",
            &form.project,
            "the project vett was started in",
        ),
        base_line(form, now),
    ];
    // Field rows, for clicks: (row within the box, field).
    let mut rows = vec![(0, 0), (1, 1), (2, 2)];
    if let Some(reason) = reason {
        lines.push(Line::from(vec![
            Span::from(" ".repeat(9)),
            Span::from(reason.clone()).dim().italic(),
        ]));
    }
    rows.push((u16::try_from(lines.len()).unwrap_or(u16::MAX), PRIORITY));
    lines.push(priority);
    rows.push((u16::try_from(lines.len()).unwrap_or(u16::MAX), LAUNCH));
    lines.push(launch);
    if let Some(from) = &form.from {
        lines.push(Line::from(vec![
            Span::from(format!("{:<9}", "prompt")).dim(),
            Span::from(format!("prefilled from {from}")).cyan(),
        ]));
    }
    let mut buttons = vec![
        Button::new("enter", "create", KeyCode::Enter, Style::new().green()),
        Button::new("tab", "next", KeyCode::Tab, Style::new().cyan()),
    ];
    if form.focus == 2 {
        buttons.push(Button::new(
            "space",
            "base",
            KeyCode::Char(' '),
            Style::new().cyan(),
        ));
    }
    buttons.push(Button::new(
        "esc",
        "cancel",
        KeyCode::Esc,
        Style::new().red(),
    ));
    let (hint, places) = buttons_line(&buttons);
    let block = Block::bordered()
        .title(Line::from(" New task ").bold())
        .title_bottom(hint)
        .border_style(Style::new().yellow());
    frame.render_widget(Paragraph::new(lines).block(block), area);
    let inner_width = area.width.saturating_sub(2);
    let options = rows
        .into_iter()
        .filter(|(row, _)| row + 2 < area.height)
        .map(|(row, i)| (Rect::new(area.x + 1, area.y + 1 + row, inner_width, 1), i))
        .collect();
    ModalHit {
        area,
        options,
        buttons: button_rects(area, &places),
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{Modal, update};
    use crate::effect::Effect;
    use crate::msg::{Done, Msg, Resource};
    use crate::testutil::*;
    use crossterm::event::KeyCode;
    use vett_launch::Mode;

    #[test]
    fn n_creates_a_task_in_the_selected_tasks_project_then_opens_the_launch_form() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        assert!(matches!(&app.modal, Some(Modal::NewTask(f)) if f.project == "vett"));
        assert!(render(&app, 100, 20).contains("New task"));
        // enter without a name does nothing but say so.
        assert_eq!(update(&mut app, code(KeyCode::Enter)), Vec::<Effect>::new());
        type_text(&mut app, "Fix it");
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, code(KeyCode::Tab));
        type_text(&mut app, "dev");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&Effect::CreateTask {
                name: "Fix it".into(),
                project: Some("vett".into()),
                base: Some("dev".into()),
                priority: "normal".into(),
                launch: true,
                prompt: None,
                issue: None,
                pr: None,
            }),
            "{fx:?}"
        );
        assert_eq!(app.modal, None);
        let fx = update(
            &mut app,
            Msg::Done(Done::TaskCreated {
                task: Box::new(task("fix-it", "planned")),
                launch: true,
                prompt: None,
                untrusted: false,
            }),
        );
        assert!(fx.contains(&Effect::Fetch(Resource::Tasks)), "{fx:?}");
        assert!(fx.contains(&Effect::ListFiles {
            worktree: "/wt/fix-it".into()
        }));
        assert!(matches!(&app.modal, Some(Modal::Launch(f)) if f.slug == "fix-it"));
    }

    #[test]
    fn a_task_from_a_pr_head_opens_the_launch_form_locked_to_default_mode() {
        let mut app = app();
        update(
            &mut app,
            Msg::Done(Done::TaskCreated {
                task: Box::new(task("fix-pr", "planned")),
                launch: true,
                prompt: None,
                untrusted: true,
            }),
        );
        let Some(Modal::Launch(form)) = &app.modal else {
            panic!("no launch form: {:?}", app.modal);
        };
        assert_eq!(form.mode, Mode::Default);
        assert!(
            form.touched.mode,
            "the project's profile must not replace it"
        );
    }

    #[test]
    fn space_on_launch_unchecks_it_and_esc_cancels() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        type_text(&mut app, "x");
        for _ in 0..4 {
            update(&mut app, code(KeyCode::Tab));
        }
        update(&mut app, key(' '));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::CreateTask {
                launch: false,
                project: Some(_),
                base: None,
                ..
            }
        )));
        update(&mut app, key('n'));
        update(&mut app, code(KeyCode::Esc));
        assert_eq!(app.modal, None);
    }

    fn form(app: &crate::app::App) -> &super::NewTaskForm {
        let Some(Modal::NewTask(f)) = &app.modal else {
            panic!("no form: {:?}", app.modal);
        };
        f
    }

    #[test]
    fn space_on_the_base_asks_the_agent_and_create_waits_for_it() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        type_text(&mut app, "Fix it");
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, code(KeyCode::Tab));
        assert!(render(&app, 100, 20).contains("default branch"));
        let fx = update(&mut app, key(' '));
        assert_eq!(
            fx,
            [Effect::SuggestBase {
                project: Some("vett".into()),
                issue: None,
            }]
        );
        assert_eq!(form(&app).base_mode, super::BaseMode::Auto);
        // Typing does nothing, and enter does not create, while the agent is asked.
        type_text(&mut app, "x");
        assert_eq!(form(&app).base, "");
        assert_eq!(update(&mut app, code(KeyCode::Enter)), Vec::<Effect>::new());
        assert!(render(&app, 100, 20).contains("the agent is picking"));
        // An answer for another project is not this form's.
        update(
            &mut app,
            Msg::BaseSuggested {
                project: Some("other".into()),
                result: Ok(dto("nope")),
            },
        );
        assert!(form(&app).suggesting.is_some());
        update(
            &mut app,
            Msg::BaseSuggested {
                project: Some("vett".into()),
                result: Ok(dto("release/2.1")),
            },
        );
        assert_eq!(form(&app).base, "release/2.1");
        let screen = render(&app, 100, 20);
        assert!(screen.contains("because it is"), "{screen}");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::CreateTask { base: Some(b), .. } if b == "release/2.1"
            )),
            "{fx:?}"
        );
        // Not from an issue: nothing is remembered.
        assert!(
            app.milestones.auto_base.is_empty(),
            "{:?}",
            app.milestones.auto_base
        );
    }

    fn dto(base: &str) -> vett_api::SuggestBaseDto {
        vett_api::SuggestBaseDto {
            base: base.into(),
            reason: "because it is".into(),
            default_branch: "main".into(),
        }
    }

    #[test]
    fn a_failed_suggestion_falls_back_to_the_default_branch() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        type_text(&mut app, "x");
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, key(' '));
        update(
            &mut app,
            Msg::BaseSuggested {
                project: Some("vett".into()),
                result: Err(vett_api::ErrorBody::new(
                    vett_api::ErrorCode::DependencyMissing,
                    "no claude",
                )),
            },
        );
        assert!(form(&app).reason.as_deref().unwrap().contains("no claude"));
        assert!(app.status.as_ref().unwrap().error);
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::CreateTask { base: None, .. })),
            "{fx:?}"
        );
    }

    #[test]
    fn clicks_focus_fields_cycle_the_base_and_toggle_launch() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        let buf = render_buffer(&app, 100, 20);
        let (x, y) = find_text(&buf, "base").unwrap();
        assert!(
            update(&mut app, click(x, y)).is_empty(),
            "the first click focuses"
        );
        assert_eq!(form(&app).focus, 2);
        let buf = render_buffer(&app, 100, 20);
        assert!(find_text(&buf, "space: default / auto / branch").is_some());
        let fx = update(&mut app, click(x, y));
        assert!(
            matches!(fx.as_slice(), [Effect::SuggestBase { .. }]),
            "{fx:?}"
        );
        let buf = render_buffer(&app, 100, 20);
        let (x, y) = find_text(&buf, "[x] open the launch form").unwrap();
        update(&mut app, click(x, y));
        assert!(!form(&app).launch);
        assert_eq!(form(&app).focus, 4);
    }

    #[test]
    fn the_priority_field_raises_and_lowers_and_is_sent() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        type_text(&mut app, "Hotfix");
        for _ in 0..3 {
            update(&mut app, code(KeyCode::Tab));
        }
        assert!(render(&app, 100, 20).contains("normal"));
        update(&mut app, key('+'));
        update(&mut app, key('+'));
        update(&mut app, key('+'));
        assert_eq!(form(&app).priority, "urgent", "stops at urgent");
        update(&mut app, key('-'));
        assert_eq!(form(&app).priority, "high");
        let screen = render(&app, 100, 20);
        assert!(screen.contains("! high"), "{screen}");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::CreateTask { priority, .. } if priority == "high"
            )),
            "{fx:?}"
        );
    }
}
