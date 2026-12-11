//! The pull request and issue forms: `p` in Tasks opens a task's pull request; `I` in
//! Milestones (prefilled with the milestone) and PRs, and `i` on a comment of a review
//! draft, open an issue.
//!
//! The agent drafts first (the form waits); then the title is edited inline and the body in
//! `$EDITOR` (`ctrl-e`, or enter on it). Issues pick their milestone, labels and board
//! status among the ones that exist. Enter shows everything for a last `y`; only then is the
//! branch pushed and the pull request or issue created. After an issue, `l` launches a task
//! for it.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use vett_api::{
    BoardDto, CreateIssueReq, CreatePrReq, ErrorBody, ForgeItemDto, IssueCreatedDto, IssueDraftDto,
    IssueDraftReq, ItemKindDto, ItemStateDto, LabelDto, LinkedIssueDto, MilestoneDto, PrCreatedDto,
    PrDraftDto, PrDraftReq, ReviewFindingRef, TaskDto,
};

use crate::app::{App, Modal};
use crate::effect::{EditTarget, Effect};
use crate::msg::{Resource, describe};
use crate::widgets::ModalHit;
use crate::widgets::modal::{Button, button_rects, buttons_line, centered};

/// What [`Effect::Author`] asks the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorCall {
    DraftPr {
        task: String,
        project: String,
        req: PrDraftReq,
    },
    CreatePr {
        task: String,
        project: String,
        req: CreatePrReq,
    },
    DraftIssue(IssueDraftReq),
    CreateIssue(CreateIssueReq),
    /// The milestones, labels and board of `repo` (`owner/name`), for the pickers.
    Choices {
        repo: String,
    },
}

/// The daemon's answer to an [`AuthorCall`] of form `session`.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthorReply {
    PrDrafted(Result<Box<PrDraftDto>, ErrorBody>),
    PrCreated(Result<Box<PrCreatedDto>, ErrorBody>),
    IssueDrafted(Result<Box<IssueDraftDto>, ErrorBody>),
    IssueCreated(Result<Box<IssueCreatedDto>, ErrorBody>),
    Choices {
        milestones: Result<Vec<MilestoneDto>, ErrorBody>,
        labels: Result<Vec<LabelDto>, ErrorBody>,
        board: Result<BoardDto, ErrorBody>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Pr {
        task_id: String,
        slug: String,
        project_id: String,
        repo: String,
        base: String,
        head: String,
        draft: bool,
        issue: Option<LinkedIssueDto>,
        /// Copy the linked issue's milestone and labels.
        copy: bool,
    },
    Issue {
        /// `owner/name` (the daemon resolves it to the project).
        repo: String,
        source: Option<ReviewFindingRef>,
        /// Where the draft came from, as the daemon says.
        from: Option<String>,
        milestone: Option<String>,
        labels: Vec<String>,
        status: Option<String>,
        milestones: Vec<String>,
        all_labels: Vec<String>,
        statuses: Vec<String>,
        board: Option<String>,
        /// Over `all_labels`.
        label_cursor: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// Issues only: a rough description for the agent (empty: write it yourself).
    Describe,
    /// The agent is drafting.
    Drafting(Instant),
    Editing,
    /// The last look before creating.
    Confirm,
    Creating(Instant),
    Created {
        number: u64,
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorForm {
    pub session: u64,
    pub kind: Kind,
    pub stage: Stage,
    pub title: String,
    pub body: String,
    pub description: String,
    pub focus: usize,
}

impl AuthorForm {
    fn fields(&self) -> usize {
        match self.kind {
            Kind::Pr { .. } => 4,
            Kind::Issue { .. } => 5,
        }
    }

    fn noun(&self) -> &'static str {
        match self.kind {
            Kind::Pr { .. } => "pull request",
            Kind::Issue { .. } => "issue",
        }
    }
}

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn next_session(app: &mut App) -> u64 {
    app.author_seq += 1;
    app.author_seq
}

/// `p` on a task: the agent drafts its pull request.
pub fn open_pr(app: &mut App, task: &TaskDto) -> Vec<Effect> {
    let session = next_session(app);
    app.modal = Some(Modal::Author(Box::new(AuthorForm {
        session,
        kind: Kind::Pr {
            task_id: task.id.clone(),
            slug: task.slug.clone(),
            project_id: task.project_id.clone(),
            repo: task.repo.clone(),
            base: task.base.clone(),
            head: task.branch.clone(),
            draft: false,
            issue: None,
            copy: true,
        },
        stage: Stage::Drafting(app.now),
        title: String::new(),
        body: String::new(),
        description: String::new(),
        focus: 0,
    })));
    app.info(format!("drafting the pull request of {}…", task.slug));
    vec![Effect::Author {
        session,
        call: AuthorCall::DraftPr {
            task: task.id.clone(),
            project: task.project_id.clone(),
            req: PrDraftReq::default(),
        },
    }]
}

/// A new issue in `repo`: `milestone` preselected; from a review comment, the agent
/// drafts it right away, else it asks for a rough description first.
pub fn open_issue(
    app: &mut App,
    repo: &str,
    milestone: Option<String>,
    source: Option<ReviewFindingRef>,
) -> Vec<Effect> {
    let session = next_session(app);
    let drafting = source.is_some();
    let form = AuthorForm {
        session,
        kind: Kind::Issue {
            repo: repo.to_string(),
            source: source.clone(),
            from: None,
            milestone: milestone.clone(),
            labels: Vec::new(),
            status: None,
            milestones: milestone.iter().cloned().collect(),
            all_labels: Vec::new(),
            statuses: Vec::new(),
            board: None,
            label_cursor: 0,
        },
        stage: if drafting {
            Stage::Drafting(app.now)
        } else {
            Stage::Describe
        },
        title: String::new(),
        body: String::new(),
        description: String::new(),
        focus: 0,
    };
    app.modal = Some(Modal::Author(Box::new(form)));
    let mut effects = vec![Effect::Author {
        session,
        call: AuthorCall::Choices {
            repo: repo.to_string(),
        },
    }];
    if drafting {
        effects.push(Effect::Author {
            session,
            call: AuthorCall::DraftIssue(IssueDraftReq {
                project: Some(repo.to_string()),
                from_review: source,
                milestone,
                ..IssueDraftReq::default()
            }),
        });
    }
    effects
}

fn put(app: &mut App, form: AuthorForm) {
    app.modal = Some(Modal::Author(Box::new(form)));
}

pub fn key(app: &mut App, mut form: Box<AuthorForm>, key: KeyEvent) -> Vec<Effect> {
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let session = form.session;
    match form.stage.clone() {
        Stage::Describe => match key.code {
            KeyCode::Esc => return Vec::new(),
            KeyCode::Enter => {
                let description = form.description.trim().to_string();
                if description.is_empty() {
                    form.stage = Stage::Editing;
                    put(app, *form);
                    return Vec::new();
                }
                let Kind::Issue {
                    repo, milestone, ..
                } = &form.kind
                else {
                    return Vec::new();
                };
                let call = AuthorCall::DraftIssue(IssueDraftReq {
                    project: Some(repo.clone()),
                    description: Some(description),
                    milestone: milestone.clone(),
                    ..IssueDraftReq::default()
                });
                form.stage = Stage::Drafting(app.now);
                put(app, *form);
                return vec![Effect::Author { session, call }];
            }
            KeyCode::Backspace => {
                form.description.pop();
            }
            KeyCode::Char('j') if ctrl => form.description.push('\n'),
            KeyCode::Char(c) if plain => form.description.push(c),
            _ => {}
        },
        Stage::Drafting(_) | Stage::Creating(_) => {
            if key.code == KeyCode::Esc && matches!(form.stage, Stage::Drafting(_)) {
                app.info("stopped waiting for the draft");
                return Vec::new();
            }
            app.info(format!("wait: the {} is on its way…", form.noun()));
        }
        Stage::Editing => return editing_key(app, form, key, plain, ctrl),
        Stage::Confirm => match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                let call = create_call(&form);
                form.stage = Stage::Creating(app.now);
                app.info(format!("creating the {}…", form.noun()));
                put(app, *form);
                return vec![Effect::Author { session, call }];
            }
            KeyCode::Char('n') | KeyCode::Esc => form.stage = Stage::Editing,
            _ => {}
        },
        Stage::Created { number, url } => match key.code {
            KeyCode::Char('o') => {
                put(app, *form);
                return vec![Effect::OpenUrl(url)];
            }
            KeyCode::Char('l') if matches!(form.kind, Kind::Issue { .. }) => {
                let Kind::Issue { repo, .. } = &form.kind else {
                    return Vec::new();
                };
                let issue = ForgeItemDto {
                    repo: repo.clone(),
                    kind: ItemKindDto::Issue,
                    number,
                    title: form.title.clone(),
                    author: String::new(),
                    state: ItemStateDto::Open,
                    url,
                    milestone: None,
                    labels: Vec::new(),
                    updated_at: String::new(),
                    body: form.body.clone(),
                    linked_prs: Vec::new(),
                    board_status: None,
                    parent: None,
                    blocked_by: Vec::new(),
                };
                app.modal = None;
                return super::milestones::launch_issue(app, &issue.repo.clone(), &issue);
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => return Vec::new(),
            _ => {}
        },
    }
    put(app, *form);
    Vec::new()
}

fn editing_key(
    app: &mut App,
    mut form: Box<AuthorForm>,
    key: KeyEvent,
    plain: bool,
    ctrl: bool,
) -> Vec<Effect> {
    let fields = form.fields();
    let edit_body = |form: &AuthorForm| Effect::Edit {
        initial: form.body.clone(),
        suffix: ".md".to_string(),
        target: EditTarget::AuthorBody {
            session: form.session,
        },
    };
    match key.code {
        KeyCode::Esc => return Vec::new(),
        KeyCode::Char('e') if ctrl => {
            let effect = edit_body(&form);
            put(app, *form);
            return vec![effect];
        }
        KeyCode::Enter if form.focus == 1 => {
            let effect = edit_body(&form);
            put(app, *form);
            return vec![effect];
        }
        KeyCode::Enter if form.title.trim().is_empty() => {
            app.error(format!("the {} needs a title", form.noun()));
            form.focus = 0;
        }
        KeyCode::Enter => form.stage = Stage::Confirm,
        KeyCode::Tab | KeyCode::Down => form.focus = (form.focus + 1) % fields,
        KeyCode::BackTab | KeyCode::Up => form.focus = (form.focus + fields - 1) % fields,
        KeyCode::Left | KeyCode::Right if form.focus == 3 => {
            if let Kind::Issue {
                all_labels,
                label_cursor,
                ..
            } = &mut form.kind
                && !all_labels.is_empty()
            {
                let n = all_labels.len();
                *label_cursor = if key.code == KeyCode::Left {
                    (*label_cursor + n - 1) % n
                } else {
                    (*label_cursor + 1) % n
                };
            }
        }
        KeyCode::Char(' ') if form.focus >= 2 => toggle(&mut form),
        KeyCode::Backspace if form.focus == 0 => {
            form.title.pop();
        }
        KeyCode::Char(c) if plain && form.focus == 0 => form.title.push(c),
        _ => {}
    }
    put(app, *form);
    Vec::new()
}

/// `space` on fields 2..: toggles or cycles among what exists.
fn toggle(form: &mut AuthorForm) {
    let focus = form.focus;
    match &mut form.kind {
        Kind::Pr { draft, .. } if focus == 2 => *draft = !*draft,
        Kind::Pr { copy, .. } => *copy = !*copy,
        Kind::Issue {
            milestone,
            milestones,
            ..
        } if focus == 2 => *milestone = cycle(milestone.as_deref(), milestones),
        Kind::Issue {
            labels,
            all_labels,
            label_cursor,
            ..
        } if focus == 3 => {
            if let Some(name) = all_labels.get(*label_cursor) {
                if let Some(i) = labels.iter().position(|l| l == name) {
                    labels.remove(i);
                } else {
                    labels.push(name.clone());
                }
            }
        }
        Kind::Issue {
            status, statuses, ..
        } => *status = cycle(status.as_deref(), statuses),
    }
}

/// None → the first option → … → the last → none.
fn cycle(current: Option<&str>, options: &[String]) -> Option<String> {
    let next = match current.and_then(|c| options.iter().position(|o| o == c)) {
        None => 0,
        Some(i) => i + 1,
    };
    options.get(next).cloned()
}

fn create_call(form: &AuthorForm) -> AuthorCall {
    let title = form.title.trim().to_string();
    let body = form.body.trim().to_string();
    match &form.kind {
        Kind::Pr {
            task_id,
            project_id,
            base,
            draft,
            issue,
            copy,
            ..
        } => {
            let copied = issue.as_ref().filter(|_| *copy);
            AuthorCall::CreatePr {
                task: task_id.clone(),
                project: project_id.clone(),
                req: CreatePrReq {
                    base: Some(base.clone()),
                    title,
                    body,
                    draft: *draft,
                    milestone: copied.and_then(|i| i.milestone.clone()),
                    labels: copied.map(|i| i.labels.clone()).unwrap_or_default(),
                },
            }
        }
        Kind::Issue {
            repo,
            milestone,
            labels,
            status,
            ..
        } => AuthorCall::CreateIssue(CreateIssueReq {
            project: Some(repo.clone()),
            cwd: None,
            title,
            body,
            milestone: milestone.clone(),
            labels: labels.clone(),
            status: status.clone(),
            ..CreateIssueReq::default()
        }),
    }
}

/// The edited body of form `session`.
pub fn on_edited(app: &mut App, session: u64, text: &str) -> Vec<Effect> {
    if let Some(Modal::Author(form)) = app.modal.as_mut()
        && form.session == session
    {
        form.body = text.trim().to_string();
    }
    Vec::new()
}

/// An answer for form `session`; dropped when that form is gone.
pub fn on_reply(app: &mut App, session: u64, reply: AuthorReply) -> Vec<Effect> {
    let Some(Modal::Author(form)) = app.modal.as_mut() else {
        return created_elsewhere(app, reply);
    };
    if form.session != session {
        return created_elsewhere(app, reply);
    }
    match reply {
        AuthorReply::PrDrafted(Ok(d)) => {
            form.title = d.title;
            form.body = d.body;
            if let Kind::Pr {
                base, head, issue, ..
            } = &mut form.kind
            {
                *base = d.base;
                *head = d.head;
                *issue = d.issue;
            }
            form.stage = Stage::Editing;
            app.info("drafted; edit it, then enter");
        }
        AuthorReply::IssueDrafted(Ok(d)) => {
            form.title = d.title;
            form.body = d.body;
            if let Kind::Issue { from, .. } = &mut form.kind {
                *from = d.source;
            }
            form.stage = Stage::Editing;
            app.info("drafted; edit it, then enter");
        }
        AuthorReply::PrDrafted(Err(e)) | AuthorReply::IssueDrafted(Err(e)) => {
            let why = describe(&e);
            if matches!(form.kind, Kind::Pr { .. }) {
                // Nothing to open (no commits, no branch, already open): close the form.
                app.modal = None;
                app.error(format!("cannot draft the pull request: {why}"));
            } else {
                form.stage = Stage::Editing;
                app.error(format!("cannot draft the issue ({why}); write it yourself"));
            }
        }
        AuthorReply::Choices {
            milestones: m,
            labels: l,
            board: b,
        } => {
            if let Kind::Issue {
                milestones,
                all_labels,
                statuses,
                board,
                ..
            } = &mut form.kind
            {
                if let Ok(m) = m {
                    *milestones = m
                        .into_iter()
                        .filter(|m| m.state == vett_api::MilestoneStateDto::Open)
                        .map(|m| m.title)
                        .collect();
                }
                if let Ok(l) = l {
                    *all_labels = l.into_iter().map(|l| l.name).collect();
                }
                if let Ok(b) = b
                    && b.configured
                {
                    *statuses = b.statuses;
                    *board = b.title.or_else(|| b.number.map(|n| format!("#{n}")));
                }
            }
        }
        AuthorReply::PrCreated(Ok(c)) => {
            form.stage = Stage::Created {
                number: c.number,
                url: c.url.clone(),
            };
            return after_pr(app, &c);
        }
        AuthorReply::IssueCreated(Ok(c)) => {
            form.stage = Stage::Created {
                number: c.number,
                url: c.url.clone(),
            };
            return after_issue(app, &c);
        }
        AuthorReply::PrCreated(Err(e)) | AuthorReply::IssueCreated(Err(e)) => {
            form.stage = Stage::Editing;
            let noun = form.noun();
            app.error(format!("cannot create the {noun}: {}", describe(&e)));
        }
    }
    Vec::new()
}

/// A creation answered after its form was closed: still say so and refresh.
fn created_elsewhere(app: &mut App, reply: AuthorReply) -> Vec<Effect> {
    match reply {
        AuthorReply::PrCreated(Ok(c)) => after_pr(app, &c),
        AuthorReply::IssueCreated(Ok(c)) => after_issue(app, &c),
        AuthorReply::PrCreated(Err(e)) | AuthorReply::IssueCreated(Err(e)) => {
            app.error(format!("cannot create it: {}", describe(&e)));
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn after_pr(app: &mut App, c: &PrCreatedDto) -> Vec<Effect> {
    let mut text = format!("opened #{} {}", c.number, c.url);
    for w in &c.warnings {
        text.push_str("; ");
        text.push_str(w);
    }
    app.info(text);
    let mut effects = app.request(&[Resource::Tasks, Resource::MyPrs]);
    if c.open_in_browser {
        effects.push(Effect::OpenUrl(c.url.clone()));
    }
    effects
}

fn after_issue(app: &mut App, c: &IssueCreatedDto) -> Vec<Effect> {
    match c.board.as_ref().and_then(|b| b.error.as_ref()) {
        Some(e) => app.error(format!(
            "opened #{} {}, but not on the board: {e}",
            c.number, c.url
        )),
        None => app.info(format!("opened #{} {}", c.number, c.url)),
    }
    let mut effects = app.request(&[Resource::Milestones]);
    if c.open_in_browser {
        effects.push(Effect::OpenUrl(c.url.clone()));
    }
    effects
}

fn label(text: &str, focused: bool) -> Span<'static> {
    let s = Span::from(format!("{text:<10}"));
    if focused { s.bold().yellow() } else { s.dim() }
}

fn first_lines(text: &str, n: usize) -> Vec<String> {
    let lines: Vec<String> = text.lines().take(n).map(str::to_string).collect();
    if lines.is_empty() {
        vec!["(empty)".to_string()]
    } else {
        lines
    }
}

fn check(on: bool) -> &'static str {
    if on { "[x]" } else { "[ ]" }
}

fn header(form: &AuthorForm) -> String {
    match &form.kind {
        Kind::Pr {
            repo,
            base,
            head,
            draft,
            ..
        } => format!(
            "{repo}: {base} ← {head}{}",
            if *draft { " (draft)" } else { "" }
        ),
        Kind::Issue { repo, from, .. } => match from {
            Some(from) => format!("{repo} (from {from})"),
            None => repo.clone(),
        },
    }
}

fn field_lines(form: &AuthorForm) -> Vec<Line<'static>> {
    let f = form.focus;
    let mut lines = vec![
        Line::from(vec![
            label("title", f == 0),
            Span::from(form.title.clone()),
            Span::from(if f == 0 { "▏" } else { "" }),
        ]),
        Line::from(vec![
            label("body", f == 1),
            Span::from(format!(
                "{} lines; enter or ctrl-e edits in $EDITOR",
                form.body.lines().count()
            ))
            .dim(),
        ]),
    ];
    for l in first_lines(&form.body, 4) {
        lines.push(Line::from(vec![
            Span::from(" ".repeat(10)),
            Span::from(l).italic(),
        ]));
    }
    match &form.kind {
        Kind::Pr {
            draft, issue, copy, ..
        } => {
            lines.push(Line::from(vec![
                label("draft", f == 2),
                Span::from(format!("{} open as a draft (space)", check(*draft))),
            ]));
            let copied = issue
                .as_ref()
                .filter(|i| i.milestone.is_some() || !i.labels.is_empty())
                .map(|i| {
                    let mut what = Vec::new();
                    if let Some(m) = &i.milestone {
                        what.push(format!("milestone {m}"));
                    }
                    if !i.labels.is_empty() {
                        what.push(format!("labels {}", i.labels.join(", ")));
                    }
                    format!(
                        "{} copy {} from #{}",
                        check(*copy),
                        what.join(" and "),
                        i.number
                    )
                });
            lines.push(Line::from(vec![
                label("copy", f == 3),
                match copied {
                    Some(text) => Span::from(text),
                    None => Span::from("no linked issue milestone or labels").dim(),
                },
            ]));
        }
        Kind::Issue {
            milestone,
            labels,
            status,
            all_labels,
            label_cursor,
            statuses,
            board,
            ..
        } => {
            lines.push(Line::from(vec![
                label("milestone", f == 2),
                Span::from(milestone.clone().unwrap_or_else(|| "none".into())),
                Span::from("  space: next").dim(),
            ]));
            let mut spans = vec![label("labels", f == 3)];
            if all_labels.is_empty() {
                spans.push(Span::from("none in the repository").dim());
            }
            for (i, name) in all_labels.iter().enumerate() {
                let on = labels.contains(name);
                let text = format!("{}{name} ", if on { "+" } else { "" });
                let span = Span::from(text);
                spans.push(match (f == 3 && i == *label_cursor, on) {
                    (true, _) => span.reversed(),
                    (false, true) => span.green(),
                    (false, false) => span.dim(),
                });
            }
            lines.push(Line::from(spans));
            lines.push(Line::from(vec![
                label("status", f == 4),
                match board {
                    Some(b) if !statuses.is_empty() => Span::from(format!(
                        "{} (board {b})",
                        status.clone().unwrap_or_else(|| "not on the board".into())
                    )),
                    _ => Span::from("no board configured").dim(),
                },
            ]));
        }
    }
    lines
}

fn confirm_lines(form: &AuthorForm) -> Vec<Line<'static>> {
    let mut lines = vec![
        Line::from(header(form)).bold(),
        Line::from(""),
        Line::from(form.title.clone()).bold(),
        Line::from(""),
    ];
    lines.extend(form.body.lines().map(|l| Line::from(l.to_string())));
    lines.push(Line::from(""));
    match &form.kind {
        Kind::Pr { issue, copy, .. } => {
            if let Some(i) = issue.as_ref().filter(|_| *copy) {
                if let Some(m) = &i.milestone {
                    lines.push(Line::from(format!("milestone {m}")).cyan());
                }
                if !i.labels.is_empty() {
                    lines.push(Line::from(format!("labels {}", i.labels.join(", "))).cyan());
                }
            }
            lines.push(Line::from("y pushes the branch (never forced) and opens it").yellow());
        }
        Kind::Issue {
            milestone,
            labels,
            status,
            ..
        } => {
            if let Some(m) = milestone {
                lines.push(Line::from(format!("milestone {m}")).cyan());
            }
            if !labels.is_empty() {
                lines.push(Line::from(format!("labels {}", labels.join(", "))).cyan());
            }
            if let Some(s) = status {
                lines.push(Line::from(format!("board status {s}")).cyan());
            }
            lines.push(Line::from("y creates the issue").yellow());
        }
    }
    lines
}

type View = (&'static str, Vec<Line<'static>>, Vec<Button>);

pub fn render(form: &AuthorForm, frame: &mut Frame, now: Instant) -> ModalHit {
    let (title, lines, buttons) = view(form, now);
    let height = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(frame.area().height.saturating_sub(2))
        .max(4);
    let area = centered(frame.area(), 84, height);
    frame.render_widget(Clear, area);
    let (hint, places) = buttons_line(&buttons);
    let block = Block::bordered()
        .title(Line::from(title).bold())
        .title_bottom(hint)
        .border_style(Style::new().yellow());
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
    ModalHit {
        area,
        options: Vec::new(),
        buttons: button_rects(area, &places),
    }
}

fn form_title(form: &AuthorForm) -> &'static str {
    if matches!(form.kind, Kind::Pr { .. }) {
        " New pull request "
    } else {
        " New issue "
    }
}

fn view(form: &AuthorForm, now: Instant) -> View {
    let noun = form.noun();
    let spin = |since: Instant| {
        let i = (now.saturating_duration_since(since).as_millis() / 100) as usize;
        SPINNER[i % SPINNER.len()]
    };
    let (title, lines, buttons): View = match &form.stage {
        Stage::Describe => (
            " New issue ",
            vec![
                Line::from(header(form)).bold(),
                Line::from(
                    "Describe it roughly; the agent writes it up (empty: write it yourself).",
                )
                .dim(),
                Line::from(format!("{}▏", form.description)),
            ],
            vec![
                Button::new("enter", "draft", KeyCode::Enter, Style::new().green()),
                Button::new("esc", "cancel", KeyCode::Esc, Style::new().red()),
            ],
        ),
        Stage::Drafting(since) => (
            form_title(form),
            vec![
                Line::from(header(form)).bold(),
                Line::from(format!(
                    "{} the agent is drafting the {noun}…",
                    spin(*since)
                ))
                .yellow(),
            ],
            vec![Button::new(
                "esc",
                "stop waiting",
                KeyCode::Esc,
                Style::new().red(),
            )],
        ),
        Stage::Editing => {
            let mut lines = vec![Line::from(header(form)).bold()];
            lines.extend(field_lines(form));
            (
                form_title(form),
                lines,
                vec![
                    Button::new("enter", "review", KeyCode::Enter, Style::new().green()),
                    Button::new("tab", "next", KeyCode::Tab, Style::new().cyan()),
                    Button::new("esc", "cancel", KeyCode::Esc, Style::new().red()),
                ],
            )
        }
        Stage::Confirm => (
            if matches!(form.kind, Kind::Pr { .. }) {
                " Open this pull request? "
            } else {
                " Create this issue? "
            },
            confirm_lines(form),
            vec![
                Button::new("y", "create", KeyCode::Char('y'), Style::new().green()),
                Button::new("n", "edit", KeyCode::Char('n'), Style::new().red()),
            ],
        ),
        Stage::Creating(since) => (
            " Creating ",
            vec![Line::from(format!("{} creating the {noun}…", spin(*since))).yellow()],
            Vec::new(),
        ),
        Stage::Created { number, url } => {
            let mut buttons = vec![Button::new(
                "o",
                "open",
                KeyCode::Char('o'),
                Style::new().cyan(),
            )];
            let mut lines = vec![Line::from(format!("Opened #{number} {url}")).green()];
            if matches!(form.kind, Kind::Issue { .. }) {
                lines.push(Line::from("Launch a task for it? (l)"));
                buttons.push(Button::new(
                    "l",
                    "launch a task",
                    KeyCode::Char('l'),
                    Style::new().green(),
                ));
            }
            buttons.push(Button::new(
                "esc",
                "close",
                KeyCode::Esc,
                Style::new().red(),
            ));
            (" Created ", lines, buttons)
        }
    };
    (title, lines, buttons)
}

#[cfg(test)]
mod tests {
    use super::{
        AuthorCall, AuthorReply, BoardDto, CreateIssueReq, CreatePrReq, EditTarget, Effect,
        ErrorBody, IssueCreatedDto, IssueDraftDto, KeyCode, LabelDto, LinkedIssueDto, Modal,
        PrCreatedDto, PrDraftDto, Stage, TaskDto, cycle, open_issue,
    };
    use crate::app::{App, update};
    use crate::msg::Msg;
    use crate::testutil::*;

    fn reply(session: u64, reply: AuthorReply) -> Msg {
        Msg::Author { session, reply }
    }

    fn pr_draft(task: &TaskDto) -> PrDraftDto {
        PrDraftDto {
            task: task.clone(),
            repo: "o/vett".into(),
            base: "main".into(),
            head: task.branch.clone(),
            ahead: 2,
            title: "Fix login".into(),
            body: "Body\n\nCloses #4".into(),
            generated: true,
            template: None,
            issue: Some(LinkedIssueDto {
                number: 4,
                title: "Login".into(),
                url: String::new(),
                milestone: Some("v1".into()),
                labels: vec!["bug".into()],
            }),
        }
    }

    fn pr_created(task: TaskDto) -> AuthorReply {
        AuthorReply::PrCreated(Ok(Box::new(PrCreatedDto {
            task,
            repo: "o/vett".into(),
            number: 9,
            url: "https://github.com/o/vett/pull/9".into(),
            base: "main".into(),
            head: "vett/fix-login".into(),
            draft: true,
            remote: "origin".into(),
            warnings: vec![],
            open_in_browser: true,
        })))
    }

    fn choices() -> AuthorReply {
        AuthorReply::Choices {
            milestones: Ok(vec![]),
            labels: Ok(vec![LabelDto {
                repo: "o/vett".into(),
                name: "bug".into(),
                color: String::new(),
                description: String::new(),
            }]),
            board: Ok(BoardDto {
                configured: true,
                number: Some(3),
                title: Some("Roadmap".into()),
                statuses: vec!["Todo".into()],
            }),
        }
    }

    fn session(app: &App) -> u64 {
        match &app.modal {
            Some(Modal::Author(f)) => f.session,
            other => panic!("no author form: {other:?}"),
        }
    }

    fn stage(app: &App) -> Stage {
        match &app.modal {
            Some(Modal::Author(f)) => f.stage.clone(),
            other => panic!("no author form: {other:?}"),
        }
    }

    #[test]
    fn p_drafts_the_pr_then_edits_confirms_and_creates() {
        let mut app = app();
        update(&mut app, key('5'));
        let fx = update(&mut app, key('p'));
        let task = app.data.tasks.as_ref().unwrap()[0].clone();
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Author { call: AuthorCall::DraftPr { task: t, .. }, .. } if *t == task.id
            )),
            "{fx:?}"
        );
        assert!(render(&app, 100, 20).contains("drafting"));
        let s = session(&app);
        update(
            &mut app,
            reply(s, AuthorReply::PrDrafted(Ok(Box::new(pr_draft(&task))))),
        );
        assert_eq!(stage(&app), Stage::Editing);
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Fix login"), "{screen}");
        assert!(
            screen.contains("copy milestone v1 and labels bug from #4"),
            "{screen}"
        );
        type_text(&mut app, "!");
        // Body in the editor.
        update(&mut app, code(KeyCode::Tab));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            fx,
            vec![Effect::Edit {
                initial: "Body\n\nCloses #4".into(),
                suffix: ".md".into(),
                target: EditTarget::AuthorBody { session: s },
            }]
        );
        update(
            &mut app,
            Msg::Edited {
                target: EditTarget::AuthorBody { session: s },
                result: Ok("New body\n".into()),
            },
        );
        // Draft on.
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, key(' '));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(stage(&app), Stage::Confirm);
        let screen = render(&app, 120, 30);
        assert!(screen.contains("main ← vett/fix-login (draft)"), "{screen}");
        assert!(screen.contains("New body"), "{screen}");
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::Author {
                session: s,
                call: AuthorCall::CreatePr {
                    task: task.id.clone(),
                    project: task.project_id.clone(),
                    req: CreatePrReq {
                        base: Some("main".into()),
                        title: "Fix login!".into(),
                        body: "New body".into(),
                        draft: true,
                        milestone: Some("v1".into()),
                        labels: vec!["bug".into()],
                    },
                },
            }),
            "{fx:?}"
        );
        let fx = update(&mut app, reply(s, pr_created(task)));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/vett/pull/9".into())));
        assert!(render(&app, 100, 20).contains("Opened #9"));
    }

    #[test]
    fn a_pr_draft_failure_closes_the_form_and_says_why() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('p'));
        let s = session(&app);
        update(
            &mut app,
            reply(
                s,
                AuthorReply::PrDrafted(Err(ErrorBody::new(
                    vett_api::ErrorCode::Invalid,
                    "no commits ahead of main",
                ))),
            ),
        );
        assert_eq!(app.modal, None);
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("no commits ahead")
        );
    }

    #[test]
    fn an_issue_picks_existing_milestones_labels_and_status_then_offers_a_launch() {
        let mut app = app();
        let fx = open_issue(&mut app, "o/vett", Some("v1".into()), None);
        assert_eq!(
            fx,
            vec![Effect::Author {
                session: session(&app),
                call: AuthorCall::Choices {
                    repo: "o/vett".into()
                },
            }]
        );
        let s = session(&app);
        update(&mut app, reply(s, choices()));
        type_text(&mut app, "it crashes");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Author { call: AuthorCall::DraftIssue(r), .. }
                if r.description.as_deref() == Some("it crashes")
                    && r.milestone.as_deref() == Some("v1")
        )));
        update(
            &mut app,
            reply(
                s,
                AuthorReply::IssueDrafted(Ok(Box::new(IssueDraftDto {
                    project: "vett".into(),
                    project_id: "p".into(),
                    repo: "o/vett".into(),
                    title: "Crash".into(),
                    body: "Steps".into(),
                    generated: true,
                    templates: vec![],
                    source: None,
                }))),
            ),
        );
        // Labels: toggle bug; status: Todo.
        for _ in 0..3 {
            update(&mut app, code(KeyCode::Tab));
        }
        update(&mut app, key(' '));
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, key(' '));
        assert!(render(&app, 120, 24).contains("Todo (board Roadmap)"));
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::Author {
                session: s,
                call: AuthorCall::CreateIssue(CreateIssueReq {
                    project: Some("o/vett".into()),
                    cwd: None,
                    title: "Crash".into(),
                    body: "Steps".into(),
                    milestone: Some("v1".into()),
                    labels: vec!["bug".into()],
                    status: Some("Todo".into()),
                    ..CreateIssueReq::default()
                }),
            }),
            "{fx:?}"
        );
        update(
            &mut app,
            reply(
                s,
                AuthorReply::IssueCreated(Ok(Box::new(IssueCreatedDto {
                    project: "vett".into(),
                    project_id: "p".into(),
                    repo: "o/vett".into(),
                    number: 12,
                    url: "https://github.com/o/vett/issues/12".into(),
                    title: "Crash".into(),
                    milestone: Some("v1".into()),
                    labels: vec!["bug".into()],
                    board: None,
                    parent: None,
                    blocked_by: Vec::new(),
                    open_in_browser: false,
                }))),
            ),
        );
        assert!(render(&app, 100, 20).contains("Launch a task for it?"));
        update(&mut app, key('l'));
        let Some(Modal::NewTask(form)) = &app.modal else {
            panic!("{:?}", app.modal);
        };
        assert_eq!(form.issue, Some(("o/vett".into(), 12)));
        assert!(form.prompt.as_deref().unwrap().contains("Steps"));
    }

    #[test]
    fn cycle_goes_through_the_options_and_back_to_none() {
        let opts = vec!["a".to_string(), "b".to_string()];
        assert_eq!(cycle(None, &opts).as_deref(), Some("a"));
        assert_eq!(cycle(Some("a"), &opts).as_deref(), Some("b"));
        assert_eq!(cycle(Some("b"), &opts), None);
        assert_eq!(cycle(None, &[]), None);
    }
}
