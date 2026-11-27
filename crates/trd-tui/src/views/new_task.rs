//! The new task form (`n` in Tasks): name, project, base, and whether to open the launch
//! form for it once created.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use trd_api::TaskDto;

use crate::app::{App, Modal};
use crate::effect::Effect;
use crate::msg::Resource;
use crate::widgets::ModalHit;
use crate::widgets::modal::{Button, button_rects, buttons_line, centered};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTaskForm {
    pub name: String,
    /// Project name; empty: the project containing trd's working directory.
    pub project: String,
    /// Empty: the project's default branch.
    pub base: String,
    pub launch: bool,
    /// 0 name, 1 project, 2 base, 3 launch.
    pub focus: usize,
    /// The launch form's prompt, prefilled (from an issue); shown as `from`.
    pub prompt: Option<String>,
    /// Where the prompt comes from, e.g. `o/a#12`.
    pub from: Option<String>,
}

const FIELDS: usize = 4;

/// `n`: the form, its project preset to the highlighted task's.
pub fn open(app: &mut App, project: Option<String>) {
    app.modal = Some(Modal::NewTask(NewTaskForm {
        name: String::new(),
        project: project.unwrap_or_default(),
        base: String::new(),
        launch: true,
        focus: 0,
        prompt: None,
        from: None,
    }));
}

pub fn key(app: &mut App, mut form: NewTaskForm, key: KeyEvent) -> Vec<Effect> {
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match key.code {
        KeyCode::Esc => return Vec::new(),
        KeyCode::Enter if form.name.trim().is_empty() => {
            app.error("the task needs a name");
            form.focus = 0;
        }
        KeyCode::Enter => {
            app.info(format!("creating task {}…", form.name.trim()));
            let some = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
            return vec![Effect::CreateTask {
                name: form.name.trim().to_string(),
                project: some(&form.project),
                base: some(&form.base),
                launch: form.launch,
                prompt: form.prompt.clone(),
            }];
        }
        KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % FIELDS,
        KeyCode::BackTab | KeyCode::Up => form.focus = (form.focus + FIELDS - 1) % FIELDS,
        KeyCode::Char(' ') if form.focus == 3 => form.launch = !form.launch,
        KeyCode::Backspace => {
            if let Some(text) = text_mut(&mut form) {
                text.pop();
            }
        }
        KeyCode::Char(c) if plain => {
            if let Some(text) = text_mut(&mut form) {
                text.push(c);
            }
        }
        _ => {}
    }
    app.modal = Some(Modal::NewTask(form));
    Vec::new()
}

fn text_mut(form: &mut NewTaskForm) -> Option<&mut String> {
    match form.focus {
        0 => Some(&mut form.name),
        1 => Some(&mut form.project),
        2 => Some(&mut form.base),
        _ => None,
    }
}

/// The task was created: refresh the list, and open the launch form if asked.
pub fn on_created(
    app: &mut App,
    task: &TaskDto,
    launch: bool,
    prompt: Option<String>,
) -> Vec<Effect> {
    app.info(format!(
        "created task {} on branch {}",
        task.slug, task.branch
    ));
    let mut effects = app.request(&[Resource::Tasks]);
    if launch {
        effects.extend(super::launch::open_with_prompt(
            app,
            task,
            prompt.unwrap_or_default(),
        ));
    }
    effects
}

pub fn render(form: &NewTaskForm, frame: &mut Frame) -> ModalHit {
    let height = if form.from.is_some() { 9 } else { 8 };
    let area = centered(frame.area(), 64, height);
    frame.render_widget(Clear, area);
    let field = |i: usize, label: &str, value: &str, placeholder: &str| {
        let focused = form.focus == i;
        let mut spans = vec![if focused {
            Span::from(format!("{label:<9}")).bold().yellow()
        } else {
            Span::from(format!("{label:<9}")).dim()
        }];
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
    let launch = Line::from(vec![
        if form.focus == 3 {
            Span::from(format!("{:<9}", "launch")).bold().yellow()
        } else {
            Span::from(format!("{:<9}", "launch")).dim()
        },
        Span::from(format!("{check} open the launch form when created (space)")),
    ]);
    let mut lines = vec![
        field(0, "name", &form.name, "what the task is, e.g. Fix login"),
        field(
            1,
            "project",
            &form.project,
            "the project trd was started in",
        ),
        field(2, "base", &form.base, "the project's default branch"),
        launch,
    ];
    if let Some(from) = &form.from {
        lines.push(Line::from(vec![
            Span::from(format!("{:<9}", "prompt")).dim(),
            Span::from(format!("prefilled from {from}")).cyan(),
        ]));
    }
    let (hint, places) = buttons_line(&[
        Button::new("enter", "create", KeyCode::Enter, Style::new().green()),
        Button::new("tab", "next", KeyCode::Tab, Style::new().cyan()),
        Button::new("esc", "cancel", KeyCode::Esc, Style::new().red()),
    ]);
    let block = Block::bordered()
        .title(Line::from(" New task ").bold())
        .title_bottom(hint)
        .border_style(Style::new().yellow());
    frame.render_widget(Paragraph::new(lines).block(block), area);
    ModalHit {
        area,
        options: Vec::new(),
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

    #[test]
    fn n_creates_a_task_in_the_selected_tasks_project_then_opens_the_launch_form() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        assert!(matches!(&app.modal, Some(Modal::NewTask(f)) if f.project == "trd"));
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
                project: Some("trd".into()),
                base: Some("dev".into()),
                launch: true,
                prompt: None,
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
            }),
        );
        assert!(fx.contains(&Effect::Fetch(Resource::Tasks)), "{fx:?}");
        assert!(fx.contains(&Effect::ListFiles {
            worktree: "/wt/fix-it".into()
        }));
        assert!(matches!(&app.modal, Some(Modal::Launch(f)) if f.slug == "fix-it"));
    }

    #[test]
    fn space_on_launch_unchecks_it_and_esc_cancels() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('n'));
        type_text(&mut app, "x");
        for _ in 0..3 {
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
}
