//! Milestones: every milestone of every project, with its progress and open P0/P1 count. `enter` lists the
//! milestone's issues, each followed by the PRs that close it (`↳` rows).
//! Each row shows its GitHub state as a marker (`●` open, `◆` merged, `✕` closed) and its
//! GitHub Projects board Status in the board's colour (`-` on no board).
//! There `m`/`L` change an item's milestone or labels, and `l` on an issue starts a task
//! for it (or offers its existing one) and opens the launch form with the issue as the
//! prompt. On a `↳` linked-PR row `l` only hints.
//!
//! On the list, `n` creates a milestone in the selected milestone's project (a picker of
//! the next patch, minor and major, or a typed title with an optional due date and
//! description), `e` edits the selected milestone's title, due date and description, `R` rolls the selected milestone's open items
//! into another open milestone and `x` closes it (rolling its open items first, or leaving
//! them). Rolling lists the items that will move and asks before moving them.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph};
use vett_api::{
    BoardViewsDto, ErrorBody, ForgeItemDto, ItemKindDto, ItemStateDto, LinkedPrDto, ListDto,
    MilestoneDto, MilestoneRollDto, MilestoneStateDto, ProjectViewDto, TaskDto,
};

use crate::app::{Action, App};
use crate::effect::{Effect, ItemRef};
use crate::fmt;
use crate::msg::{Resource, describe};
use crate::refresh::FORGE_INTERVAL;
use crate::views::item_edit;
use crate::views::new_task::{self, BaseMode, NewTaskForm};
use crate::views::project_views;
use crate::widgets::Picker;
use crate::widgets::filter::NO_MATCH;
use crate::widgets::input::{InputDialog, InputKey, TextField};
use crate::widgets::modal::ConfirmDialog;
use crate::widgets::{Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow};

/// Tasks too: `l` offers an issue's existing task.
pub const SHOWN: &[Resource] = &[Resource::Milestones, Resource::Tasks];
pub const KEYS: &[(&str, &str)] = &[
    (
        "enter",
        "list the milestone's issues, or inspect a selected item (↳: PRs closing an issue)",
    ),
    ("o", "open the milestone (or item, or ↳ PR) in the browser"),
    (
        "l",
        "items: start a task for the issue (the agent picks its base, remembered per project) \
         and launch claude on it",
    ),
    ("m", "items: set the milestone (asks first)"),
    ("L", "items: add / remove labels (asks first)"),
    (
        "I",
        "new issue in the milestone (the agent drafts it; asks first)",
    ),
    (
        "n",
        "new milestone: the next version of the project, or a typed title, due date and \
         description (asks first)",
    ),
    (
        "e",
        "edit the milestone's title, due date and description (asks first)",
    ),
    (
        "R",
        "roll the milestone's open items into another open milestone (lists them, asks first)",
    ),
    (
        "x",
        "close the milestone, rolling its open items first or leaving them (asks first)",
    ),
    ("esc", "items: back to the milestones"),
    (
        "status",
        "the GitHub Projects board column (- on no board; colour from the board)",
    ),
    ("● ◆ ✕", "GitHub state: open, merged, closed"),
];

/// Width of the board Status column (`In Progress` and most custom names fit).
pub const STATUS_WIDTH: u16 = 14;

/// The issue body is cut to this many characters in the launch prompt.
pub const PROMPT_BODY_CHARS: usize = 2000;
/// The slug part of an issue task's name is cut to this many characters.
const NAME_SLUG_CHARS: usize = 32;

/// A row of the items table: an item, or a PR linked to the issue above it.
#[derive(Debug, Clone, Copy)]
pub enum Row<'a> {
    Item(&'a ForgeItemDto),
    Linked {
        issue: &'a ForgeItemDto,
        pr: &'a LinkedPrDto,
    },
}

impl Row<'_> {
    /// Unique among the rows (a PR can close several issues).
    fn key(&self) -> String {
        match self {
            Row::Item(i) => i.url.clone(),
            Row::Linked { issue, pr } => format!("{} ↳ {}", issue.url, pr.url),
        }
    }

    fn url(&self) -> &str {
        match self {
            Row::Item(i) => &i.url,
            Row::Linked { pr, .. } => &pr.url,
        }
    }
}

#[derive(Debug, Default)]
pub struct MilestonesState {
    /// Over [`listed`].
    pub sel: ListSelection,
    pub filter: Filter,
    /// The milestone whose items are listed, if any.
    pub open: Option<OpenMilestone>,
    /// Per project (as the new task form names it): whether a task started from an issue
    /// lets the agent pick its base (the default) or uses the default branch.
    pub auto_base: std::collections::HashMap<String, bool>,
    /// The project view whose items are listed, if any.
    pub view: Option<project_views::OpenView>,
    /// Item counts of the project views fetched so far, by `(repo, board, view)`.
    pub view_counts: std::collections::HashMap<(String, u64, u64), usize>,
}

/// A row of the milestones list: a milestone, then per GitHub Projects board a heading
/// and its table views.
#[derive(Debug, Clone)]
pub enum ListRow<'a> {
    Milestone(&'a MilestoneDto),
    Heading {
        title: &'a str,
        warning: Option<String>,
    },
    View {
        board: &'a BoardViewsDto,
        view: &'a ProjectViewDto,
    },
}

impl ListRow<'_> {
    fn key(&self) -> String {
        match self {
            ListRow::Milestone(m) => key_of(m),
            ListRow::Heading { title, .. } => format!("project: {title}"),
            ListRow::View { board, view } => {
                format!("view: {}#{}#{}", board.repo, board.board, view.number)
            }
        }
    }
}

/// A project warning's row text: the message, then the hint when there is one.
fn warning_text(w: &vett_api::WarningDto) -> String {
    match &w.hint {
        Some(h) => format!("{} \u{2014} {h}", w.message),
        None => w.message.clone(),
    }
}

/// The milestones the filter shows, then each board's heading (with its warning, if any)
/// and its views (matched on their name and the board title).
///
/// Then the active custom tab's query and rules and the host's query box apply (see
/// [`crate::tabs::filter_for_list`]); a qualifier drops the headings and views, which have
/// no qualifier values.
pub fn list_rows(app: &App) -> Vec<ListRow<'_>> {
    let rows = unfiltered_rows(app);
    let tab = app
        .active_tab_spec()
        .filter(|t| t.base_view == vett_api::flow::TabBaseView::Milestones);
    crate::tabs::filter_for_list(app, "milestones", tab, rows.iter().collect())
        .into_iter()
        .cloned()
        .collect()
}

fn unfiltered_rows(app: &App) -> Vec<ListRow<'_>> {
    let mut rows: Vec<ListRow> = listed(app).into_iter().map(ListRow::Milestone).collect();
    let Some(data) = app.data.project_views.as_ref() else {
        return rows;
    };
    let warning_of = |repo: &str| {
        data.warnings
            .iter()
            .find(|w| w.repo == repo)
            .map(warning_text)
    };
    for board in data
        .items
        .iter()
        .filter(|b| app.matches_repo(crate::app::ViewId::Milestones, &b.repo))
    {
        let views: Vec<&ProjectViewDto> = board
            .views
            .iter()
            .filter(|v| {
                app.milestones
                    .filter
                    .matches([v.name.as_str(), &board.title])
            })
            .collect();
        let warning = warning_of(&board.repo);
        if views.is_empty() && warning.is_none() {
            continue;
        }
        rows.push(ListRow::Heading {
            title: &board.title,
            warning,
        });
        rows.extend(views.into_iter().map(|view| ListRow::View { board, view }));
    }
    for w in &data.warnings {
        if !data.items.iter().any(|b| b.repo == w.repo) {
            rows.push(ListRow::Heading {
                title: if w.repo.is_empty() {
                    "GitHub Projects"
                } else {
                    &w.repo
                },
                warning: Some(warning_text(w)),
            });
        }
    }
    rows
}

impl vett_api::query::Row for ListRow<'_> {
    fn values(&self, key: &str) -> Vec<String> {
        use vett_api::query::{one, opt};
        let ListRow::Milestone(m) = self else {
            return Vec::new();
        };
        let open = m.state == vett_api::MilestoneStateDto::Open;
        match key {
            "repo" => one(&m.repo),
            "is" | "state" => one(if open { "open" } else { "closed" }),
            "due" => opt(m.due_on.as_deref()),
            "progress" => one(&m.percent_complete.to_string()),
            "open" => one(&m.open_issues.to_string()),
            "title" => one(&m.title),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        match self {
            ListRow::Milestone(m) => format!("{} {} {}", m.title, m.repo, m.description),
            ListRow::Heading { title, .. } => (*title).to_string(),
            ListRow::View { board, view } => format!("{} {}", board.repo, view.name),
        }
    }
}

#[derive(Debug)]
pub struct OpenMilestone {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `None` until first loaded.
    pub items: Option<Result<Vec<ForgeItemDto>, String>>,
    /// Over [`OpenMilestone::items`].
    pub sel: ListSelection,
    pub filter: Filter,
    pub loading: bool,
    pub fetched_at: Option<Instant>,
    /// Refetch at the next poll (an item changed).
    pub stale: bool,
}

fn item_state_text(state: ItemStateDto) -> &'static str {
    match state {
        ItemStateDto::Open => "open",
        ItemStateDto::Closed => "closed",
        ItemStateDto::Merged => "merged",
    }
}

impl OpenMilestone {
    fn all_items(&self) -> &[ForgeItemDto] {
        match &self.items {
            Some(Ok(items)) => items,
            _ => &[],
        }
    }

    /// The items the filter shows: matched on their columns (but the relative age), GitHub
    /// state, board Status, labels, milestone and the number, title, author and board Status
    /// of their linked PRs.
    pub(crate) fn items(&self) -> Vec<&ForgeItemDto> {
        self.all_items()
            .iter()
            .filter(|i| {
                let number = format!("#{}", i.number);
                let linked: Vec<String> = i
                    .linked_prs
                    .iter()
                    .map(|p| format!("#{}", p.number))
                    .collect();
                let mut fields = vec![
                    &number,
                    &i.title,
                    item_state_text(i.state),
                    fmt::board_text(i.board_status.as_ref()),
                    &i.author,
                ];
                fields.extend(i.labels.iter().map(String::as_str));
                fields.extend(i.milestone.as_deref());
                fields.extend(linked.iter().map(String::as_str));
                let links = fmt::links_text(i.parent, &i.blocked_by);
                fields.push(&links);
                for p in &i.linked_prs {
                    fields.extend([
                        p.title.as_str(),
                        p.author.as_str(),
                        fmt::board_text(p.board_status.as_ref()),
                    ]);
                }
                self.filter.matches(fields)
            })
            .collect()
    }

    /// The table's rows: each shown item, an issue followed by its linked PRs.
    pub(crate) fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = Vec::new();
        for item in self.items() {
            rows.push(Row::Item(item));
            rows.extend(
                item.linked_prs
                    .iter()
                    .map(|pr| Row::Linked { issue: item, pr }),
            );
        }
        rows
    }

    fn selected(&self) -> Option<Row<'_>> {
        let rows = self.rows();
        self.sel.selected(rows.len()).map(|i| rows[i])
    }

    /// The selected row's item, for `m`/`L` (not a linked PR's row).
    fn selected_item(&self) -> Option<&ForgeItemDto> {
        match self.selected()? {
            Row::Item(i) => Some(i),
            Row::Linked { .. } => None,
        }
    }
}

fn all_listed(app: &App) -> &[MilestoneDto] {
    app.data
        .milestones
        .as_ref()
        .map_or(&[], |l| l.items.as_slice())
}

/// The open P0/P1 count: red when any, `-` when unknown (closed, or not fetched).
fn high_priority_cell(count: Option<usize>) -> Cell<'static> {
    match count {
        None => Cell::from("-").dim(),
        Some(0) => Cell::from("0"),
        Some(n) => Cell::from(n.to_string()).red().bold(),
    }
}

fn milestone_state_text(state: MilestoneStateDto) -> &'static str {
    match state {
        MilestoneStateDto::Open => "open",
        MilestoneStateDto::Closed => "closed",
    }
}

/// The milestones the filter shows (matched on every column).
pub(crate) fn listed(app: &App) -> Vec<&MilestoneDto> {
    all_listed(app)
        .iter()
        .filter(|m| app.matches_repo(crate::app::ViewId::Milestones, &m.repo))
        .filter(|m| {
            let (due, open, closed) = (
                day(m.due_on.as_deref()),
                m.open_issues.to_string(),
                m.closed_issues.to_string(),
            );
            let progress = format!("{}%", m.percent_complete);
            app.milestones.filter.matches([
                m.repo.as_str(),
                &m.title,
                &due,
                &open,
                &closed,
                &progress,
                milestone_state_text(m.state),
            ])
        })
        .collect()
}

fn key_of(m: &MilestoneDto) -> String {
    format!("{}#{}", m.repo, m.number)
}

/// The item as the pickers need it.
pub fn item_ref(item: &ForgeItemDto) -> ItemRef {
    ItemRef {
        repo: item.repo.clone(),
        kind: item.kind,
        number: item.number,
        milestone: item.milestone.clone(),
        labels: item.labels.clone(),
        parent: item.parent,
        blocked_by: item.blocked_by.clone(),
    }
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if app.milestones.view.is_some() {
        return project_views::on_key(app, key);
    }
    if app.milestones.open.is_some() {
        return items_key(app, key);
    }
    match key.code {
        KeyCode::Enter => {
            let list = list_rows(app);
            let m = match app
                .milestones
                .sel
                .selected(list.len())
                .map(|i| list[i].clone())
            {
                Some(ListRow::Milestone(m)) => m,
                Some(ListRow::View { board, view }) => {
                    app.milestones.view = Some(project_views::OpenView::new(board, view));
                    return Some(Vec::new());
                }
                Some(ListRow::Heading { .. }) => return Some(Vec::new()),
                None => {
                    app.info("no milestone selected");
                    return Some(Vec::new());
                }
            };
            app.milestones.open = Some(OpenMilestone {
                repo: m.repo.clone(),
                number: m.number,
                title: m.title.clone(),
                url: m.url.clone(),
                items: None,
                sel: ListSelection::default(),
                filter: Filter::default(),
                loading: false,
                fetched_at: None,
                stale: true,
            });
            Some(Vec::new())
        }
        KeyCode::Char('o') => {
            let url = selected_milestone(app).map(|m| m.url.clone());
            Some(open_url(app, url))
        }
        KeyCode::Char('I') => {
            let m = selected_milestone(app).map(|m| (m.repo.clone(), m.title.clone()));
            let Some((repo, title)) = m else {
                app.info("no milestone selected");
                return Some(Vec::new());
            };
            Some(super::author::open_issue(app, &repo, Some(title), None))
        }
        KeyCode::Char('l') => {
            app.info("open a milestone (enter) and select an issue to launch it");
            Some(Vec::new())
        }
        KeyCode::Char('n') => {
            let repo = selected_milestone(app).map(|m| m.repo.clone()).or_else(|| {
                // No milestone selected: the only project shown, if just one.
                let mut repos: Vec<&str> = listed(app).iter().map(|m| m.repo.as_str()).collect();
                repos.dedup();
                (repos.len() == 1).then(|| repos[0].to_string())
            });
            let Some(repo) = repo else {
                app.info("select a milestone of the project to create one in");
                return Some(Vec::new());
            };
            app.info(format!("finding the next versions of {repo}…"));
            Some(vec![Effect::LoadNextVersions { repo }])
        }
        KeyCode::Char('e') => {
            let Some(m) = selected_milestone(app).cloned() else {
                app.info("no milestone selected");
                return Some(Vec::new());
            };
            open_form(app, MilestoneForm::Edit(Box::new(m)), None);
            Some(Vec::new())
        }
        KeyCode::Char('R') => {
            let Some(m) = selected_milestone(app).cloned() else {
                app.info("no milestone selected");
                return Some(Vec::new());
            };
            Some(pick_roll_target(app, &m, false))
        }
        KeyCode::Char('x') => {
            let Some(m) = selected_milestone(app).cloned() else {
                app.info("no milestone selected");
                return Some(Vec::new());
            };
            Some(close(app, &m))
        }
        _ => None,
    }
}

/// The open milestones of `m`'s repo other than `m`, latest first, as roll targets.
fn roll_targets<'a>(app: &'a App, m: &MilestoneDto) -> Vec<&'a MilestoneDto> {
    let mut targets: Vec<&MilestoneDto> = all_listed(app)
        .iter()
        .filter(|t| t.repo == m.repo && t.number != m.number)
        .filter(|t| t.state == MilestoneStateDto::Open)
        .collect();
    targets.sort_by_key(|t| std::cmp::Reverse(t.number));
    targets
}

/// `R` (and `x` with open items): pick the milestone to move the open items into.
fn pick_roll_target(app: &mut App, m: &MilestoneDto, close: bool) -> Vec<Effect> {
    if !close && m.open_issues == 0 {
        app.info(format!("{} has no open items to move", m.title));
        return Vec::new();
    }
    let targets = roll_targets(app, m);
    let mut options: Vec<String> = targets
        .iter()
        .map(|t| format!("roll into {}", t.title))
        .collect();
    let mut actions: Vec<Action> = targets
        .iter()
        .map(|t| Action::PlanRoll {
            repo: m.repo.clone(),
            from: m.title.clone(),
            to: t.title.clone(),
            close,
        })
        .collect();
    if close {
        options.push(format!(
            "close anyway, leaving {} open",
            items_text(m.open_issues)
        ));
        actions.push(Action::ConfirmCloseMilestone {
            repo: m.repo.clone(),
            milestone: m.title.clone(),
            open: m.open_issues,
        });
    } else if targets.is_empty() {
        app.info(format!(
            "{} has no other open milestone to roll into (n creates one)",
            m.repo
        ));
        return Vec::new();
    }
    let title = if close {
        format!("Close {}: {} open", m.title, items_text(m.open_issues))
    } else {
        format!("Roll the open items of {} into", m.title)
    };
    app.pick(Picker::new(title, options), actions);
    Vec::new()
}

/// `x`: ask to close a milestone without open items; with some, pick where they go.
fn close(app: &mut App, m: &MilestoneDto) -> Vec<Effect> {
    if m.state == MilestoneStateDto::Closed {
        app.info(format!("{} is already closed", m.title));
        return Vec::new();
    }
    if m.open_issues > 0 {
        return pick_roll_target(app, m, true);
    }
    confirm_close(app, m.repo.clone(), m.title.clone(), 0)
}

fn items_text(n: impl Into<u64>) -> String {
    let n = n.into();
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

/// Ask before closing `milestone`, leaving its `open` items (forced when there are any).
pub fn confirm_close(app: &mut App, repo: String, milestone: String, open: u64) -> Vec<Effect> {
    let lines = if open == 0 {
        vec![format!("{repo}: close {milestone}")]
    } else {
        vec![format!(
            "{repo}: close {milestone}, leaving {} open in it",
            items_text(open)
        )]
    };
    let dialog = ConfirmDialog::new("Close the milestone on GitHub?", lines);
    let effect = Effect::CloseMilestone {
        repo,
        milestone,
        roll: None,
        force: open > 0,
    };
    app.confirm(dialog, Action::Milestone(Box::new(effect)));
    Vec::new()
}

/// The next versions arrived: pick one to create.
pub fn on_next_versions(
    app: &mut App,
    repo: &str,
    result: Result<Vec<(&'static str, String)>, ErrorBody>,
) -> Vec<Effect> {
    let versions = match result {
        Ok(v) => v,
        Err(e) => {
            // No version to bump (e.g. no semver milestone yet): type the title instead.
            if app.modal.is_none() {
                let why = format!("no next version: {}", describe(&e));
                open_form(app, MilestoneForm::Create(repo.to_string()), Some(why));
            }
            return Vec::new();
        }
    };
    if app.modal.is_some() {
        return Vec::new();
    }
    let mut options: Vec<String> = versions
        .iter()
        .map(|(bump, v)| format!("{v}  ({bump})"))
        .collect();
    let mut actions: Vec<Action> = versions
        .into_iter()
        .map(|(_, title)| Action::ConfirmCreateMilestone {
            repo: repo.to_string(),
            title,
        })
        .collect();
    options.push("other: type a title, due date, description…".into());
    actions.push(Action::MilestoneForm(MilestoneForm::Create(
        repo.to_string(),
    )));
    // Minor first, as `vett milestone next` does.
    let picker = Picker::new(format!("New milestone in {repo}"), options).with_cursor(1);
    app.pick(picker, actions);
    Vec::new()
}

/// A version was picked: ask before creating it.
pub fn confirm_create(app: &mut App, repo: String, title: String) -> Vec<Effect> {
    let dialog = ConfirmDialog::new(
        "Create the milestone on GitHub?",
        vec![format!("{repo}: new milestone {title}")],
    );
    let effect = Effect::CreateMilestone {
        repo,
        title,
        description: String::new(),
        due_on: None,
    };
    app.confirm(dialog, Action::Milestone(Box::new(effect)));
    Vec::new()
}

/// What a milestone input dialog is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MilestoneForm {
    /// A new milestone in this repo.
    Create(String),
    /// Changing this milestone.
    Edit(Box<MilestoneDto>),
}

const TITLE: usize = 0;
const DUE: usize = 1;
const DESCRIPTION: usize = 2;

/// Opens the title / due date / description dialog (prefilled when editing), showing
/// `error` (why it opened) if any.
pub fn open_form(app: &mut App, form: MilestoneForm, error: Option<String>) {
    let (title, fields, submit) = match &form {
        MilestoneForm::Create(repo) => (
            format!("New milestone in {repo}"),
            [String::new(), String::new(), String::new()],
            "create",
        ),
        MilestoneForm::Edit(m) => (
            format!("Edit {} in {}", m.title, m.repo),
            [
                m.title.clone(),
                m.due_on.as_deref().map(due_day).unwrap_or_default(),
                m.description.clone(),
            ],
            "save",
        ),
    };
    let [t, due, desc] = fields;
    let mut dialog = InputDialog::new(
        title,
        vec![
            TextField::new("title").with_value(t),
            TextField::new("due")
                .with_value(due)
                .with_hint("YYYY-MM-DD (optional)"),
            TextField::new("description").with_value(desc),
        ],
    )
    .with_submit(submit);
    dialog.error = error;
    app.modal = Some(crate::app::Modal::Input { dialog, form });
}

/// The `YYYY-MM-DD` of an RFC 3339 due date.
fn due_day(due_on: &str) -> String {
    due_on.chars().take(10).collect()
}

/// `YYYY-MM-DD` (noon UTC, as `vett milestone create --due` does) or an RFC 3339 time.
pub fn parse_due(text: &str) -> Result<String, String> {
    if text.len() == 10
        && let Ok(date) = text.parse::<jiff::civil::Date>()
    {
        return Ok(format!("{date}T12:00:00Z"));
    }
    text.parse::<jiff::Timestamp>()
        .map(|t| t.to_string())
        .map_err(|_| format!("`{text}` is not a date: use YYYY-MM-DD"))
}

/// A key in a milestone input dialog; `enter` checks the fields and asks before sending.
pub fn input_key(
    app: &mut App,
    mut dialog: InputDialog,
    form: MilestoneForm,
    key: KeyEvent,
) -> Vec<Effect> {
    match dialog.key(key) {
        InputKey::Cancel => return Vec::new(),
        InputKey::Handled => {}
        InputKey::Submit => match submit(&dialog, &form) {
            Ok((dialog, effect)) => {
                app.confirm(dialog, Action::Milestone(Box::new(effect)));
                return Vec::new();
            }
            Err(e) => dialog.error = Some(e),
        },
    }
    app.modal = Some(crate::app::Modal::Input { dialog, form });
    Vec::new()
}

/// The confirm dialog and effect of a submitted milestone form, or what is wrong with it.
fn submit(dialog: &InputDialog, form: &MilestoneForm) -> Result<(ConfirmDialog, Effect), String> {
    let title = dialog.value(TITLE).to_string();
    let due = dialog.value(DUE);
    let description = dialog.value(DESCRIPTION).to_string();
    if title.is_empty() {
        return Err("the title is required".into());
    }
    let due_on = (!due.is_empty()).then(|| parse_due(due)).transpose()?;
    let due_text = |d: &Option<String>| match d {
        Some(d) => format!("due {}", due_day(d)),
        None => "no due date".to_string(),
    };
    match form {
        MilestoneForm::Create(repo) => {
            let mut lines = vec![format!("{repo}: new milestone {title}"), due_text(&due_on)];
            if !description.is_empty() {
                lines.push(description.clone());
            }
            Ok((
                ConfirmDialog::new("Create the milestone on GitHub?", lines),
                Effect::CreateMilestone {
                    repo: repo.clone(),
                    title,
                    description,
                    due_on,
                },
            ))
        }
        MilestoneForm::Edit(m) => {
            let old_due = m.due_on.as_deref().map(due_day);
            let new_due = due_on.as_deref().map(due_day);
            let mut req = vett_api::EditMilestoneReq {
                repo: m.repo.clone(),
                milestone: m.title.clone(),
                ..Default::default()
            };
            let mut lines = vec![format!("{}: {}", m.repo, m.title)];
            if title != m.title {
                lines.push(format!("title: {title}"));
                req.title = Some(title);
            }
            if new_due != old_due {
                lines.push(due_text(&due_on));
                req.clear_due = due_on.is_none();
                req.due_on = due_on;
            }
            if description != m.description.trim() {
                lines.push(if description.is_empty() {
                    "no description".to_string()
                } else {
                    format!("description: {description}")
                });
                req.description = Some(description);
            }
            if lines.len() == 1 {
                return Err("nothing changed".into());
            }
            Ok((
                ConfirmDialog::new("Change the milestone on GitHub?", lines),
                Effect::EditMilestone(Box::new(req)),
            ))
        }
    }
}

/// The roll plan arrived: list what moves and ask, as `vett milestone roll` does. Only
/// the listed items move.
pub fn on_roll_plan(
    app: &mut App,
    repo: String,
    from: String,
    to: String,
    close: bool,
    result: Result<Box<MilestoneRollDto>, ErrorBody>,
) -> Vec<Effect> {
    let plan = match result {
        Ok(p) => p,
        Err(e) => {
            app.error(format!(
                "cannot list what moves from {from} to {to}: {}",
                describe(&e)
            ));
            return Vec::new();
        }
    };
    if app.modal.is_some() {
        return Vec::new();
    }
    if plan.items.is_empty() {
        if close {
            return confirm_close(app, repo, from, 0);
        }
        app.info(format!("{from} has no open items to move"));
        return Vec::new();
    }
    let mut lines: Vec<String> = plan
        .items
        .iter()
        .map(|i| {
            let kind = match i.kind {
                vett_api::ItemKindDto::Pr => "PR ",
                vett_api::ItemKindDto::Issue => "",
            };
            format!("{kind}#{} {}", i.number, i.title)
        })
        .collect();
    if close {
        lines.push(format!("then close {from}"));
    }
    let title = format!(
        "Move {} from {from} to {to}{}?",
        items_text(plan.items.len() as u64),
        if close { " and close it" } else { "" }
    );
    let only: Vec<u64> = plan.items.iter().map(|i| i.number).collect();
    let effect = if close {
        Effect::CloseMilestone {
            repo,
            milestone: from,
            roll: Some((to, only)),
            force: false,
        }
    } else {
        Effect::RollMilestone {
            repo,
            from,
            to,
            only,
        }
    };
    app.confirm(
        ConfirmDialog::new(title, lines),
        Action::Milestone(Box::new(effect)),
    );
    Vec::new()
}

/// The milestone management actions of [`crate::app::perform`].
pub fn perform(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::ConfirmCreateMilestone { repo, title } => confirm_create(app, repo, title),
        Action::MilestoneForm(form) => {
            open_form(app, form, None);
            Vec::new()
        }
        Action::PlanRoll {
            repo,
            from,
            to,
            close,
        } => {
            app.info(format!("listing what moves from {from} to {to}…"));
            vec![Effect::PlanRoll {
                repo,
                from,
                to,
                close,
            }]
        }
        Action::ConfirmCloseMilestone {
            repo,
            milestone,
            open,
        } => confirm_close(app, repo, milestone, open),
        Action::Milestone(effect) => {
            app.info("changing the milestone on GitHub…");
            vec![*effect]
        }
        _ => Vec::new(),
    }
}

/// A milestone was created, closed or rolled: say so and refetch.
pub fn on_changed(app: &mut App, text: String) -> Vec<Effect> {
    app.info(text);
    mark_items_stale(app);
    app.request(SHOWN)
}

fn selected_milestone(app: &App) -> Option<&MilestoneDto> {
    let list = list_rows(app);
    match app
        .milestones
        .sel
        .selected(list.len())
        .map(|i| list[i].clone())
    {
        Some(ListRow::Milestone(m)) => Some(m),
        _ => None,
    }
}

fn items_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let open = app.milestones.open.as_mut()?;
    match key.code {
        KeyCode::Esc | KeyCode::Backspace => {
            app.milestones.open = None;
            Some(Vec::new())
        }
        KeyCode::Char('I') => {
            let (repo, title) = (open.repo.clone(), open.title.clone());
            Some(super::author::open_issue(app, &repo, Some(title), None))
        }
        KeyCode::Char('o') => {
            let url = open.selected().map(|r| r.url().to_string());
            Some(open_url(app, url))
        }
        KeyCode::Enter => {
            inspect_open_row(app);
            Some(Vec::new())
        }
        KeyCode::Char('l') => {
            let repo = open.repo.clone();
            let issue = match open.selected() {
                Some(Row::Item(i)) => i.clone(),
                Some(Row::Linked { .. }) => {
                    app.info("launch works on issues: select an issue row");
                    return Some(Vec::new());
                }
                None => {
                    app.info("no issue selected");
                    return Some(Vec::new());
                }
            };
            Some(launch_issue(app, &repo, &issue))
        }
        KeyCode::Char('r') => {
            open.stale = true;
            let effects = app.request(SHOWN);
            app.info("refreshing…");
            Some(effects)
        }
        KeyCode::Char('m' | 'L' | 'P' | 'B')
            if matches!(open.selected(), Some(Row::Linked { .. })) =>
        {
            app.info("a ↳ row is a linked PR: edit it from its own row, if it is in the milestone");
            Some(Vec::new())
        }
        KeyCode::Char('m') => {
            let item = open.selected_item().map(item_ref);
            Some(item_edit::pick_milestone(app, item))
        }
        KeyCode::Char('L') => {
            let item = open.selected_item().map(item_ref);
            Some(item_edit::pick_labels(app, item))
        }
        KeyCode::Char('P') => {
            let item = open.selected_item().map(item_ref);
            Some(item_edit::pick_parent(app, item))
        }
        KeyCode::Char('B') => {
            let item = open.selected_item().map(item_ref);
            Some(item_edit::pick_blockers(app, item))
        }
        _ => None,
    }
}

/// `<number>-<slug of the title>`, the slug cut at a word to [`NAME_SLUG_CHARS`].
pub fn issue_task_name(number: u64, title: &str) -> String {
    let mut slug = String::new();
    for word in title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let word = word.to_lowercase();
        let extra = usize::from(!slug.is_empty()) + word.chars().count();
        if slug.chars().count() + extra > NAME_SLUG_CHARS {
            if slug.is_empty() {
                slug = word.chars().take(NAME_SLUG_CHARS).collect();
            }
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word);
    }
    if slug.is_empty() {
        number.to_string()
    } else {
        format!("{number}-{slug}")
    }
}

/// The launch prompt for an issue: what to work on, its URL and its body (cut to
/// [`PROMPT_BODY_CHARS`]).
pub fn issue_prompt(repo: &str, issue: &ForgeItemDto) -> String {
    let mut prompt = format!(
        "Work on {repo}#{}: {}\n\n{}",
        issue.number, issue.title, issue.url
    );
    let body = issue.body.trim();
    if !body.is_empty() {
        prompt.push_str("\n\n");
        if body.chars().count() > PROMPT_BODY_CHARS {
            prompt.extend(body.chars().take(PROMPT_BODY_CHARS));
            prompt.push_str("\n\n(the issue goes on; see the URL)");
        } else {
            prompt.push_str(body);
        }
    }
    prompt
}

/// The live tasks of `repo` whose name or slug starts with `<number>-`.
fn issue_tasks<'a>(app: &'a App, repo: &str, number: u64) -> Vec<&'a TaskDto> {
    let prefix = format!("{number}-");
    app.data
        .tasks
        .iter()
        .flatten()
        .filter(|t| {
            t.repo.eq_ignore_ascii_case(repo)
                && t.status != "abandoned"
                && (t.slug.starts_with(&prefix) || t.name.starts_with(&prefix))
        })
        .collect()
}

/// `l` on an issue: the new task form, prefilled, or, when the issue already has a task,
/// a question: launch that one, or create a new one anyway.
pub fn launch_issue(app: &mut App, repo: &str, issue: &ForgeItemDto) -> Vec<Effect> {
    let prompt = issue_prompt(repo, issue);
    let existing: Vec<TaskDto> = issue_tasks(app, repo, issue.number)
        .into_iter()
        .cloned()
        .collect();
    // The project's name when a task of the issue (else of the repo) shows it, else the
    // repo (the daemon resolves `owner/name` to its registered project).
    let project = existing
        .first()
        .or_else(|| {
            app.data
                .tasks
                .iter()
                .flatten()
                .find(|t| t.repo.eq_ignore_ascii_case(repo))
        })
        .map_or_else(|| repo.to_string(), |t| t.project.clone());
    let auto = app
        .milestones
        .auto_base
        .get(&project)
        .copied()
        .unwrap_or(true);
    let mut form = NewTaskForm::new(issue_task_name(issue.number, &issue.title), project);
    form.prompt = Some(prompt.clone());
    form.from = Some(format!("{repo}#{}", issue.number));
    form.issue = Some((repo.to_string(), issue.number));
    if auto {
        form.base_mode = BaseMode::Auto;
    }
    let Some(task) = existing.first() else {
        return new_task::show(app, form);
    };
    let mut lines: Vec<String> = existing
        .iter()
        .map(|t| format!("{} ({}, {})", t.slug, t.project, t.status.replace('_', " ")))
        .collect();
    lines.push(format!(
        "l launches {} with the issue as the prompt",
        task.slug
    ));
    let dialog = ConfirmDialog::new(format!("{repo}#{} already has a task", issue.number), lines)
        .with_key('l', "launch it")
        .with_no("new task");
    app.confirm_or(
        dialog,
        Action::LaunchTask {
            task: Box::new(task.clone()),
            prompt,
        },
        Action::OpenNewTask(Box::new(form)),
    );
    Vec::new()
}

pub(crate) fn inspect_forge_item(
    app: &mut App,
    repo: &str,
    item: &ForgeItemDto,
    priority: Option<&str>,
) {
    let kind = match item.kind {
        ItemKindDto::Issue => "Issue",
        ItemKindDto::Pr => "PR",
    };
    let mut lines = vec![
        format!("title     {}", item.title),
        format!("state     {}", item_state_text(item.state)),
    ];
    if let Some(p) = priority.filter(|p| !p.is_empty() && *p != "-") {
        lines.push(format!("priority  {p}"));
    }
    if !item.author.is_empty() {
        lines.push(format!("author    @{}", item.author));
    }
    if let Some(m) = &item.milestone {
        lines.push(format!("milestone {m}"));
    }
    if !item.labels.is_empty() {
        lines.push(format!("labels    {}", item.labels.join(", ")));
    }
    if let Some(b) = &item.board_status {
        lines.push(format!("board     {}", fmt::board_text(Some(b))));
    }
    if let Some(p) = item.parent {
        lines.push(format!("parent    #{p}"));
    }
    if !item.blocked_by.is_empty() {
        lines.push(format!(
            "blocked   by {}",
            fmt::issue_numbers(&item.blocked_by)
        ));
    }
    lines.push(format!("URL       {}", item.url));
    let mut dialog = ConfirmDialog::new(format!("{kind} {repo}#{}", item.number), lines)
        .with_key('o', "open")
        .with_esc("close");
    let mut extras = Vec::new();
    if item.kind == ItemKindDto::Issue {
        dialog = dialog.with_extra('l', "launch");
        extras.push((
            'l',
            Action::LaunchIssue {
                repo: repo.to_string(),
                issue: Box::new(item.clone()),
            },
        ));
    }
    let item_ref = item_ref(item);
    dialog = dialog
        .with_extra('m', "milestone")
        .with_extra('L', "labels");
    extras.push(('m', Action::PickMilestone(item_ref.clone())));
    if item.kind == ItemKindDto::Issue {
        dialog = dialog.with_extra('P', "parent").with_extra('B', "blockers");
        extras.push(('P', Action::PickParent(item_ref.clone())));
        extras.push(('B', Action::PickBlockers(item_ref.clone())));
    }
    extras.push(('L', Action::PickLabels(item_ref)));
    app.confirm_with(dialog, Action::OpenUrls(vec![item.url.clone()]), extras);
}

fn inspect_open_row(app: &mut App) {
    let Some(open) = app.milestones.open.as_ref() else {
        return;
    };
    let repo = open.repo.clone();
    match open.selected() {
        Some(Row::Item(item)) => {
            let item = item.clone();
            inspect_forge_item(app, &repo, &item, None);
        }
        Some(Row::Linked { issue, pr }) => {
            let mut lines = vec![
                format!("title     {}", pr.title),
                format!("closes    {repo}#{}  {}", issue.number, issue.title),
                format!("author    @{}", pr.author),
                format!("state     {}", item_state_text(pr.state)),
            ];
            if let Some(b) = &pr.board_status {
                lines.push(format!("board     {}", fmt::board_text(Some(b))));
            }
            lines.push(format!("URL       {}", pr.url));
            let dialog = ConfirmDialog::new(format!("PR {repo}#{}", pr.number), lines)
                .with_key('o', "open")
                .with_esc("close");
            let url = pr.url.clone();
            app.confirm(dialog, Action::OpenUrls(vec![url]));
        }
        None => app.info("nothing selected"),
    }
}

fn open_url(app: &mut App, url: Option<String>) -> Vec<Effect> {
    if let Some(url) = url {
        app.info(format!("opening {url}"));
        vec![Effect::OpenUrl(url)]
    } else {
        app.info("nothing selected");
        Vec::new()
    }
}

pub fn nav(app: &mut App, nav: Nav) {
    if app.milestones.view.is_some() {
        project_views::nav(app, nav);
    } else if let Some(open) = app.milestones.open.as_mut() {
        let len = open.rows().len();
        open.sel.nav(nav, len);
    } else {
        let headings: Vec<bool> = list_rows(app)
            .iter()
            .map(|r| matches!(r, ListRow::Heading { .. }))
            .collect();
        let rows = &headings;
        let sel = &mut app.milestones.sel;
        sel.nav(nav, rows.len());
        // Headings are not selectable: move on past them (back when at the end).
        let on_heading = |i: usize| rows.get(i).copied().unwrap_or(false);
        let back = matches!(nav, Nav::Up | Nav::PageUp | Nav::Top);
        let mut i = sel.cursor();
        while on_heading(i) {
            let next = if back { i.checked_sub(1) } else { Some(i + 1) };
            match next.filter(|n| *n < rows.len()) {
                Some(n) => i = n,
                None => break,
            }
        }
        if on_heading(i) {
            i = sel.cursor();
            while on_heading(i) {
                let next = if back { Some(i + 1) } else { i.checked_sub(1) };
                match next.filter(|n| *n < rows.len()) {
                    Some(n) => i = n,
                    None => break,
                }
            }
        }
        sel.set_cursor(i, rows.len());
    }
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = list_rows(app).iter().map(ListRow::key).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.milestones.sel.follow(&keys);
    if let Some(open) = app.milestones.open.as_mut() {
        follow_items(open);
    }
}

pub fn remember(app: &mut App) {
    let list = list_rows(app);
    let key = app
        .milestones
        .sel
        .selected(list.len())
        .map(|i| list[i].key());
    app.milestones.sel.remember(key.as_deref());
    if let Some(open) = app.milestones.open.as_mut() {
        let key = open.selected().map(|r| r.key());
        open.sel.remember(key.as_deref());
    }
    project_views::remember(app);
}

/// The open milestone's items arrived. A board Status failure is said in the status line.
pub fn on_items(
    app: &mut App,
    repo: &str,
    number: u64,
    result: Result<ListDto<ForgeItemDto>, String>,
) {
    let now = app.now;
    if let Ok(list) = &result {
        let fetched = list.items.iter().any(|i| i.board_status.is_some());
        app.note_board_warnings(&list.warnings, fetched);
    }
    let Some(open) = app.milestones.open.as_mut() else {
        return;
    };
    if open.repo != repo || open.number != number {
        return;
    }
    open.loading = false;
    open.fetched_at = Some(now);
    open.items = Some(result.map(|l| l.items));
    follow_items(open);
}

fn follow_items(open: &mut OpenMilestone) {
    let keys: Vec<String> = open.rows().iter().map(Row::key).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    open.sel.follow(&keys);
}

/// An item changed (here or elsewhere): refetch the open milestone's items.
pub fn mark_items_stale(app: &mut App) {
    if let Some(open) = app.milestones.open.as_mut() {
        open.stale = true;
    }
    if let Some(view) = app.milestones.view.as_mut() {
        view.stale = true;
    }
}

/// Fetches the open milestone's items when first opened, when stale, and on the slow
/// forge timer.
pub fn poll(app: &mut App) -> Vec<Effect> {
    let now = app.now;
    let Some(open) = app.milestones.open.as_mut() else {
        return Vec::new();
    };
    if open.loading {
        return Vec::new();
    }
    let due = open.stale
        || open
            .fetched_at
            .is_none_or(|at| now.saturating_duration_since(at) >= FORGE_INTERVAL);
    if !due {
        return Vec::new();
    }
    open.loading = true;
    open.stale = false;
    vec![Effect::FetchMilestoneItems {
        repo: open.repo.clone(),
        number: open.number,
    }]
}

/// `███████░░░  70%`.
pub fn progress_bar(percent: u8, width: usize) -> String {
    let filled = usize::from(percent.min(100)) * width / 100;
    format!(
        "{}{} {percent:>3}%",
        "█".repeat(filled),
        "░".repeat(width - filled)
    )
}

fn day(rfc3339: Option<&str>) -> String {
    rfc3339.map_or("-".to_string(), |d| d.get(..10).unwrap_or(d).to_string())
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    match (&app.milestones.open, &app.milestones.view) {
        (_, Some(view)) => project_views::draw(app, view, frame, area),
        (Some(open), None) => draw_items(app, open, frame, area),
        (None, None) => draw_list(app, frame, area),
    }
}

/// The row of a project heading or view in the milestones list.
fn project_row(app: &App, row: &ListRow) -> TableRow<'static> {
    let (first, second) = match row {
        ListRow::Milestone(_) => (Cell::from(""), Cell::from("")),
        ListRow::Heading { title, warning } => (
            Cell::from(format!("Project: {title}")).bold(),
            Cell::from(
                warning
                    .as_ref()
                    .map(|w| format!("⚠ {w}"))
                    .unwrap_or_default(),
            )
            .yellow(),
        ),
        ListRow::View { board, view } => (
            Cell::from(format!("  ▤ {}", view.name)),
            Cell::from(
                app.milestones
                    .view_counts
                    .get(&(board.repo.clone(), board.board, view.number))
                    .map(|n| format!("{n} items"))
                    .unwrap_or_default(),
            ),
        ),
    };
    let empty = || Cell::from("");
    TableRow::new(
        row.key(),
        [
            first,
            second,
            empty(),
            empty(),
            empty(),
            empty(),
            empty(),
            empty(),
        ],
    )
}

fn draw_list(app: &App, frame: &mut Frame, area: Rect) {
    let data = app.data.milestones.as_ref();
    let warnings = data.map_or(&[][..], |l| l.warnings.as_slice());
    let warn_h = u16::try_from(warnings.len().min(3)).unwrap_or(3);
    let [table, warn] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(warn_h)]).areas(area);
    let list = listed(app);
    let shown = list_rows(app);
    let filter = &app.milestones.filter;
    let rows = shown
        .iter()
        .map(|row| {
            let ListRow::Milestone(m) = *row else {
                return project_row(app, row);
            };
            let state = match m.state {
                MilestoneStateDto::Open => Cell::from("open").green(),
                MilestoneStateDto::Closed => Cell::from("closed").dim(),
            };
            TableRow::new(
                key_of(m),
                [
                    Cell::from(m.repo.as_str()),
                    Cell::from(m.title.as_str()),
                    Cell::from(day(m.due_on.as_deref())),
                    Cell::from(m.open_issues.to_string()),
                    high_priority_cell(m.open_high_priority),
                    Cell::from(m.closed_issues.to_string()),
                    Cell::from(progress_bar(m.percent_complete, 10)),
                    state,
                ],
            )
        })
        .collect();
    let title = match data {
        None => format!(" Milestones{} ", filter.suffix()),
        Some(l) if l.warnings.is_empty() => format!(
            " Milestones ({}){} ",
            filter.count(list.len(), l.items.len()),
            filter.suffix()
        ),
        Some(l) => format!(
            " Milestones ({}, {} warning{}){} ",
            filter.count(list.len(), l.items.len()),
            l.warnings.len(),
            if l.warnings.len() == 1 { "" } else { "s" },
            filter.suffix()
        ),
    };
    SelectableTable::new(
        title,
        &[
            "repo", "title", "due", "open", "p0/p1", "closed", "progress", "state",
        ],
        vec![
            Constraint::Fill(1),
            Constraint::Fill(2),
            Constraint::Length(10),
            Constraint::Length(5),
            Constraint::Length(5),
            Constraint::Length(6),
            Constraint::Length(15),
            Constraint::Length(6),
        ],
        rows,
    )
    .cursor(app.milestones.sel.selected(shown.len()))
    .record(&app.hits, PaneId::Milestones, 0)
    .empty(if data.is_none() {
        "loading…"
    } else if filter.is_active() {
        NO_MATCH
    } else {
        "no milestones in any project"
    })
    .render(frame, table);
    let lines: Vec<Line> = warnings
        .iter()
        .take(3)
        .map(|w| Line::from(format!("⚠ {}: {}", w.repo, w.message)).yellow())
        .collect();
    frame.render_widget(Paragraph::new(lines), warn);
}

fn draw_items(app: &App, open: &OpenMilestone, frame: &mut Frame, area: Rect) {
    let [table, foot] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
    let items = open.items();
    let shown = open.rows();
    let rows = shown
        .iter()
        .map(|row| match row {
            Row::Item(i) => TableRow::new(
                row.key(),
                [
                    Cell::from(""),
                    Cell::from(format!("#{}", i.number)),
                    Cell::from(fmt::state_marker(i.state)),
                    Cell::from(fmt::title_with_links(&i.title, i.parent, &i.blocked_by)),
                    Cell::from(fmt::board_span(i.board_status.as_ref())),
                    Cell::from(i.labels.join(", ")),
                    Cell::from(i.author.as_str()),
                    Cell::from(fmt::age(&i.updated_at, app.wall)),
                ],
            ),
            Row::Linked { pr, .. } => TableRow::new(
                row.key(),
                [
                    Cell::from("  ↳").dim(),
                    Cell::from(format!("#{}", pr.number)),
                    Cell::from(fmt::state_marker(pr.state)),
                    Cell::from(Line::from(vec![
                        Span::from(pr.title.clone()),
                        Span::from(format!(" ({})", pr.author)).dim(),
                    ])),
                    Cell::from(fmt::board_span(pr.board_status.as_ref())),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ],
            ),
        })
        .collect();
    let title = format!(
        " {} · {} ({}){} ",
        open.repo,
        open.title,
        open.filter.count(items.len(), open.all_items().len()),
        open.filter.suffix()
    );
    let empty = match &open.items {
        None => "loading…".to_string(),
        Some(Err(e)) => format!("cannot load the items: {e}"),
        Some(Ok(_)) if open.filter.is_active() => NO_MATCH.to_string(),
        Some(Ok(_)) => "no issues in this milestone".to_string(),
    };
    SelectableTable::new(
        title,
        &[
            "", "#", "", "title", "status", "labels", "author", "updated",
        ],
        vec![
            Constraint::Length(3),
            Constraint::Length(7),
            Constraint::Length(1),
            Constraint::Fill(3),
            Constraint::Length(STATUS_WIDTH),
            Constraint::Fill(1),
            Constraint::Length(12),
            Constraint::Length(7),
        ],
        rows,
    )
    .cursor(open.sel.selected(shown.len()))
    .record(&app.hits, PaneId::MilestoneItems, 0)
    .empty(&empty)
    .render(frame, table);
    frame.render_widget(
        Paragraph::new(
            " esc back · enter inspect · o open · l launch issue · m milestone · L labels · P parent · B blockers · / filter · r refresh"
                .dim(),
        ),
        foot,
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ratatui::style::Color;

    use super::*;
    use crate::app::Modal;
    use crate::app::update;
    use crate::msg::{Done, Loaded, Msg};
    use crate::testutil::*;
    use vett_api::ItemKindDto;

    fn on_milestones() -> App {
        let mut app = app();
        let fx = update(&mut app, key('6'));
        assert!(fx.contains(&Effect::Fetch(Resource::Milestones)), "{fx:?}");
        update(&mut app, Msg::Loaded(Loaded::Milestones(milestones())));
        app
    }

    #[test]
    fn capital_i_opens_an_issue_in_the_highlighted_milestone() {
        let mut app = on_milestones();
        let fx = update(&mut app, key('I'));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Author {
                    call: crate::views::author::AuthorCall::Choices { repo },
                    ..
                } if repo == "o/a"
            )),
            "{fx:?}"
        );
        let Some(crate::app::Modal::Author(form)) = &app.modal else {
            panic!("{:?}", app.modal);
        };
        assert!(matches!(
            &form.kind,
            crate::views::author::Kind::Issue {
                milestone: Some(_),
                ..
            }
        ));
        assert!(render(&app, 100, 20).contains("Describe it roughly"));
    }

    fn with_items() -> App {
        let mut app = on_milestones();
        let fx = update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            fx,
            vec![Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }]
        );
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(items_list(milestone_items())),
            },
        );
        app
    }

    #[test]
    fn progress_bars() {
        assert_eq!(progress_bar(25, 10), "██░░░░░░░░  25%");
        assert_eq!(progress_bar(100, 4), "████ 100%");
        assert_eq!(progress_bar(0, 4), "░░░░   0%");
    }

    #[test]
    fn renders_milestones_with_due_dates_counts_and_progress() {
        let app = on_milestones();
        let screen = render(&app, 120, 20);
        assert!(screen.contains("6 Milestones"), "{screen}");
        assert!(screen.contains("Milestones (3)"), "{screen}");
        for text in [
            "repo",
            "due",
            "progress",
            "p0/p1",
            "v2.1",
            "2026-12-15",
            "██░░░░░░░░  25%",
            "closed",
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
    }

    #[test]
    fn renders_loading_before_data() {
        let mut app = app();
        update(&mut app, key('6'));
        assert!(render(&app, 100, 20).contains("loading…"));
    }

    #[test]
    fn o_opens_the_milestone_and_enter_its_items() {
        let mut app = on_milestones();
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl(
            "https://github.com/o/a/milestone/3".into()
        )));
        let app = with_items();
        let screen = render(&app, 120, 20);
        assert!(screen.contains("o/a · v2.1 (2)"), "{screen}");
        assert!(screen.contains("Crash on start"));
        assert!(screen.contains("✕ Fix the typo"), "closed marker: {screen}");
        assert!(screen.contains("wip"));
        assert!(screen.contains("esc back"));
    }

    /// With items, #1613 a sub-issue of #7 blocked by #9.
    fn with_linked_items() -> App {
        let mut app = with_items();
        let mut items = milestone_items();
        items[0].parent = Some(7);
        items[0].blocked_by = vec![9];
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(items_list(items)),
            },
        );
        app
    }

    fn link_dialog(app: &App) -> &crate::widgets::InputDialog {
        match &app.modal {
            Some(Modal::LinkInput { dialog, .. }) => dialog,
            other => panic!("no link prompt: {other:?}"),
        }
    }

    fn clear_field(app: &mut App) {
        for _ in 0..20 {
            update(app, code(KeyCode::Backspace));
        }
    }

    #[test]
    fn items_show_their_blockers_and_parent_and_the_filter_finds_them() {
        let mut app = with_linked_items();
        let screen = render(&app, 120, 20);
        assert!(screen.contains("Crash on start ⊘#9 ↑#7"), "{screen}");
        update(&mut app, key('/'));
        for c in "blocked".chars() {
            update(&mut app, key(c));
        }
        let open = app.milestones.open.as_ref().unwrap();
        assert_eq!(open.items().len(), 1);
    }

    #[test]
    fn p_sets_the_parent_after_confirming() {
        let mut app = with_linked_items();
        assert_eq!(update(&mut app, key('P')), vec![]);
        assert_eq!(
            link_dialog(&app).value(0),
            "7",
            "filled in with the current parent"
        );
        clear_field(&mut app);
        update(&mut app, key('1'));
        update(&mut app, key('2'));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(confirm_lines(&app).1, ["o/a#1613: parent #7 → #12"]);
        let fx = update(&mut app, key('y'));
        assert!(
            fx.iter().any(
                |e| matches!(e, Effect::SetParent { parent: Some(12), item } if item.number == 1613)
            ),
            "{fx:?}"
        );
    }

    #[test]
    fn p_rejects_several_numbers_and_empty_removes_the_parent() {
        let mut app = with_linked_items();
        update(&mut app, key('P'));
        update(&mut app, key(' '));
        update(&mut app, key('8'));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            link_dialog(&app).error.as_deref(),
            Some("an issue has one parent")
        );
        clear_field(&mut app);
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(confirm_lines(&app).1, ["o/a#1613: parent #7 → none"]);
    }

    #[test]
    fn b_adds_and_removes_blockers_one_call_each() {
        let mut app = with_linked_items();
        update(&mut app, key('B'));
        assert_eq!(link_dialog(&app).value(0), "9");
        clear_field(&mut app);
        for c in "#11, 12".chars() {
            update(&mut app, key(c));
        }
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            confirm_lines(&app).1,
            ["o/a#1613: blocked by +#11 +#12 −#9"]
        );
        let fx = update(&mut app, key('y'));
        let calls: Vec<(u64, bool)> = fx
            .iter()
            .filter_map(|e| match e {
                Effect::SetBlockedBy { by, blocked, .. } => Some((*by, *blocked)),
                _ => None,
            })
            .collect();
        assert_eq!(calls, [(11, true), (12, true), (9, false)]);
    }

    #[test]
    fn b_unchanged_or_invalid_sends_nothing() {
        let mut app = with_linked_items();
        update(&mut app, key('B'));
        assert_eq!(update(&mut app, code(KeyCode::Enter)), vec![]);
        assert_eq!(app.modal, None);
        assert!(app.status.as_ref().unwrap().text.contains("unchanged"));
        update(&mut app, key('B'));
        clear_field(&mut app);
        for c in "1613".chars() {
            update(&mut app, key(c));
        }
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            link_dialog(&app).error.as_deref(),
            Some("#1613 is this issue")
        );
        update(&mut app, code(KeyCode::Esc));
        assert_eq!(app.modal, None);
    }

    #[test]
    fn items_open_edit_and_go_back() {
        let mut app = with_items();
        update(&mut app, key('j'));
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/issues/9".into())));
        update(&mut app, key('k'));
        let fx = update(&mut app, key('L'));
        assert_eq!(
            fx,
            vec![Effect::LoadLabelChoices {
                item: ItemRef {
                    repo: "o/a".into(),
                    kind: ItemKindDto::Issue,
                    number: 1613,
                    milestone: Some("v2.1".into()),
                    labels: vec!["wip".into()],
                    parent: None,
                    blocked_by: Vec::new(),
                }
            }]
        );
        let fx = update(&mut app, key('m'));
        assert!(matches!(fx[..], [Effect::LoadMilestoneChoices { .. }]));
        update(&mut app, code(KeyCode::Esc));
        assert!(app.milestones.open.is_none());
        assert!(render(&app, 120, 20).contains("Milestones (3)"));
    }

    #[test]
    fn items_refetch_after_an_update_event_and_on_the_slow_timer() {
        let mut app = with_items();
        assert!(
            !tick(&mut app, Duration::from_secs(1))
                .iter()
                .any(|e| matches!(e, Effect::FetchMilestoneItems { .. }))
        );
        let fx = update(&mut app, Msg::Event(event(9, "forge.item_updated")));
        assert!(
            fx.contains(&Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(items_list(vec![])),
            },
        );
        let fx = tick(&mut app, FORGE_INTERVAL);
        assert!(
            fx.contains(&Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn r_refreshes_items_and_milestones() {
        let mut app = with_items();
        let fx = update(&mut app, key('r'));
        assert!(
            fx.contains(&Effect::FetchMilestoneItems {
                repo: "o/a".into(),
                number: 3
            }),
            "{fx:?}"
        );
    }

    /// [`milestone_items`] with a body on issue #1613, which PRs #20 (open) and #21 (merged)
    /// close.
    fn linked_items() -> Vec<ForgeItemDto> {
        let mut items = milestone_items();
        items[0].body = "  It crashes.\n".into();
        items[0].linked_prs = vec![
            LinkedPrDto {
                number: 20,
                title: "Guard the start".into(),
                author: "dave".into(),
                state: ItemStateDto::Open,
                url: "https://github.com/o/a/pull/20".into(),
                board_status: Some(board("In Review", "PURPLE")),
            },
            LinkedPrDto {
                number: 21,
                title: "Fix the crash".into(),
                author: "carol".into(),
                state: ItemStateDto::Merged,
                url: "https://github.com/o/a/pull/21".into(),
                board_status: None,
            },
        ];
        items
    }

    fn with_linked(tasks: Vec<TaskDto>) -> App {
        let mut app = on_milestones();
        update(&mut app, Msg::Loaded(Loaded::Tasks(tasks)));
        update(&mut app, code(KeyCode::Enter));
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(items_list(linked_items())),
            },
        );
        app
    }

    fn row_of(screen: &str, text: &str) -> usize {
        screen
            .lines()
            .position(|l| l.contains(text))
            .unwrap_or_else(|| panic!("{text}: {screen}"))
    }

    #[test]
    fn the_view_keeps_tasks_fresh() {
        assert!(
            SHOWN.contains(&Resource::Tasks),
            "`l` looks for existing tasks"
        );
    }

    #[test]
    fn linked_prs_render_under_their_issue_and_no_pr_is_a_top_level_row() {
        let app = with_linked(vec![]);
        let screen = render(&app, 120, 20);
        let issue = row_of(&screen, "Crash on start");
        let first = row_of(&screen, "● Guard the start (dave)");
        let second = row_of(&screen, "◆ Fix the crash (carol)");
        assert_eq!((first, second), (issue + 1, issue + 2), "{screen}");
        assert!(screen.lines().nth(first).unwrap().contains("↳"), "{screen}");
        assert!(
            screen.lines().nth(first).unwrap().contains("#20"),
            "{screen}"
        );
        // The milestone's issues only: PRs show as ↳ rows, never as rows of their own,
        // and there is no kind column.
        for line in screen.lines().filter(|l| l.contains("Fix the crash")) {
            assert!(line.contains("↳"), "{line}");
        }
        assert!(!screen.contains("PR "), "{screen}");
        assert!(screen.contains("Fix the typo"), "{screen}");
        assert!(screen.contains("o/a · v2.1 (2)"), "{screen}");
        assert!(screen.contains("l launch issue"), "{screen}");
    }

    #[test]
    fn linked_rows_are_selectable_and_open_their_pr() {
        let mut app = with_linked(vec![]);
        update(&mut app, key('j'));
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/pull/20".into())));
        update(&mut app, key('j'));
        assert_eq!(update(&mut app, code(KeyCode::Enter)), []);
        assert!(app.modal.is_some());
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/pull/21".into())));
        assert!(app.modal.is_none());
        let fx = update(&mut app, key('L'));
        assert!(fx.is_empty(), "{fx:?}");
        assert_eq!(app.modal, None);
        update(&mut app, key('j'));
        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/a/issues/9".into())));
        // Filtering on a linked PR keeps its issue.
        update(&mut app, key('/'));
        type_text(&mut app, "dave");
        update(&mut app, code(KeyCode::Enter));
        let open = app.milestones.open.as_ref().unwrap();
        let titles: Vec<u64> = open.items().iter().map(|i| i.number).collect();
        assert_eq!(titles, [1613]);
        assert_eq!(open.rows().len(), 3);
    }

    #[test]
    fn l_on_an_issue_prefills_the_new_task_form_then_the_launch_prompt() {
        let mut app = with_linked(vec![]);
        let fx = update(&mut app, key('l'));
        // The agent picks the base by default, with the issue as context.
        assert_eq!(
            fx,
            [Effect::SuggestBase {
                project: Some("o/a".into()),
                issue: Some(("o/a".into(), 1613)),
            }]
        );
        let Some(Modal::NewTask(form)) = &app.modal else {
            panic!("no form: {:?}", app.modal);
        };
        assert_eq!(form.name, "1613-crash-on-start");
        assert_eq!(form.project, "o/a", "no task shows the project's name");
        assert_eq!(form.base_mode, BaseMode::Auto);
        assert!(form.suggesting.is_some());
        assert!(form.launch);
        let prompt =
            "Work on o/a#1613: Crash on start\n\nhttps://github.com/o/a/issues/1613\n\nIt crashes.";
        assert_eq!(form.prompt.as_deref(), Some(prompt));
        let screen = render(&app, 100, 24);
        assert!(screen.contains("prefilled from o/a#1613"), "{screen}");
        assert!(screen.contains("the agent is picking"), "{screen}");
        // Creating waits for the agent.
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(fx.is_empty(), "{fx:?}");
        assert!(matches!(&app.modal, Some(Modal::NewTask(f)) if f.focus == 2));
        assert!(app.status.as_ref().unwrap().error);
        update(
            &mut app,
            Msg::BaseSuggested {
                project: Some("o/a".into()),
                result: Ok(vett_api::SuggestBaseDto {
                    base: "release/2.1".into(),
                    reason: "the linked PRs target it".into(),
                    default_branch: "main".into(),
                }),
            },
        );
        let screen = render(&app, 100, 24);
        assert!(screen.contains("release/2.1"), "{screen}");
        assert!(screen.contains("the linked PRs target it"), "{screen}");
        // Still editable.
        update(&mut app, code(KeyCode::Backspace));
        type_text(&mut app, "2");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&Effect::CreateTask {
                name: "1613-crash-on-start".into(),
                project: Some("o/a".into()),
                base: Some("release/2.2".into()),
                priority: "normal".into(),
                launch: true,
                prompt: Some(prompt.into()),
                issue: Some(1613),
                pr: None,
            }),
            "{fx:?}"
        );
        assert_eq!(app.milestones.auto_base.get("o/a"), Some(&true));
        let created = task("1613-crash-on-start", "planned");
        update(
            &mut app,
            Msg::Done(Done::TaskCreated {
                task: Box::new(created),
                launch: true,
                prompt: Some(prompt.into()),
                untrusted: false,
            }),
        );
        let Some(Modal::Launch(form)) = &app.modal else {
            panic!("no launch form: {:?}", app.modal);
        };
        assert_eq!(form.prompt, prompt);
        assert_eq!(form.slug, "1613-crash-on-start");
        // The existing flow: still editable, then the confirmation.
        type_text(&mut app, " now");
        let Some(Modal::Launch(form)) = &app.modal else {
            panic!("form closed");
        };
        assert!(form.prompt.ends_with("It crashes. now"));
    }

    #[test]
    fn an_existing_task_for_the_issue_is_offered_instead() {
        let mut existing = task("1613-crash-on-start", "in_progress");
        existing.project = "alpha".into();
        let mut app = with_linked(vec![task("docs", "planned"), existing]);
        update(&mut app, key('l'));
        let Some(Modal::Confirm { dialog, .. }) = &app.modal else {
            panic!("no confirm: {:?}", app.modal);
        };
        assert_eq!(dialog.title, "o/a#1613 already has a task");
        assert_eq!(dialog.lines[0], "1613-crash-on-start (alpha, in progress)");
        let fx = update(&mut app, key('l'));
        assert!(fx.contains(&Effect::ListFiles {
            worktree: "/wt/1613-crash-on-start".into()
        }));
        let Some(Modal::Launch(form)) = &app.modal else {
            panic!("no launch form: {:?}", app.modal);
        };
        assert!(form.prompt.starts_with("Work on o/a#1613: Crash on start"));

        // `n`: a new task anyway, in the project the existing task names.
        app.modal = None;
        update(&mut app, key('l'));
        update(&mut app, key('n'));
        let Some(Modal::NewTask(form)) = &app.modal else {
            panic!("no form: {:?}", app.modal);
        };
        assert_eq!(form.project, "alpha");
    }

    #[test]
    fn choosing_the_default_branch_is_remembered_per_project() {
        let mut app = with_linked(vec![]);
        update(&mut app, key('l'));
        for _ in 0..2 {
            update(&mut app, code(KeyCode::Tab));
        }
        // auto → typed → default; a late answer is ignored.
        update(&mut app, key(' '));
        update(&mut app, key(' '));
        update(
            &mut app,
            Msg::BaseSuggested {
                project: Some("o/a".into()),
                result: Ok(vett_api::SuggestBaseDto {
                    base: "late".into(),
                    reason: "r".into(),
                    default_branch: "main".into(),
                }),
            },
        );
        let Some(Modal::NewTask(form)) = &app.modal else {
            panic!("no form");
        };
        assert_eq!(
            (form.base_mode, form.base.as_str()),
            (BaseMode::Default, "")
        );
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::CreateTask { base: None, .. })),
            "{fx:?}"
        );
        assert_eq!(app.milestones.auto_base.get("o/a"), Some(&false));
        // Next time, no agent unless asked for.
        let fx = update(&mut app, key('l'));
        assert!(fx.is_empty(), "{fx:?}");
        assert!(matches!(
            &app.modal,
            Some(Modal::NewTask(f)) if f.base_mode == BaseMode::Default && f.suggesting.is_none()
        ));
    }

    #[test]
    fn the_new_task_anyway_path_also_asks_the_agent() {
        let mut existing = task("1613-crash-on-start", "in_progress");
        existing.project = "alpha".into();
        let mut app = with_linked(vec![existing]);
        assert_eq!(update(&mut app, key('l')), Vec::<Effect>::new());
        let fx = update(&mut app, key('n'));
        assert_eq!(
            fx,
            [Effect::SuggestBase {
                project: Some("alpha".into()),
                issue: Some(("o/a".into(), 1613)),
            }]
        );
    }

    #[test]
    fn abandoned_and_other_repo_tasks_do_not_count() {
        let mut other = task("1613-crash-on-start", "in_progress");
        other.repo = "o/b".into();
        let gone = task("1613-old", "abandoned");
        let mut app = with_linked(vec![other, gone]);
        update(&mut app, key('l'));
        assert!(
            matches!(app.modal, Some(Modal::NewTask(_))),
            "{:?}",
            app.modal
        );
    }

    #[test]
    fn l_on_a_linked_pr_row_or_the_milestone_list_only_hints() {
        let mut app = on_milestones();
        assert_eq!(update(&mut app, key('l')), []);
        assert_eq!(app.modal, None);
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("select an issue")
        );
        let mut app = with_linked(vec![]);
        // the two linked rows under issue #1613
        for _ in 0..2 {
            update(&mut app, key('j'));
            assert_eq!(update(&mut app, key('l')), []);
            assert_eq!(app.modal, None);
            assert!(
                app.status
                    .as_ref()
                    .unwrap()
                    .text
                    .contains("launch works on issues")
            );
        }
    }

    #[test]
    fn task_names_and_prompts() {
        assert_eq!(issue_task_name(7, "Crash on start!"), "7-crash-on-start");
        assert_eq!(
            issue_task_name(
                12,
                "Make the TUI's milestone view launch tasks for its issues"
            ),
            "12-make-the-tui-s-milestone-view"
        );
        assert_eq!(issue_task_name(3, "???"), "3");
        assert_eq!(
            issue_task_name(4, &"x".repeat(50)).len(),
            2 + NAME_SLUG_CHARS
        );
        let mut issue = milestone_items().remove(0);
        assert_eq!(
            issue_prompt("o/a", &issue),
            "Work on o/a#1613: Crash on start\n\nhttps://github.com/o/a/issues/1613"
        );
        issue.body = "é".repeat(PROMPT_BODY_CHARS + 5);
        let prompt = issue_prompt("o/a", &issue);
        assert_eq!(prompt.matches('é').count(), PROMPT_BODY_CHARS);
        assert!(prompt.ends_with("(the issue goes on; see the URL)"));
    }

    #[test]
    fn items_and_linked_prs_show_their_board_status_in_its_colour_at_120_columns() {
        let app = with_linked(vec![]);
        let buffer = render_buffer(&app, 120, 20);
        let header = find_text(&buffer, "status").unwrap();
        let (x, y) = find_text(&buffer, "In Progress").unwrap();
        assert_eq!(x, header.0, "under the status header");
        let screen = render(&app, 120, 20);
        let row = screen.lines().nth(usize::from(y)).unwrap();
        assert!(row.contains("● Crash on start"), "open marker: {row}");
        // Every column still fits: labels, author and age.
        for text in ["wip", "carol", "1h"] {
            assert!(row.contains(text), "{text}: {row}");
        }
        assert_eq!(fg_of(&buffer, "In Progress"), Color::Yellow);
        assert_eq!(fg_of(&buffer, "In Review"), Color::Magenta);
        let linked = row_of(&screen, "Guard the start");
        assert!(
            screen.lines().nth(linked).unwrap().contains("In Review"),
            "{screen}"
        );
        // On no board: `-`.
        let pr = screen
            .lines()
            .find(|l| l.contains("↳") && l.contains("Fix the crash"))
            .unwrap();
        assert!(pr.contains(" - "), "{pr}");
    }

    #[test]
    fn the_filter_matches_the_board_status() {
        let mut app = with_linked(vec![]);
        update(&mut app, key('/'));
        type_text(&mut app, "in progress");
        let open = app.milestones.open.as_ref().unwrap();
        let numbers: Vec<u64> = open.items().iter().map(|i| i.number).collect();
        assert_eq!(numbers, [1613]);
        update(&mut app, code(KeyCode::Esc));
        update(&mut app, key('/'));
        // A linked PR's Status finds its issue.
        type_text(&mut app, "in review");
        let open = app.milestones.open.as_ref().unwrap();
        let numbers: Vec<u64> = open.items().iter().map(|i| i.number).collect();
        assert_eq!(numbers, [1613]);
    }

    #[test]
    fn a_failed_board_fetch_shows_the_state_and_one_status_line_warning() {
        let mut app = on_milestones();
        update(&mut app, code(KeyCode::Enter));
        let mut items = milestone_items();
        for item in &mut items {
            item.board_status = None;
        }
        let list = ListDto {
            items,
            warnings: vec![board_warning("o/a")],
        };
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(list.clone()),
            },
        );
        let status = app.status.clone().unwrap();
        assert!(
            status.text.contains("board status unavailable") && status.text.contains("-s project"),
            "{status:?}"
        );
        let screen = render(&app, 120, 20);
        assert!(screen.contains("● Crash on start"), "{screen}");
        assert!(screen.contains("✕ Fix the typo"), "{screen}");
        assert!(screen.contains("board status unavailable"), "{screen}");
        // Said once: a refetch with the same failure does not repeat it.
        app.status = None;
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Ok(list),
            },
        );
        assert_eq!(app.status, None);
    }

    #[test]
    fn a_failed_item_load_is_shown() {
        let mut app = on_milestones();
        update(&mut app, code(KeyCode::Enter));
        update(
            &mut app,
            Msg::MilestoneItems {
                repo: "o/a".into(),
                number: 3,
                result: Err("gh failed".into()),
            },
        );
        assert!(render(&app, 120, 20).contains("cannot load the items: gh failed"));
    }

    fn confirm_lines(app: &App) -> (String, Vec<String>) {
        match &app.modal {
            Some(Modal::Confirm { dialog, .. }) => (dialog.title.clone(), dialog.lines.clone()),
            other => panic!("no confirm: {other:?}"),
        }
    }

    fn picker_options(app: &App) -> Vec<String> {
        match &app.modal {
            Some(Modal::Picker { picker, .. }) => picker.options.clone(),
            other => panic!("no picker: {other:?}"),
        }
    }

    fn plan(close: bool) -> Msg {
        let items = milestone_items()
            .into_iter()
            .filter(|i| i.state == vett_api::ItemStateDto::Open)
            .collect();
        let all = milestones().items;
        Msg::RollPlan {
            repo: "o/a".into(),
            from: "v2.1".into(),
            to: "v2.2".into(),
            close,
            result: Ok(Box::new(MilestoneRollDto {
                from: all[0].clone(),
                to: all[1].clone(),
                items,
                applied: false,
            })),
        }
    }

    #[test]
    fn n_picks_the_next_version_and_creates_it_after_confirming() {
        let mut app = on_milestones();
        let fx = update(&mut app, key('n'));
        assert_eq!(fx, vec![Effect::LoadNextVersions { repo: "o/a".into() }]);
        update(
            &mut app,
            Msg::NextVersions {
                repo: "o/a".into(),
                result: Ok(vec![
                    ("patch", "v2.2.1".into()),
                    ("minor", "v2.3.0".into()),
                    ("major", "v3.0.0".into()),
                ]),
            },
        );
        assert_eq!(
            picker_options(&app),
            [
                "v2.2.1  (patch)",
                "v2.3.0  (minor)",
                "v3.0.0  (major)",
                "other: type a title, due date, description…"
            ]
        );
        update(&mut app, code(KeyCode::Enter)); // minor, the default
        let (_, lines) = confirm_lines(&app);
        assert_eq!(lines, ["o/a: new milestone v2.3.0"]);
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::CreateMilestone {
                repo: "o/a".into(),
                title: "v2.3.0".into(),
                description: String::new(),
                due_on: None,
            }),
            "{fx:?}"
        );
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            update(app, key(c));
        }
    }

    fn input(app: &App) -> &InputDialog {
        match &app.modal {
            Some(Modal::Input { dialog, .. }) => dialog,
            other => panic!("no input dialog: {other:?}"),
        }
    }

    fn versions(app: &mut App) {
        update(app, key('n'));
        update(
            app,
            Msg::NextVersions {
                repo: "o/a".into(),
                result: Ok(vec![
                    ("patch", "v2.2.1".into()),
                    ("minor", "v2.3.0".into()),
                    ("major", "v3.0.0".into()),
                ]),
            },
        );
    }

    #[test]
    fn n_other_creates_a_typed_title_with_a_due_date_and_description() {
        let mut app = on_milestones();
        versions(&mut app);
        assert_eq!(
            picker_options(&app).last().map(String::as_str),
            Some("other: type a title, due date, description…")
        );
        update(&mut app, code(KeyCode::End));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(input(&app).title, "New milestone in o/a");
        // An empty title is refused in the dialog.
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(input(&app).error.as_deref(), Some("the title is required"));
        type_text(&mut app, "Q1 polish");
        update(&mut app, code(KeyCode::Tab));
        type_text(&mut app, "2027-13-01");
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            input(&app).error.as_deref(),
            Some("`2027-13-01` is not a date: use YYYY-MM-DD")
        );
        for _ in 0..5 {
            update(&mut app, code(KeyCode::Backspace));
        }
        type_text(&mut app, "03-31");
        update(&mut app, code(KeyCode::Tab));
        type_text(&mut app, "the polish pass");
        let screen = render(&app, 120, 30);
        assert!(screen.contains("due          2027-03-31"), "{screen}");
        update(&mut app, code(KeyCode::Enter));
        let (_, lines) = confirm_lines(&app);
        assert_eq!(
            lines,
            [
                "o/a: new milestone Q1 polish",
                "due 2027-03-31",
                "the polish pass"
            ]
        );
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::CreateMilestone {
                repo: "o/a".into(),
                title: "Q1 polish".into(),
                description: "the polish pass".into(),
                due_on: Some("2027-03-31T12:00:00Z".into()),
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn n_without_a_next_version_opens_the_input_and_esc_cancels() {
        let mut app = on_milestones();
        update(&mut app, key('n'));
        update(
            &mut app,
            Msg::NextVersions {
                repo: "o/a".into(),
                result: Err(ErrorBody::new(vett_api::ErrorCode::NotFound, "no versions")),
            },
        );
        assert!(
            input(&app)
                .error
                .as_deref()
                .unwrap()
                .starts_with("no next version"),
            "{:?}",
            input(&app).error
        );
        update(&mut app, key('q')); // typed, not a quit
        assert_eq!(input(&app).value(0), "q");
        update(&mut app, code(KeyCode::Esc));
        assert!(app.modal.is_none());
    }

    #[test]
    fn e_edits_only_the_changed_fields() {
        let mut app = on_milestones();
        let m = selected_milestone(&app).cloned().unwrap();
        update(&mut app, key('e'));
        assert_eq!(input(&app).value(0), m.title);
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(input(&app).error.as_deref(), Some("nothing changed"));
        type_text(&mut app, "-final");
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, ctrl('u'));
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('y'));
        let had_due = m.due_on.is_some();
        let want = vett_api::EditMilestoneReq {
            repo: m.repo.clone(),
            milestone: m.title.clone(),
            title: Some(format!("{}-final", m.title)),
            clear_due: had_due,
            ..Default::default()
        };
        assert!(
            fx.contains(&Effect::EditMilestone(Box::new(want))),
            "{fx:?}"
        );
    }

    #[test]
    fn due_dates_parse_like_the_cli() {
        assert_eq!(parse_due("2027-01-02").unwrap(), "2027-01-02T12:00:00Z");
        assert_eq!(
            parse_due("2027-01-02T03:04:05Z").unwrap(),
            "2027-01-02T03:04:05Z"
        );
        assert!(parse_due("soon").is_err());
    }

    #[test]
    fn capital_r_lists_what_moves_and_rolls_only_those_items() {
        let mut app = on_milestones();
        update(&mut app, key('R'));
        assert_eq!(picker_options(&app), ["roll into v2.2"]);
        let fx = update(&mut app, code(KeyCode::Enter));
        assert_eq!(
            fx,
            vec![Effect::PlanRoll {
                repo: "o/a".into(),
                from: "v2.1".into(),
                to: "v2.2".into(),
                close: false,
            }]
        );
        update(&mut app, plan(false));
        let (title, lines) = confirm_lines(&app);
        assert_eq!(title, "Move 1 item from v2.1 to v2.2?");
        assert_eq!(lines, ["#1613 Crash on start"]);
        // `n` moves nothing.
        let fx = update(&mut app, key('n'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::RollMilestone { .. })));
        update(&mut app, plan(false));
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::RollMilestone {
                repo: "o/a".into(),
                from: "v2.1".into(),
                to: "v2.2".into(),
                only: vec![1613],
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn x_with_open_items_rolls_then_closes_or_closes_anyway() {
        let mut app = on_milestones();
        update(&mut app, key('x'));
        assert_eq!(
            picker_options(&app),
            ["roll into v2.2", "close anyway, leaving 3 items open"]
        );
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, plan(true));
        let (_, lines) = confirm_lines(&app);
        assert_eq!(lines, ["#1613 Crash on start", "then close v2.1"]);
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::CloseMilestone {
                repo: "o/a".into(),
                milestone: "v2.1".into(),
                roll: Some(("v2.2".into(), vec![1613])),
                force: false,
            }),
            "{fx:?}"
        );

        update(&mut app, key('x'));
        update(&mut app, key('G'));
        update(&mut app, code(KeyCode::Enter));
        let (_, lines) = confirm_lines(&app);
        assert_eq!(lines, ["o/a: close v2.1, leaving 3 items open in it"]);
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::CloseMilestone {
                repo: "o/a".into(),
                milestone: "v2.1".into(),
                roll: None,
                force: true,
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn x_without_open_items_just_asks_and_closed_ones_are_refused() {
        let mut app = on_milestones();
        update(&mut app, key('j')); // v2.2: nothing open
        update(&mut app, key('x'));
        let (_, lines) = confirm_lines(&app);
        assert_eq!(lines, ["o/a: close v2.2"]);
        update(&mut app, key('n'));
        update(&mut app, key('j')); // v1.0: closed
        assert_eq!(update(&mut app, key('x')), vec![]);
        assert_eq!(app.modal, None);
        assert!(app.status.as_ref().unwrap().text.contains("already closed"));
        // Nothing open to roll from v2.2.
        update(&mut app, key('k'));
        assert_eq!(update(&mut app, key('R')), vec![]);
        assert_eq!(app.modal, None);
    }

    #[test]
    fn a_milestone_change_is_said_and_refetches_the_milestones() {
        let mut app = on_milestones();
        let fx = update(
            &mut app,
            Msg::Done(Done::MilestoneChanged("closed v2.1".into())),
        );
        assert!(fx.contains(&Effect::Fetch(Resource::Milestones)), "{fx:?}");
        assert_eq!(app.status.as_ref().unwrap().text, "closed v2.1");
    }

    #[test]
    fn enter_on_milestone_item_opens_inspect_popup_with_actions() {
        let mut app = with_items();
        update(&mut app, code(KeyCode::Enter));
        let screen = render(&app, 120, 24);
        assert!(screen.contains("Issue o/a#1613"), "{screen}");
        assert!(screen.contains("launch"), "{screen}");
        assert!(screen.contains("milestone"), "{screen}");
        assert!(screen.contains("labels"), "{screen}");

        let fx = update(&mut app, key('o'));
        assert!(fx.contains(&Effect::OpenUrl(
            "https://github.com/o/a/issues/1613".into()
        )));
        assert!(app.modal.is_none());

        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('l'));
        assert!(matches!(app.modal, Some(crate::app::Modal::NewTask(_))));
    }
}
