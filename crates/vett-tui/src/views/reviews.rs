//! Reviews: review requests (top pane, multi-select, bulk start with an effort picker), the
//! agent's review runs (bottom pane, cancel, log tail) and the draft editor of a drafted run
//! (toggle and edit comments, verdict, summary, save, post after a confirm listing exactly
//! what will be posted), and a bulk post of the drafted runs checked in the runs pane (one
//! confirm listing each review, then posted one after another with a results report).

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fmt::Write as _;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Wrap};
use vett_api::posting::{self, PostOutcome};
use vett_api::{
    DraftCommentDto, ErrorBody, ErrorCode, GuideChoiceDto, GuideSelectionDto, REVIEW_VERDICTS,
    ReviewDraftDto, ReviewDto, ReviewGuideDto, ReviewGuidesDto, ReviewLogDto, ReviewPrRef,
    ReviewRequestDto,
};

use crate::app::{Action, App, Data, Modal};
use crate::effect::{BulkPostItem, EditTarget, Effect};
use crate::fmt;
use crate::msg::{Done, Resource, describe};
use crate::views::builds::{LogTail, draw_log_tail};
use crate::widgets::filter::NO_MATCH;
use crate::widgets::{
    ConfirmDialog, Filter, HitMap, ListSelection, LogPane, Nav, Notice, PaneId, Picker,
    SelectableTable, TableRow,
};

pub const SHOWN: &[Resource] = &[Resource::Reviews, Resource::ReviewRequests];
pub const KEYS: &[(&str, &str)] = &[
    ("K / J", "focus the requests / runs pane"),
    ("space", "select highlighted request or drafted run"),
    ("a", "select all shown requests / drafted runs, or none"),
    (
        "s",
        "start reviews of the selected (or highlighted) requests",
    ),
    (
        "enter",
        "open the draft of a drafted run, or inspect a request / run",
    ),
    (
        "v",
        "requests: inspect PR status (conflicts, CI checks, reviews)",
    ),
    ("P", "post selected (or highlighted) drafted runs"),
    (
        "/ filter",
        "s and P skip selected rows the filter hides (kept selected)",
    ),
    ("c", "cancel the highlighted run (asks first)"),
    (
        "D / x",
        "delete the highlighted ended run from the list, or all of its PR's (asks first)",
    ),
    (
        "R",
        "retry the highlighted failed or cancelled run (asks first)",
    ),
    ("l", "show / hide the highlighted run's log"),
    ("o", "open the PR in the browser"),
    ("m", "requests: set the PR's milestone (asks first)"),
    ("L", "requests: add / remove the PR's labels (asks first)"),
];

pub const REQUESTS_PAGE_SIZE: u32 = 200;
pub const RUNS_PAGE_SIZE: u32 = 100;
pub const EDITOR_KEYS: &[(&str, &str)] = &[
    ("space", "include / exclude the comment"),
    ("e", "edit the comment in $EDITOR"),
    ("S", "edit the summary in $EDITOR"),
    (
        "i",
        "open an issue from the comment (as saved; the agent drafts it)",
    ),
    ("v", "next verdict"),
    ("w", "save the draft"),
    ("p", "post (saves first, then asks)"),
    (
        "d",
        "discard the draft, or discard and delete the run (asks first)",
    ),
    ("o", "open the PR in the browser"),
    ("esc, q", "back (asks if there are unsaved changes)"),
];

/// Width of the PR column of both panes (`fmt::pr_label` fits `owner/repo#N` into it).
const PR_WIDTH: u16 = 18;

/// Characters of a comment body shown in a one-line preview.
const PREVIEW: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    #[default]
    Requests,
    Runs,
}

#[derive(Debug)]
pub struct ReviewsState {
    pub focus: Pane,
    /// Over the shown review requests ([`visible_requests`]); checks keyed by
    /// [`request_key`].
    pub requests: ListSelection,
    /// Over the shown review runs ([`visible_runs`], newest first); checks keyed by run id.
    pub runs: ListSelection,
    /// The requests pane's `/` filter. Checked requests it hides stay checked, but `s`
    /// leaves them out.
    pub requests_filter: Filter,
    /// The runs pane's `/` filter. Checked runs it hides stay checked, but `P` leaves them
    /// out.
    pub runs_filter: Filter,
    /// `l` shows the highlighted run's log under the runs.
    pub log_open: bool,
    pub log: Option<LogTail>,
    /// The draft editor, when open (it replaces the two panes).
    pub editor: Option<DraftEditor>,
    /// Editor sessions opened so far (an edit result applies only to its own session).
    pub sessions: u64,
    /// A bulk start (or the guide lookup before it) is in flight; `s` waits for it.
    pub starting: bool,
    /// The start being planned: its review guides are being chosen.
    pub plan: Option<StartPlan>,
    /// The last start sent (an [`Effect::StartReviews`]), to resend past the cost cap.
    pub last_start: Option<Effect>,
    /// A bulk post in flight; `P` waits for it.
    pub bulk: Option<BulkPost>,
    /// Failed runs too large for one agent whose question was shown this session (see
    /// [`prompt_too_large`]).
    pub too_large_shown: HashSet<String>,
    /// Page limits increased by `M`.
    pub requests_limit: u32,
    pub runs_limit: u32,
    pub runs_has_more: bool,
}

impl Default for ReviewsState {
    fn default() -> Self {
        Self {
            focus: Pane::default(),
            requests: ListSelection::default(),
            runs: ListSelection::default(),
            requests_filter: Filter::default(),
            runs_filter: Filter::default(),
            log_open: false,
            log: None,
            editor: None,
            sessions: 0,
            starting: false,
            plan: None,
            last_start: None,
            bulk: None,
            too_large_shown: HashSet::new(),
            requests_limit: REQUESTS_PAGE_SIZE,
            runs_limit: RUNS_PAGE_SIZE,
            runs_has_more: false,
        }
    }
}

/// A bulk post in flight: what is posted, and the outcomes so far (in order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkPost {
    pub items: Vec<BulkPostItem>,
    pub allow_stale: bool,
    pub results: Vec<BulkResult>,
}

/// How one review of a bulk post ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkResult {
    pub id: String,
    pub pr: String,
    pub outcome: PostOutcome,
    /// The posted PR's URL, or the error (`message (hint)`).
    pub detail: String,
    /// On GitHub but not recorded by vett (an error outcome to never post again).
    pub unrecorded: bool,
}

/// A start whose review guides are being chosen, project by project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartPlan {
    pub prs: Vec<ReviewPrRef>,
    /// `None`: the daemon resolves it (the profile's, else the agent's default).
    pub effort: Option<String>,
    pub model: Option<String>,
    pub priority: Option<String>,
    /// The profile, persona and context chosen in the start dialog.
    pub selection: vett_api::SelectionRequestDto,
    /// Projects (with no remembered choice and some candidates) still to ask about.
    pub ask: VecDeque<ReviewGuidesDto>,
    /// Project names by id, for the questions.
    pub names: BTreeMap<String, String>,
    /// Chosen so far, by project id. Projects not in it use their remembered choice.
    pub guides: BTreeMap<String, GuideSelectionDto>,
    /// How many agents each review may split a diff too large for one among.
    pub agents: Option<u32>,
}

/// A daemon call the editor waits for; editing keys are refused meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    Saving,
    Posting,
}

/// A drafted run's draft being edited. `saved` is the daemon's copy; `draft` the working one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftEditor {
    pub id: String,
    pub short_id: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// The review guide the agent was given.
    pub guide: Option<ReviewGuideDto>,
    /// The run's state (it can change under the editor: posted, cancelled elsewhere).
    pub state: String,
    pub saved: ReviewDraftDto,
    pub draft: ReviewDraftDto,
    /// Over `draft.comments`.
    pub sel: ListSelection,
    pub busy: Option<Busy>,
    /// Open the post confirm once the pending save succeeds.
    pub post_after_save: bool,
    pub session: u64,
}

impl DraftEditor {
    fn new(run: &ReviewDto, draft: ReviewDraftDto, session: u64) -> Self {
        Self {
            session,
            id: run.id.clone(),
            short_id: run.short_id.clone(),
            repo: run.repo.clone(),
            number: run.number,
            title: run.title.clone(),
            url: run.url.clone(),
            guide: run.guide.clone(),
            state: run.state.clone(),
            saved: draft.clone(),
            draft,
            sel: ListSelection::default(),
            busy: None,
            post_after_save: false,
        }
    }

    /// The working draft differs from the daemon's.
    pub fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    pub fn selected(&self) -> Option<usize> {
        self.sel.selected(self.draft.comments.len())
    }
}

/// The stable key of a review request (checks survive refetches).
pub fn request_key(r: &ReviewRequestDto) -> String {
    format!("{}#{}", r.project_id, r.number)
}

pub fn requests(data: &Data) -> &[ReviewRequestDto] {
    data.review_requests
        .as_ref()
        .map_or(&[][..], |l| l.items.as_slice())
}

pub fn runs(data: &Data) -> &[ReviewDto] {
    data.reviews.as_deref().unwrap_or(&[])
}

/// The newest known run of this request's head, from the runs list when it has one (it is
/// refetched right after review events; the requests list asks GitHub and lags behind).
/// Returns `(state, short id)`.
pub fn request_review(data: &Data, r: &ReviewRequestDto) -> Option<(String, String)> {
    let run = runs(data)
        .iter()
        .find(|run| run.repo == r.repo && run.number == r.number && run.head_sha == r.head_sha);
    match (run, &r.review) {
        (Some(run), _) => Some((run.state.clone(), run.short_id.clone())),
        (None, Some(rf)) => Some((rf.state.clone(), rf.short_id.clone())),
        (None, None) => None,
    }
}

/// The review column of a request: `state short_id`, if it has a run.
fn review_text(data: &Data, r: &ReviewRequestDto) -> Option<(String, String)> {
    request_review(data, r).map(|(state, short)| (format!("{state} {short}"), state))
}

/// The requests the pane's filter (and any active custom tab) shows.
pub fn visible_requests(app: &App) -> Vec<&ReviewRequestDto> {
    let filter = &app.reviews.requests_filter;
    let base: Vec<&ReviewRequestDto> = requests(&app.data)
        .iter()
        .filter(|r| {
            app.matches_project_id(crate::app::ViewId::Reviews, &r.project_id)
                || app.matches_repo(crate::app::ViewId::Reviews, &r.repo)
        })
        .filter(|r| {
            let pr = format!("{}#{}", r.repo, r.number);
            let checks = fmt::checks_text(&r.mergeable, r.ci_status.as_ref());
            let review = review_text(&app.data, r)
                .map(|(t, _)| t)
                .unwrap_or_default();
            let mut fields = vec![
                pr.as_str(),
                &r.title,
                fmt::board_text(r.board_status.as_ref()),
                &checks,
                &r.author,
                if r.is_draft { "draft" } else { "" },
                &review,
            ];
            fields.extend(r.labels.iter().map(String::as_str));
            fields.extend(r.milestone.as_deref());
            filter.matches(fields)
        })
        .collect();
    let tab = app
        .active_tab_spec()
        .filter(|t| t.base_view == vett_api::flow::TabBaseView::Reviews);
    crate::tabs::filter_for_list(app, "requests", tab, base)
}

/// The runs the pane's filter (and any active custom tab) shows.
pub fn visible_runs(app: &App) -> Vec<&ReviewDto> {
    let filter = &app.reviews.runs_filter;
    let base: Vec<&ReviewDto> = runs(&app.data)
        .iter()
        .filter(|r| app.matches_project_id(crate::app::ViewId::Reviews, &r.project_id))
        .filter(|r| {
            let pr = format!("{}#{}", r.repo, r.number);
            let guide = r.guide.as_ref().map_or("", |g| guide_name(&g.path));
            filter.matches([
                r.short_id.as_str(),
                &pr,
                &r.state,
                &r.effort,
                guide,
                r.reason.as_deref().unwrap_or(""),
                &r.title,
            ])
        })
        .collect();
    let tab = app
        .active_tab_spec()
        .filter(|t| t.base_view == vett_api::flow::TabBaseView::Reviews);
    crate::tabs::filter_for_list(app, "runs", tab, base)
}

fn highlighted_request(app: &App) -> Option<&ReviewRequestDto> {
    let reqs = visible_requests(app);
    reqs.get(app.reviews.requests.selected(reqs.len())?)
        .copied()
}

pub fn highlighted_run(app: &App) -> Option<&ReviewDto> {
    let runs = visible_runs(app);
    runs.get(app.reviews.runs.selected(runs.len())?).copied()
}

/// A run a bulk post can take: drafted, with its draft loaded.
fn is_postable(run: &ReviewDto) -> bool {
    run.state == "drafted" && run.draft.is_some()
}

fn is_cancellable(state: &str) -> bool {
    matches!(state, "queued" | "running" | "drafted")
}

// ---- keys ----

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if app.reviews.editor.is_some() {
        return editor_key(app, key);
    }
    let effects = match key.code {
        KeyCode::Char('J') => {
            app.reviews.focus = Pane::Runs;
            Vec::new()
        }
        KeyCode::Char('K') => {
            app.reviews.focus = Pane::Requests;
            Vec::new()
        }
        KeyCode::Char(c @ ('m' | 'L')) if app.reviews.focus == Pane::Requests => {
            let item = highlighted_request(app).map(|r| crate::effect::ItemRef {
                repo: r.repo.clone(),
                kind: vett_api::ItemKindDto::Pr,
                number: r.number,
                milestone: r.milestone.clone(),
                labels: r.labels.clone(),
                parent: None,
                blocked_by: Vec::new(),
            });
            if c == 'm' {
                super::item_edit::pick_milestone(app, item)
            } else {
                super::item_edit::pick_labels(app, item)
            }
        }
        KeyCode::Char(' ') => {
            match app.reviews.focus {
                Pane::Requests => {
                    if let Some(k) = highlighted_request(app).map(request_key) {
                        app.reviews.requests.toggle(&k);
                    }
                }
                Pane::Runs => match highlighted_run(app) {
                    Some(run) if is_postable(run) => {
                        let id = run.id.clone();
                        app.reviews.runs.toggle(&id);
                    }
                    Some(run) => {
                        let text = format!(
                            "review {} is {}; only drafted runs are selected (to post them)",
                            run.short_id, run.state
                        );
                        app.info(text);
                    }
                    None => {}
                },
            }
            Vec::new()
        }
        KeyCode::Char('a') => {
            select_all(app);
            Vec::new()
        }
        KeyCode::Char('P') => confirm_bulk_post(app),
        KeyCode::Char('s') => start(app),
        KeyCode::Char('v') if app.reviews.focus == Pane::Requests => {
            inspect_request(app);
            Vec::new()
        }
        KeyCode::Enter => {
            if app.reviews.focus == Pane::Requests && !has_drafted_run(app) {
                inspect_request(app);
            } else if app.reviews.focus == Pane::Runs
                && highlighted_run(app).is_some_and(|r| r.state != "drafted")
            {
                inspect_run(app);
            } else {
                open_editor(app);
            }
            Vec::new()
        }
        KeyCode::Char('c') => {
            cancel(app);
            Vec::new()
        }
        KeyCode::Char('D') => {
            delete(app);
            Vec::new()
        }
        KeyCode::Char('x') if app.reviews.focus == Pane::Runs => {
            delete(app);
            Vec::new()
        }
        KeyCode::Char('R') => {
            retry(app);
            Vec::new()
        }
        KeyCode::Char('l') => {
            toggle_log(app);
            Vec::new()
        }
        KeyCode::Char('o') => open_selected(app),
        _ => return None,
    };
    Some(effects)
}

fn open_selected(app: &App) -> Vec<Effect> {
    let url = match app.reviews.focus {
        Pane::Requests => highlighted_request(app).map(|r| r.url.clone()),
        Pane::Runs => highlighted_run(app).map(|r| r.url.clone()),
    };
    url.map(Effect::OpenUrl).into_iter().collect()
}

/// `a`: checks every shown request, or drafted run, of the focused pane (or unchecks them).
fn select_all(app: &mut App) {
    match app.reviews.focus {
        Pane::Requests => {
            let keys: Vec<String> = visible_requests(app).into_iter().map(request_key).collect();
            app.reviews.requests.toggle_all(keys);
        }
        Pane::Runs => {
            let ids: Vec<String> = visible_runs(app)
                .into_iter()
                .filter(|r| is_postable(r))
                .map(|r| r.id.clone())
                .collect();
            app.reviews.runs.toggle_all(ids);
        }
    }
}

/// `s`: the checked requests the filter shows, else the highlighted one (requests pane), then
/// the start dialog (effort, who, context).
fn start(app: &mut App) -> Vec<Effect> {
    if app.reviews.starting {
        app.info("wait: the reviews are being started…");
        return Vec::new();
    }
    let mut chosen: Vec<&ReviewRequestDto> = visible_requests(app)
        .into_iter()
        .filter(|r| app.reviews.requests.is_checked(&request_key(r)))
        .collect();
    if chosen.is_empty() && app.reviews.focus == Pane::Requests {
        chosen.extend(highlighted_request(app));
    }
    if chosen.is_empty() {
        app.info("no review request selected (space selects, K focuses the requests)");
        return Vec::new();
    }
    let prs: Vec<ReviewPrRef> = chosen
        .iter()
        .map(|r| ReviewPrRef {
            project: r.project_id.clone(),
            number: r.number,
        })
        .collect();
    let title = if let [one] = chosen.as_slice() {
        format!("Review {}#{}", one.repo, one.number)
    } else {
        format!("Review {} PRs", prs.len())
    };
    // The review profile's effort (of the one project, when all are in one), else medium.
    let one_project = prs
        .first()
        .map(|p| p.project.clone())
        .filter(|first| prs.iter().all(|p| p.project == *first));
    let effort = super::settings::text(app, one_project.as_deref(), "agent.review.effort")
        .unwrap_or_else(|| "medium".to_string());
    super::review_start::open(app, title, prs, &effort, one_project)
}

/// After the start dialog: looks up each project's review guides first.
pub fn plan_start(
    app: &mut App,
    prs: Vec<ReviewPrRef>,
    effort: Option<String>,
    model: Option<String>,
    priority: Option<String>,
    selection: vett_api::SelectionRequestDto,
) -> Vec<Effect> {
    let mut projects: Vec<String> = Vec::new();
    for pr in &prs {
        if !projects.contains(&pr.project) {
            projects.push(pr.project.clone());
        }
    }
    app.reviews.plan = Some(StartPlan {
        prs,
        effort,
        model,
        priority,
        selection,
        ask: VecDeque::new(),
        names: BTreeMap::new(),
        guides: BTreeMap::new(),
        agents: None,
    });
    app.reviews.starting = true;
    app.info("checking review guides…");
    vec![Effect::FetchReviewGuides { projects }]
}

/// The projects' guides arrived: ask about those with candidates and nothing remembered.
pub fn on_guides(
    app: &mut App,
    results: Vec<(String, Result<ReviewGuidesDto, ErrorBody>)>,
) -> Vec<Effect> {
    app.reviews.starting = false;
    let Some(plan) = app.reviews.plan.as_mut() else {
        return Vec::new();
    };
    for (project, result) in results {
        match result {
            Ok(info) => {
                plan.names
                    .insert(info.project_id.clone(), info.project.clone());
                if info.remembered.is_none() && !info.candidates.is_empty() {
                    plan.ask.push_back(info);
                }
            }
            Err(error) => {
                app.reviews.plan = None;
                app.error(format!(
                    "cannot start the reviews: cannot read the review guides of {project}: {}",
                    describe(&error)
                ));
                return Vec::new();
            }
        }
    }
    continue_start(app)
}

/// The next guide picker, or, when every project is settled, the start itself.
pub fn continue_start(app: &mut App) -> Vec<Effect> {
    let Some(plan) = app.reviews.plan.as_mut() else {
        return Vec::new();
    };
    if let Some(info) = plan.ask.pop_front() {
        let mut options: Vec<String> = info
            .candidates
            .iter()
            .map(|c| format!("{} ({})", c.path, fmt::size(c.size)))
            .collect();
        options.push("none".to_string());
        let mut actions: Vec<Action> = info
            .candidates
            .iter()
            .map(|c| Action::ChooseGuide {
                project: info.project_id.clone(),
                path: Some(c.path.clone()),
            })
            .collect();
        actions.push(Action::ChooseGuide {
            project: info.project_id.clone(),
            path: None,
        });
        app.pick(
            Picker::new(format!("Review guide for {}", info.project), options),
            actions,
        );
        return Vec::new();
    }
    let Some(plan) = app.reviews.plan.take() else {
        return Vec::new();
    };
    app.reviews.starting = true;
    app.info(match &plan.effort {
        Some(effort) => format!("starting {} review(s) at {effort} effort…", plan.prs.len()),
        None => format!("starting {} review(s)…", plan.prs.len()),
    });
    let start = Effect::StartReviews {
        prs: plan.prs,
        effort: plan.effort,
        model: plan.model,
        priority: plan.priority,
        guides: plan.guides,
        force_over_cap: false,
        selection: plan.selection,
        agents: plan.agents,
    };
    app.reviews.last_start = Some(start.clone());
    vec![start]
}

/// The user confirmed starting past the daily cost cap: resend the refused start, forced.
pub fn force_start(app: &mut App) -> Vec<Effect> {
    let Some(Effect::StartReviews {
        prs,
        effort,
        model,
        priority,
        guides,
        selection,
        agents,
        ..
    }) = app.reviews.last_start.take()
    else {
        return Vec::new();
    };
    app.reviews.starting = true;
    app.info(format!(
        "starting {} review(s) past the daily cost cap…",
        prs.len()
    ));
    vec![Effect::StartReviews {
        prs,
        effort,
        model,
        priority,
        guides,
        force_over_cap: true,
        selection,
        agents,
    }]
}

/// A guide was picked for `project`: use it, then ask whether to always use it.
pub fn choose_guide(app: &mut App, project: String, path: Option<String>) -> Vec<Effect> {
    let Some(plan) = app.reviews.plan.as_mut() else {
        return Vec::new();
    };
    let name = plan.names.get(&project).cloned().unwrap_or(project.clone());
    let (selection, dialog, choice) = match path {
        Some(path) => (
            GuideSelectionDto::Path(path.clone()),
            ConfirmDialog::new(
                format!("Always use {path} for reviews in {name}?"),
                vec![
                    "y: every review in this project uses it, without asking again".to_string(),
                    "n: only this time".to_string(),
                    "(change it later with `vett review guide`)".to_string(),
                ],
            )
            .with_key('y', "always")
            .with_no("this time only"),
            GuideChoiceDto::Always { path },
        ),
        None => (
            GuideSelectionDto::None,
            ConfirmDialog::new(
                format!("Never ask again for {name}?"),
                vec![
                    "y: reviews in this project use no guide, and vett does not ask again"
                        .to_string(),
                    "n: no guide this time; ask next time".to_string(),
                    "(change it later with `vett review guide`)".to_string(),
                ],
            )
            .with_key('y', "never ask")
            .with_no("ask next time"),
            GuideChoiceDto::Never,
        ),
    };
    plan.guides.insert(project.clone(), selection);
    app.confirm_or(
        dialog,
        Action::RememberGuide { project, choice },
        Action::ContinueStart,
    );
    Vec::new()
}

fn has_drafted_run(app: &App) -> bool {
    highlighted_request(app).is_some_and(|r| {
        runs(&app.data).iter().any(|run| {
            run.repo == r.repo
                && run.number == r.number
                && run.head_sha == r.head_sha
                && run.state == "drafted"
        })
    })
}

fn inspect_request(app: &mut App) {
    let Some(r) = highlighted_request(app).cloned() else {
        app.info("no review request selected");
        return;
    };
    let url = r.url.clone();
    let dialog = fmt::inspect_pr_dialog(
        &r.repo,
        r.number,
        &r.title,
        &r.author,
        &r.head_ref,
        &r.base_ref,
        r.is_draft,
        &r.updated_at,
        app.wall,
        &r.mergeable,
        r.ci_status.as_ref(),
        r.review_status.as_ref(),
        r.board_status.as_ref(),
        &r.url,
    )
    .with_extra('s', "review");
    let extras = vec![('s', Action::StartPrReview(None, r.repo, r.number))];
    app.confirm_with(dialog, Action::OpenUrls(vec![url]), extras);
}

fn find_run<'a>(app: &'a App, id: &str) -> Option<&'a ReviewDto> {
    runs(&app.data).iter().find(|r| r.id == id)
}

pub(crate) fn toggle_log(app: &mut App) {
    app.reviews.log_open = !app.reviews.log_open;
    if !app.reviews.log_open {
        app.reviews.log = None;
    }
}

fn inspect_run(app: &mut App) {
    let Some(run) = highlighted_run(app).cloned() else {
        app.info("no review run selected");
        return;
    };
    let sha = &run.head_sha[..run.head_sha.len().min(7)];
    let mut lines = vec![
        format!(
            "PR       {}#{}  {}",
            run.repo,
            run.number,
            one_line(&run.title)
        ),
        format!("author   @{}", run.author),
        format!("branch   {} @ {sha}", run.base_ref),
        format!("state    {}", run.state),
        format!("effort   {}", run.effort),
    ];
    if let Some(reason) = &run.reason {
        lines.push(format!("reason   {}", one_line(reason)));
    }
    if let Some(model) = &run.model {
        lines.push(format!("model    {model}"));
    }
    if run.priority != "normal" {
        lines.push(format!("priority {}", run.priority));
    }
    if run.agents > 1 {
        lines.push(format!("agents   {}", run.agents));
    }
    if let Some(cost) = run.cost_usd {
        lines.push(format!("cost     ${cost:.2}"));
    }
    lines.push(format!("URL      {}", run.url));
    let mut dialog = ConfirmDialog::new(format!("Review {} ({})", run.short_id, run.state), lines)
        .with_key('o', "open PR")
        .with_esc("close");
    let mut extras = Vec::new();
    if matches!(run.state.as_str(), "failed" | "cancelled") {
        dialog = dialog.with_extra('R', "retry");
        extras.push(('R', Action::ConfirmRetryReview(run.id.clone())));
    }
    if is_cancellable(&run.state) {
        dialog = dialog.with_extra('c', "cancel run");
        extras.push(('c', Action::ConfirmCancelReview(run.id.clone())));
    }
    if is_ended(&run.state) {
        dialog = dialog.with_extra('x', "delete");
        extras.push(('x', Action::ConfirmDeleteReview(run.id.clone())));
    }
    let log_label = if app.reviews.log_open {
        "hide log"
    } else {
        "show log"
    };
    dialog = dialog.with_extra('l', log_label);
    extras.push(('l', Action::ToggleReviewLog));
    app.confirm_with(dialog, Action::OpenUrls(vec![run.url]), extras);
}

fn open_editor(app: &mut App) {
    let run = match app.reviews.focus {
        Pane::Runs => highlighted_run(app),
        // From a request: its run, if there is one in the runs list.
        Pane::Requests => highlighted_request(app).and_then(|r| {
            runs(&app.data).iter().find(|run| {
                run.repo == r.repo && run.number == r.number && run.head_sha == r.head_sha
            })
        }),
    };
    let Some(run) = run else {
        app.info("no review run selected (J focuses the runs)");
        return;
    };
    if run.state != "drafted" {
        let text = format!(
            "review {} is {}; only a drafted review has a draft to edit",
            run.short_id, run.state
        );
        app.info(text);
        return;
    }
    let Some(draft) = run.draft.clone() else {
        app.info("the draft is not loaded yet; press r");
        return;
    };
    let session = app.reviews.sessions + 1;
    let editor = DraftEditor::new(run, draft, session);
    app.reviews.sessions = session;
    app.reviews.editor = Some(editor);
}

/// A run that failed as too large for one agent, whose question was not shown this session,
/// asks once no other dialog or the draft editor is open (and no later run of its pull
/// request was started): `y` reviews it again with as many agents as its diff takes.
pub fn prompt_too_large(app: &mut App) {
    if app.modal.is_some() || app.reviews.editor.is_some() {
        return;
    }
    let all = runs(&app.data);
    let found = all.iter().find(|r| {
        r.state == "failed"
            && r.too_large.is_some()
            && !app.reviews.too_large_shown.contains(&r.id)
            && !all.iter().any(|later| {
                later.repo == r.repo && later.number == r.number && later.queued_at > r.queued_at
            })
    });
    let Some(run) = found.cloned() else {
        return;
    };
    app.reviews.too_large_shown.insert(run.id.clone());
    ask_agents(app, &run);
}

/// Asks whether to review `run`'s pull request again with as many agents as its diff takes.
fn ask_agents(app: &mut App, run: &ReviewDto) {
    let Some(too_large) = run.too_large else {
        return;
    };
    let mib = |b: u64| b.div_ceil(1024 * 1024);
    let agents = too_large.agents;
    let lines = vec![
        format!(
            "PR       {}#{}  {}",
            run.repo,
            run.number,
            one_line(&run.title)
        ),
        format!(
            "diff     {} MiB; one agent reviews at most {} MiB",
            mib(too_large.diff_bytes),
            mib(too_large.limit_bytes)
        ),
        String::new(),
        format!("Review it with {agents} agents? Each reviews part of the files, all at"),
        "once, and their findings come back as one draft to check before posting.".to_string(),
        format!("It costs about as much as {agents} reviews."),
    ];
    let dialog = ConfirmDialog::new(
        format!("{}#{} is too large for one agent", run.repo, run.number),
        lines,
    )
    .with_key('y', format!("review with {agents} agents"))
    .with_no("not now (R asks again)");
    app.confirm(dialog, start_again(run, Some(agents)));
}

/// Starts `run`'s pull request again with its effort, model and priority.
fn start_again(run: &ReviewDto, agents: Option<u32>) -> Action {
    Action::StartReviews {
        prs: vec![ReviewPrRef {
            project: run.project_id.clone(),
            number: run.number,
        }],
        effort: Some(run.effort.clone()),
        model: run.model.clone(),
        priority: Some(run.priority.clone()),
        selection: vett_api::SelectionRequestDto::default(),
        agents,
    }
}

pub(crate) fn confirm_cancel_by_id(app: &mut App, id: &str) {
    let Some(run) = find_run(app, id).cloned() else {
        app.info("no review run selected");
        return;
    };
    confirm_cancel_run(app, &run);
}

fn cancel(app: &mut App) {
    if app.reviews.focus != Pane::Runs {
        app.info("c cancels a review run (J focuses the runs)");
        return;
    }
    let Some(run) = highlighted_run(app).cloned() else {
        app.info("no review run selected");
        return;
    };
    confirm_cancel_run(app, &run);
}

fn confirm_cancel_run(app: &mut App, run: &ReviewDto) {
    if !is_cancellable(&run.state) {
        let text = format!("review {} already {}", run.short_id, run.state);
        app.info(text);
        return;
    }
    let mut lines = vec![
        format!(
            "PR      {}#{}  {}",
            run.repo,
            run.number,
            one_line(&run.title)
        ),
        format!("state   {}", run.state),
        format!("effort  {}", run.effort),
    ];
    if let Some(model) = &run.model {
        lines.push(format!("model   {model}"));
    }
    if run.priority != "normal" {
        lines.push(format!("priority {}", run.priority));
    }
    if run.state == "drafted" {
        lines.push("The draft is discarded; nothing is posted.".to_string());
    }
    let dialog = ConfirmDialog::new(format!("Cancel review {}?", run.short_id), lines);
    let id = run.id.clone();
    app.confirm(dialog, Action::CancelReview { id });
}

/// Whether a run in `state` has ended and may be deleted.
fn is_ended(state: &str) -> bool {
    matches!(state, "drafted" | "posted" | "failed" | "cancelled")
}

pub(crate) fn confirm_delete_by_id(app: &mut App, id: &str) {
    let Some(run) = find_run(app, id).cloned() else {
        app.info("no review run selected");
        return;
    };
    confirm_delete_run(app, &run);
}

/// `D` / `x`: removes the highlighted ended run from the list, after asking; the dialog's `a`
/// removes every ended run of the same pull request.
fn delete(app: &mut App) {
    if app.reviews.focus != Pane::Runs {
        app.info("D deletes a review run (J focuses the runs)");
        return;
    }
    let Some(run) = highlighted_run(app).cloned() else {
        app.info("no review run selected");
        return;
    };
    confirm_delete_run(app, &run);
}

fn confirm_delete_run(app: &mut App, run: &ReviewDto) {
    if !is_ended(&run.state) {
        let text = format!(
            "review {} is {}; cancel it (c) before deleting it",
            run.short_id, run.state
        );
        app.info(text);
        return;
    }
    let same: Vec<&ReviewDto> = runs(&app.data)
        .iter()
        .filter(|r| r.repo == run.repo && r.number == run.number && is_ended(&r.state))
        .collect();
    let mut lines = vec![
        format!(
            "PR      {}#{}  {}",
            run.repo,
            run.number,
            one_line(&run.title)
        ),
        format!("state   {}", run.state),
    ];
    if run.state == "drafted" {
        lines.push("Its draft is discarded; nothing is posted.".to_string());
    }
    lines.push("It is removed from the list with its agent log.".to_string());
    let one = Action::DeleteReviews {
        ids: vec![run.id.clone()],
    };
    let title = format!("Delete review {}?", run.short_id);
    if same.len() > 1 {
        let counts: Vec<String> = ["drafted", "posted", "failed", "cancelled"]
            .iter()
            .filter_map(|s| {
                let n = same.iter().filter(|r| r.state == *s).count();
                (n > 0).then(|| format!("{n} {s}"))
            })
            .collect();
        lines.push(format!(
            "a deletes all {} ended runs of {}#{} ({}); drafts among them are discarded.",
            same.len(),
            run.repo,
            run.number,
            counts.join(", ")
        ));
        let all = Action::DeleteReviews {
            ids: same.iter().map(|r| r.id.clone()).collect(),
        };
        let dialog = ConfirmDialog::new(title, lines)
            .with_key('y', "delete")
            .with_alt('a', format!("delete all {}", same.len()));
        app.confirm_alt(dialog, one, all);
    } else {
        let dialog = ConfirmDialog::new(title, lines).with_key('y', "delete");
        app.confirm(dialog, one);
    }
}

/// `d` in the draft editor: discards the draft (the run stays as cancelled), or with `x`
/// discards it and deletes the run, after asking. Nothing is posted.
fn confirm_discard(app: &mut App) {
    let Some(ed) = app.reviews.editor.as_ref() else {
        return;
    };
    if ed.state != "drafted" {
        let text = format!(
            "review {} is {}; it has no draft to discard (esc goes back)",
            ed.short_id, ed.state
        );
        app.info(text);
        return;
    }
    if let Some(busy) = ed.busy {
        app.info(match busy {
            Busy::Saving => "wait: saving the draft…",
            Busy::Posting => "wait: posting the review…",
        });
        return;
    }
    let mut lines = vec![
        format!("PR      {}#{}  {}", ed.repo, ed.number, one_line(&ed.title)),
        "Nothing is posted.".to_string(),
        "y discards the draft; the run stays listed as cancelled.".to_string(),
        "x discards it and deletes the run from the list, with its agent log.".to_string(),
    ];
    if ed.dirty() {
        lines.push("The unsaved changes are lost too.".to_string());
    }
    let id = ed.id.clone();
    let dialog = ConfirmDialog::new(
        format!("Discard the draft of review {}?", ed.short_id),
        lines,
    )
    .with_key('y', "discard")
    .with_alt('x', "discard and delete");
    app.confirm_alt(
        dialog,
        Action::DiscardReviewDraft {
            id: id.clone(),
            delete: false,
        },
        Action::DiscardReviewDraft { id, delete: true },
    );
}

pub(crate) fn confirm_retry_by_id(app: &mut App, id: &str) {
    let Some(run) = find_run(app, id).cloned() else {
        app.info("no review run selected");
        return;
    };
    confirm_retry_run(app, &run);
}

/// Starts the highlighted failed or cancelled run's PR again at its effort, after asking.
fn retry(app: &mut App) {
    if app.reviews.focus != Pane::Runs {
        app.info("R retries a review run (J focuses the runs)");
        return;
    }
    let Some(run) = highlighted_run(app).cloned() else {
        app.info("no review run selected");
        return;
    };
    confirm_retry_run(app, &run);
}

fn confirm_retry_run(app: &mut App, run: &ReviewDto) {
    if !matches!(run.state.as_str(), "failed" | "cancelled") {
        let text = format!(
            "review {} is {}; only failed or cancelled runs are retried",
            run.short_id, run.state
        );
        app.info(text);
        return;
    }
    let mut lines = vec![
        format!(
            "PR      {}#{}  {}",
            run.repo,
            run.number,
            one_line(&run.title)
        ),
        format!("effort  {}", run.effort),
    ];
    if let Some(model) = &run.model {
        lines.push(format!("model   {model}"));
    }
    if run.priority != "normal" {
        lines.push(format!("priority {}", run.priority));
    }
    if let Some(reason) = &run.reason {
        lines.push(format!("was     {}: {}", run.state, one_line(reason)));
    }
    if run.too_large.is_some() {
        ask_agents(app, run);
        return;
    }
    if run.agents > 1 {
        lines.push(format!("agents  up to {}", run.agents));
    }
    let dialog = ConfirmDialog::new(format!("Retry review {}?", run.short_id), lines);
    let agents = (run.agents > 1).then_some(run.agents);
    app.confirm(dialog, start_again(run, agents));
}

fn editor_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let ed = app.reviews.editor.as_mut()?;
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            if ed.dirty() {
                let dialog = ConfirmDialog::new(
                    "Discard unsaved changes?",
                    vec![
                        format!("The draft of review {} has unsaved changes.", ed.short_id),
                        "y discards them; n keeps editing (w saves).".to_string(),
                    ],
                );
                app.confirm(dialog, Action::DiscardDraft);
            } else {
                app.reviews.editor = None;
            }
            return Some(Vec::new());
        }
        KeyCode::Char('o') => return Some(vec![Effect::OpenUrl(ed.url.clone())]),
        KeyCode::Char('i') => {
            let Some(i) = ed.selected() else {
                app.info("no comment to turn into an issue");
                return Some(Vec::new());
            };
            let source = vett_api::ReviewFindingRef {
                review: ed.id.clone(),
                comment: i + 1,
            };
            let repo = ed.repo.clone();
            return Some(super::author::open_issue(app, &repo, None, Some(source)));
        }
        KeyCode::Char('d') => {
            confirm_discard(app);
            return Some(Vec::new());
        }
        KeyCode::Char('P') => {
            // The bulk post sends stored drafts only: this one's unsaved edits would be lost.
            app.info("P posts several reviews from the runs pane: save (w), then esc back");
            return Some(Vec::new());
        }
        KeyCode::Char('p') if app.reviews.bulk.is_some() => {
            app.info("wait: reviews are being posted…");
            return Some(Vec::new());
        }
        KeyCode::Char(' ' | 'e' | 'S' | 'v' | 'w' | 'p') => {}
        _ => return None,
    }
    // Editing keys from here on.
    if ed.state != "drafted" {
        let text = format!(
            "review {} is {}; it can no longer be edited (esc goes back)",
            ed.short_id, ed.state
        );
        app.info(text);
        return Some(Vec::new());
    }
    if let Some(busy) = ed.busy {
        app.info(match busy {
            Busy::Saving => "wait: saving the draft…",
            Busy::Posting => "wait: posting the review…",
        });
        return Some(Vec::new());
    }
    let (review_id, session) = (ed.id.clone(), ed.session);
    let effects = match key.code {
        KeyCode::Char(' ') => {
            if let Some(i) = ed.selected() {
                let c = &mut ed.draft.comments[i];
                c.included = !c.included;
            }
            Vec::new()
        }
        KeyCode::Char('e') => {
            if let Some(i) = ed.selected() {
                vec![Effect::Edit {
                    initial: ed.draft.comments[i].body.clone(),
                    suffix: ".md".to_string(),
                    target: EditTarget::ReviewComment {
                        review_id,
                        session,
                        index: i,
                    },
                }]
            } else {
                app.info("no comment to edit");
                Vec::new()
            }
        }
        KeyCode::Char('S') => vec![Effect::Edit {
            initial: ed.draft.summary.clone(),
            suffix: ".md".to_string(),
            target: EditTarget::ReviewSummary { review_id, session },
        }],
        KeyCode::Char('v') => {
            ed.draft.verdict = next_verdict(&ed.draft.verdict).to_string();
            Vec::new()
        }
        KeyCode::Char('w') => save(app, false),
        KeyCode::Char('p') => save(app, true),
        _ => Vec::new(),
    };
    Some(effects)
}

/// The verdict after `v` (in [`REVIEW_VERDICTS`] order, wrapping). A legacy verdict that is
/// not in the list (`comment`) goes to the first.
pub fn next_verdict(verdict: &str) -> &'static str {
    let i = REVIEW_VERDICTS
        .iter()
        .position(|v| *v == verdict)
        .map_or(0, |i| (i + 1) % REVIEW_VERDICTS.len());
    REVIEW_VERDICTS[i]
}

/// `w` (and `p` first): PUTs a changed draft. With `then_post`, opens the post confirm right
/// away when nothing changed, or once the save succeeds.
fn save(app: &mut App, then_post: bool) -> Vec<Effect> {
    let Some(ed) = app.reviews.editor.as_mut() else {
        return Vec::new();
    };
    if !REVIEW_VERDICTS.contains(&ed.draft.verdict.as_str()) {
        let message = format!(
            "a review must approve or request changes: press v to change the {} verdict",
            ed.draft.verdict
        );
        app.error(message);
        return Vec::new();
    }
    if !ed.dirty() {
        if then_post {
            open_post_confirm(app);
        } else {
            app.info("no changes to save");
        }
        return Vec::new();
    }
    ed.busy = Some(Busy::Saving);
    ed.post_after_save = then_post;
    let effect = Effect::SaveDraft {
        id: ed.id.clone(),
        draft: ed.draft.clone(),
    };
    app.info("saving the draft…");
    vec![effect]
}

/// The confirm dialog listing exactly what posting sends: the verdict, the summary and every
/// included comment with its location.
pub fn post_dialog(ed: &DraftEditor) -> ConfirmDialog {
    let d = &ed.saved;
    let mut lines = vec![
        format!(
            "PR       {}#{}  {}",
            ed.repo,
            ed.number,
            one_line(&ed.title)
        ),
        format!("verdict  {}", d.verdict),
    ];
    let summary = fmt::draft_text(&d.summary);
    if summary.trim().is_empty() {
        lines.push("summary  (none)".to_string());
    } else {
        lines.push("summary:".to_string());
        lines.extend(summary.lines().map(|l| format!("  {l}")));
    }
    let included: Vec<&DraftCommentDto> = d.comments.iter().filter(|c| c.included).collect();
    lines.push(format!(
        "comments {} of {} included:",
        included.len(),
        d.comments.len()
    ));
    if included.is_empty() {
        lines.push("  (none)".to_string());
    }
    for c in &included {
        lines.push(format!("  [{}] {}", c.severity, location(c)));
        let body = fmt::draft_text(&c.body);
        lines.extend(body.lines().map(|l| format!("      {l}")));
    }
    let excluded = d.comments.len() - included.len();
    if excluded > 0 {
        lines.push(format!(
            "({excluded} excluded comment(s) will not be posted)"
        ));
    }
    ConfirmDialog::new(
        format!("Post review on {}#{} to GitHub?", ed.repo, ed.number),
        lines,
    )
    .with_key('y', "post")
}

fn open_post_confirm(app: &mut App) {
    let Some(ed) = app.reviews.editor.as_ref() else {
        return;
    };
    let dialog = post_dialog(ed);
    let action = Action::PostReview {
        id: ed.id.clone(),
        allow_stale: false,
        expected: ed.saved.clone(),
    };
    app.confirm(dialog, action);
}

/// A confirmed post.
pub fn post(app: &mut App, id: String, allow_stale: bool, expected: ReviewDraftDto) -> Vec<Effect> {
    if let Some(ed) = app.reviews.editor.as_mut().filter(|e| e.id == id) {
        ed.busy = Some(Busy::Posting);
    }
    app.info(if allow_stale {
        "posting the review (allowing a stale head)…"
    } else {
        "posting the review…"
    });
    vec![Effect::PostReview {
        id,
        allow_stale,
        expected,
    }]
}

// ---- bulk post ----

/// `P`: the checked drafted runs the filter shows, else the highlighted one (runs pane); then
/// a confirm that
/// lists each review. The drafts are the stored ones as fetched now; each is sent as the
/// draft the daemon must still hold.
fn confirm_bulk_post(app: &mut App) -> Vec<Effect> {
    if let Some(bulk) = &app.reviews.bulk {
        let text = format!(
            "wait: {} of {} reviews posted so far…",
            bulk.results.len(),
            bulk.items.len()
        );
        app.info(text);
        return Vec::new();
    }
    let mut chosen: Vec<&ReviewDto> = visible_runs(app)
        .into_iter()
        .filter(|r| app.reviews.runs.is_checked(&r.id) && is_postable(r))
        .collect();
    if chosen.is_empty() && app.reviews.focus == Pane::Runs {
        match highlighted_run(app) {
            Some(run) if is_postable(run) => chosen.push(run),
            Some(run) => {
                let text = format!(
                    "review {} is {}; only a drafted review can be posted",
                    run.short_id, run.state
                );
                app.info(text);
                return Vec::new();
            }
            None => {}
        }
    }
    if chosen.is_empty() {
        app.info("no drafted review selected (J focuses the runs, space selects)");
        return Vec::new();
    }
    let items: Vec<BulkPostItem> = chosen
        .iter()
        .filter_map(|r| {
            Some(BulkPostItem {
                id: r.id.clone(),
                short_id: r.short_id.clone(),
                pr: format!("{}#{}", r.repo, r.number),
                title: r.title.clone(),
                expected: r.draft.clone()?,
            })
        })
        .collect();
    if items.len() > 1 && !super::settings::flag(app, None, "confirm.bulk", true) {
        // confirm.bulk off: post at once (a stale head is still refused).
        return post_many(app, items, false);
    }
    let dialog = bulk_post_dialog(&items);
    app.confirm_alt(
        dialog,
        Action::PostReviews {
            items: items.clone(),
            allow_stale: false,
        },
        Action::PostReviews {
            items,
            allow_stale: true,
        },
    );
    Vec::new()
}

/// The confirm of a bulk post: one block per review with its PR and title, verdict marker,
/// included comment count and the first line of its summary.
pub fn bulk_post_dialog(items: &[BulkPostItem]) -> ConfirmDialog {
    let n = items.len();
    let mut lines = vec![
        "Posted one after another, as you; a failure skips only that review.".to_string(),
        "The stored drafts are posted (unsaved editor changes are not).".to_string(),
    ];
    for item in items {
        let d = &item.expected;
        let marker = match d.verdict.as_str() {
            "approve" => "✔",
            "request_changes" => "✘",
            "comment" => "●",
            _ => "?",
        };
        let included = d.comments.iter().filter(|c| c.included).count();
        let summary = preview(&d.summary);
        lines.push(String::new());
        lines.push(format!("{marker} {}  {}", item.pr, one_line(&item.title)));
        lines.push(format!(
            "    {} · {included} of {} comments included · review {}",
            one_line(&d.verdict),
            d.comments.len(),
            item.short_id
        ));
        lines.push(format!(
            "    {}",
            if summary.trim().is_empty() {
                "(no summary)".to_string()
            } else {
                summary
            }
        ));
    }
    ConfirmDialog::new(
        format!(
            "Post {n} review{} to GitHub?",
            if n == 1 { "" } else { "s" }
        ),
        lines,
    )
    .with_key('y', "post all")
    .with_alt('f', "post all, allowing stale heads")
    .with_marks()
}

/// A confirmed bulk post.
pub fn post_many(app: &mut App, items: Vec<BulkPostItem>, allow_stale: bool) -> Vec<Effect> {
    if app.reviews.bulk.is_some() {
        app.info("wait: reviews are being posted…");
        return Vec::new();
    }
    app.info(format!(
        "posting {} review(s){}…",
        items.len(),
        if allow_stale {
            " (allowing stale heads)"
        } else {
            ""
        }
    ));
    app.reviews.bulk = Some(BulkPost {
        items: items.clone(),
        allow_stale,
        results: Vec::new(),
    });
    vec![Effect::PostReviews { items, allow_stale }]
}

fn outcome_label(outcome: PostOutcome) -> &'static str {
    match outcome {
        PostOutcome::Posted => "posted",
        PostOutcome::Stale => "stale",
        PostOutcome::Refused => "refused",
        PostOutcome::Ambiguous => "MAY ALREADY BE POSTED",
        PostOutcome::Error => "error",
    }
}

/// One review of the bulk post ended: recorded, and said in the status line.
/// A `Msg::BulkPostProgress` or `Msg::BulkPostFinished`.
pub fn on_bulk_msg(app: &mut App, msg: crate::msg::Msg) -> Vec<Effect> {
    match msg {
        crate::msg::Msg::BulkPostProgress { index, id, result } => {
            on_bulk_progress(app, index, &id, &result);
            Vec::new()
        }
        crate::msg::Msg::BulkPostFinished { error } => on_bulk_finished(app, error.as_ref()),
        _ => Vec::new(),
    }
}

pub fn on_bulk_progress(
    app: &mut App,
    index: usize,
    id: &str,
    result: &Result<Box<ReviewDto>, ErrorBody>,
) {
    let Some(bulk) = app.reviews.bulk.as_mut() else {
        return;
    };
    let Some(item) = bulk.items.get(index).filter(|i| i.id == id) else {
        return;
    };
    let (outcome, detail, unrecorded) = match result {
        Ok(run) => (PostOutcome::Posted, run.url.clone(), false),
        Err(e) => (
            posting::classify_post_error(e),
            describe(e),
            posting::is_posted_unrecorded(e),
        ),
    };
    bulk.results.push(BulkResult {
        id: id.to_string(),
        pr: item.pr.clone(),
        outcome,
        detail,
        unrecorded,
    });
    let text = format!(
        "posting reviews {}/{}: {} {}",
        bulk.results.len(),
        bulk.items.len(),
        item.pr,
        if unrecorded {
            "IS ALREADY POSTED (not recorded)"
        } else {
            outcome_label(outcome)
        }
    );
    if matches!(outcome, PostOutcome::Posted) {
        app.info(text);
    } else {
        app.error(text);
    }
}

/// The bulk post ended: the results in a notice (ambiguous ones first and loud), stale ones
/// left selected so that `P` then `f` posts them anyway.
pub fn on_bulk_finished(app: &mut App, error: Option<&ErrorBody>) -> Vec<Effect> {
    let Some(bulk) = app.reviews.bulk.take() else {
        return Vec::new();
    };
    let count = |o: PostOutcome| bulk.results.iter().filter(|r| r.outcome == o).count();
    let posted = count(PostOutcome::Posted);
    let total = bulk.items.len();
    let mut lines = Vec::new();
    let ambiguous: Vec<&BulkResult> = bulk
        .results
        .iter()
        .filter(|r| r.outcome == PostOutcome::Ambiguous)
        .collect();
    if !ambiguous.is_empty() {
        lines.push("THESE REVIEWS MAY ALREADY BE POSTED:".to_string());
        lines.extend(ambiguous.iter().map(|r| format!("  {}", r.pr)));
        lines.push("Check them on GitHub before posting again; they are not retried.".to_string());
        lines.push(String::new());
    }
    let unrecorded: Vec<&BulkResult> = bulk.results.iter().filter(|r| r.unrecorded).collect();
    if !unrecorded.is_empty() {
        lines.push(
            "THESE REVIEWS ARE ALREADY POSTED on GitHub (vett could not record it):".to_string(),
        );
        lines.extend(unrecorded.iter().map(|r| format!("  {}", r.pr)));
        lines.push(
            "Do NOT post them again: vett records them at the next post or edit.".to_string(),
        );
        lines.push(String::new());
    }
    for r in &bulk.results {
        lines.push(format!("{:<9} {}", outcome_label(r.outcome), r.pr));
        lines.push(format!("          {}", one_line(&r.detail)));
    }
    for item in &bulk.items[bulk.results.len().min(total)..] {
        lines.push(format!("not posted {}", item.pr));
    }
    if let Some(e) = error {
        lines.push(String::new());
        lines.push(format!("The bulk post stopped: {}", describe(e)));
    }
    let stale: Vec<&str> = bulk
        .results
        .iter()
        .filter(|r| r.outcome == PostOutcome::Stale)
        .map(|r| r.id.as_str())
        .collect();
    app.reviews.runs.clear_checked();
    for id in &stale {
        app.reviews.runs.toggle(id);
    }
    if !stale.is_empty() {
        lines.push(String::new());
        lines.push(
            "Stale reviews were written for an older commit; they stay selected: P then f posts them anyway."
                .to_string(),
        );
    }
    let mut parts = vec![format!("posted {posted} of {total}")];
    for (o, what) in [
        (PostOutcome::Stale, "stale"),
        (PostOutcome::Refused, "refused"),
        (PostOutcome::Ambiguous, "may already be posted"),
        (PostOutcome::Error, "failed"),
    ] {
        let n = count(o);
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    let summary = parts.join(", ");
    if posted == total && error.is_none() {
        app.info(summary.clone());
    } else {
        app.error(summary.clone());
    }
    let mut title = summary;
    if let Some(first) = title.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    show_bulk_results(app, &bulk, title, lines);
    refetch_reviews(app)
}

/// The bulk post's results; with `open_in_browser.after_review_post`, asking once whether
/// to open the posted pull requests.
fn show_bulk_results(app: &mut App, bulk: &BulkPost, title: String, mut lines: Vec<String>) {
    let urls: Vec<String> = bulk
        .results
        .iter()
        .filter(|r| r.outcome == PostOutcome::Posted && !r.detail.is_empty())
        .filter(|r| {
            let project = runs(&app.data)
                .iter()
                .find(|run| run.id == r.id)
                .map(|run| run.project_id.clone());
            super::settings::flag(
                app,
                project.as_deref(),
                "open_in_browser.after_review_post",
                false,
            )
        })
        .map(|r| r.detail.clone())
        .collect();
    if urls.is_empty() {
        app.modal = Some(Modal::Notice(Notice::new(title, lines)));
        return;
    }
    let n = urls.len();
    lines.push(String::new());
    lines.push(format!(
        "Open the {n} posted pull request{} in the browser?",
        if n == 1 { "" } else { "s" }
    ));
    let dialog = ConfirmDialog::new(title, lines)
        .with_key('y', format!("open {n}"))
        .with_no("close");
    app.confirm(dialog, Action::OpenUrls(urls));
}

pub fn nav(app: &mut App, nav: Nav) {
    if let Some(ed) = app.reviews.editor.as_mut() {
        let len = ed.draft.comments.len();
        ed.sel.nav(nav, len);
        return;
    }
    match app.reviews.focus {
        Pane::Requests => {
            let len = visible_requests(app).len();
            app.reviews.requests.nav(nav, len);
        }
        Pane::Runs => {
            let len = visible_runs(app).len();
            app.reviews.runs.nav(nav, len);
        }
    }
}

// ---- results ----

/// Called for every loaded resource (not only [`SHOWN`] ones).
pub fn on_loaded(app: &mut App, resource: Resource) {
    match resource {
        Resource::ReviewRequests => {
            follow(app);
            // Checks of requests the filter hides are kept; only gone requests drop out.
            let keys: Vec<String> = requests(&app.data).iter().map(request_key).collect();
            app.reviews.requests.retain(keys.iter().map(String::as_str));
        }
        Resource::Reviews => {
            follow(app);
            let runs = runs(&app.data);
            // Only drafted runs stay selected (posted or cancelled ones drop out).
            app.reviews.runs.retain(
                runs.iter()
                    .filter(|r| is_postable(r))
                    .map(|r| r.id.as_str()),
            );
            if let Some(ed) = app.reviews.editor.as_mut()
                && let Some(run) = runs.iter().find(|r| r.id == ed.id)
            {
                ed.state.clone_from(&run.state);
            }
        }
        _ => {}
    }
}

/// Puts both cursors back on their rows among the shown ones (after a refetch or a filter
/// change).
pub fn follow(app: &mut App) {
    let keys: Vec<String> = visible_requests(app).into_iter().map(request_key).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.reviews.requests.follow(&keys);
    let keys: Vec<String> = visible_runs(app).iter().map(|r| r.id.clone()).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.reviews.runs.follow(&keys);
}

/// Remembers the highlighted request and run so a refetch keeps the cursors on them (`enter`
/// and `c` must act on the run that is highlighted, even after new runs were listed above it).
pub fn remember(app: &mut App) {
    let request = highlighted_request(app).map(request_key);
    app.reviews.requests.remember(request.as_deref());
    let run = highlighted_run(app).map(|r| r.id.clone());
    app.reviews.runs.remember(run.as_deref());
}

/// Results of review effects (`Done` variants other than builds').
pub fn on_done(app: &mut App, done: Done) -> Vec<Effect> {
    match done {
        Done::BuildCancelled(_)
        | Done::BuildQueued(_)
        | Done::ItemUpdated(_)
        | Done::Written(_)
        | Done::MilestoneChanged(_)
        | Done::Launched { .. }
        | Done::ShellOpened { .. }
        | Done::VscodeOpened { .. }
        | Done::TaskCreated { .. }
        | Done::TaskUpdated(_)
        | Done::TaskAbandoned { .. }
        | Done::TaskDeleted { .. } => Vec::new(),
        Done::ReviewsStarted { runs, requested_at } => {
            app.reviews.starting = false;
            let existing = runs
                .iter()
                .filter(|r| already_existed(&app.data, r, requested_at))
                .count();
            let started = runs.len() - existing;
            app.reviews.requests.clear_checked();
            app.info(format!("started {started}, already running {existing}"));
            refetch_reviews(app)
        }
        Done::ReviewsDeleted { deleted, failed } => on_deleted(app, &deleted, &failed),
        Done::ReviewCancelled(run) => {
            app.info(format!(
                "review {} ({}#{}): {}",
                run.short_id, run.repo, run.number, run.state
            ));
            refetch_reviews(app)
        }
        Done::DraftSaved(run) => {
            let post = match app.reviews.editor.as_mut().filter(|e| e.id == run.id) {
                Some(ed) => {
                    ed.busy = None;
                    // The daemon's copy (it may normalise); nothing was edited meanwhile.
                    if let Some(draft) = &run.draft {
                        ed.saved = draft.clone();
                        ed.draft = draft.clone();
                    } else {
                        ed.saved = ed.draft.clone();
                    }
                    ed.state.clone_from(&run.state);
                    std::mem::take(&mut ed.post_after_save)
                }
                None => false,
            };
            if post {
                open_post_confirm(app);
            } else {
                app.info(format!("saved the draft of review {}", run.short_id));
            }
            app.request(&[Resource::Reviews])
        }
        Done::GuideRemembered(info) => {
            let text = match &info.remembered {
                Some(GuideChoiceDto::Always { path }) => {
                    format!("reviews in {} will always use {path}", info.project)
                }
                Some(GuideChoiceDto::Never) => {
                    format!("reviews in {} use no guide; not asking again", info.project)
                }
                None => format!("forgot the review guide of {}", info.project),
            };
            app.info(text);
            Vec::new()
        }
        Done::ReviewPosted(run) => {
            if let Some(ed) = app.reviews.editor.as_mut().filter(|e| e.id == run.id) {
                ed.busy = None;
                ed.state.clone_from(&run.state);
            }
            app.info(format!(
                "posted review {} on {}#{}",
                run.short_id, run.repo, run.number
            ));
            let mut effects = refetch_reviews(app);
            if super::settings::flag(
                app,
                Some(&run.project_id),
                "open_in_browser.after_review_post",
                false,
            ) {
                effects.push(Effect::OpenUrl(run.url.clone()));
            }
            effects
        }
    }
}

/// A run `start_reviews` returned that it did not create: one we already listed, one past
/// `queued`, or one queued before the request (whole seconds, like the CLI).
fn already_existed(data: &Data, run: &ReviewDto, requested_at: jiff::Timestamp) -> bool {
    if runs(data).iter().any(|r| r.id == run.id) || run.state != "queued" {
        return true;
    }
    run.queued_at
        .parse::<jiff::Timestamp>()
        .is_ok_and(|q| q.as_second() < requested_at.as_second())
}

/// Deleted runs leave the list (and the editor, if it shows one) at once; a failure is
/// said with the first one's reason.
fn on_deleted(app: &mut App, deleted: &[ReviewDto], failed: &[(String, ErrorBody)]) -> Vec<Effect> {
    if let Some(list) = app.data.reviews.as_mut() {
        list.retain(|r| !deleted.iter().any(|d| d.id == r.id));
    }
    if app
        .reviews
        .editor
        .as_ref()
        .is_some_and(|ed| deleted.iter().any(|d| d.id == ed.id))
    {
        app.reviews.editor = None;
    }
    let done = match deleted {
        [run] => format!(
            "deleted review {} ({}#{})",
            run.short_id, run.repo, run.number
        ),
        runs => format!("deleted {} reviews", runs.len()),
    };
    match failed.first() {
        None => app.info(done),
        Some((id, error)) => {
            let short = &id[id.len().saturating_sub(8)..];
            let more = match failed.len() {
                1 => String::new(),
                n => format!(" (and {} more)", n - 1),
            };
            app.error(format!(
                "{done}; cannot delete review {short}: {}{more}",
                describe(error)
            ));
        }
    }
    refetch_reviews(app)
}

fn refetch_reviews(app: &mut App) -> Vec<Effect> {
    app.request(&[
        Resource::Reviews,
        Resource::Status,
        Resource::ReviewRequests,
    ])
}

pub fn on_save_failed(app: &mut App, id: &str, error: &ErrorBody) {
    if let Some(ed) = app.reviews.editor.as_mut().filter(|e| e.id == id) {
        ed.busy = None;
        ed.post_after_save = false;
    }
    app.error(format!("cannot save the draft: {}", describe(error)));
}

pub fn on_start_failed(app: &mut App, error: &ErrorBody) {
    app.reviews.starting = false;
    if error.code == vett_api::ErrorCode::Refused && app.reviews.last_start.is_some() {
        let count = match &app.reviews.last_start {
            Some(Effect::StartReviews { prs, .. }) => prs.len(),
            _ => 0,
        };
        app.confirm(
            ConfirmDialog::new(
                "Daily cost cap reached",
                vec![
                    error.message.clone(),
                    String::new(),
                    format!("Start these {count} review(s) anyway, past the cap?"),
                ],
            ),
            crate::app::Action::ForceStartReviews,
        );
        return;
    }
    app.reviews.last_start = None;
    app.error(format!("cannot start the reviews: {}", describe(error)));
}

pub fn on_post_failed(
    app: &mut App,
    id: &str,
    allow_stale: bool,
    expected: ReviewDraftDto,
    error: &ErrorBody,
) -> Vec<Effect> {
    if let Some(ed) = app.reviews.editor.as_mut().filter(|e| e.id == id) {
        ed.busy = None;
    }
    let url = app
        .reviews
        .editor
        .as_ref()
        .filter(|e| e.id == id)
        .map(|e| e.url.clone());
    let mut lines = vec![error.message.clone()];
    lines.extend(error.hint.clone());
    if error.message.contains("already posted") && !error.message.contains("may already") {
        lines.insert(0, "THE REVIEW IS ALREADY POSTED on GitHub.".to_string());
        lines.push(String::new());
        lines.push("Do NOT post it again: vett records it at the next post or edit.".to_string());
        lines.extend(url);
        app.error("the review is already posted on GitHub: do NOT post it again");
        app.modal = Some(Modal::Notice(Notice::new(
            "The review is already posted",
            lines,
        )));
        return app.request(&[Resource::Reviews]);
    }
    if error.message.contains("may already be posted") {
        lines.insert(0, "THE REVIEW MAY ALREADY BE POSTED.".to_string());
        lines.push(String::new());
        lines.push("Check the PR on GitHub before posting again.".to_string());
        lines.extend(url);
        app.error("the review may already be posted: check GitHub before posting again");
        app.modal = Some(Modal::Notice(Notice::new(
            "The review may already be posted",
            lines,
        )));
        return app.request(&[Resource::Reviews]);
    }
    if error.code == ErrorCode::Conflict && error.message.contains("head moved") && !allow_stale {
        lines.push(String::new());
        lines.push("The draft was written for an older commit; its lines may be off.".to_string());
        lines.push("press f to post anyway (allow stale)".to_string());
        app.error(format!(
            "{} — press f to post anyway (allow stale)",
            error.message
        ));
        let dialog = ConfirmDialog::new("PR head moved since the draft", lines)
            .with_key('f', "post anyway (allow stale)");
        app.confirm(
            dialog,
            Action::PostReview {
                id: id.to_string(),
                allow_stale: true,
                expected,
            },
        );
        return Vec::new();
    }
    let text = match &error.hint {
        Some(hint) => format!("cannot post the review: {} ({hint})", error.message),
        None => format!("cannot post the review: {}", error.message),
    };
    app.error(text);
    // E.g. the draft changed since it was shown: show the current one.
    app.request(&[Resource::Reviews])
}

/// Follows the highlighted run with the log tail while the log pane is open.
pub fn poll(app: &mut App) -> Vec<Effect> {
    if !app.reviews.log_open || app.reviews.editor.is_some() {
        return Vec::new();
    }
    let Some(run) = highlighted_run(app) else {
        app.reviews.log = None;
        return Vec::new();
    };
    let id = run.id.clone();
    let now = app.now;
    let log = match &mut app.reviews.log {
        Some(log) if log.id == id => log,
        slot => slot.insert(LogTail::new(&id)),
    };
    match log.next_read(now) {
        Some(offset) => vec![Effect::FetchReviewLog { id, offset }],
        None => Vec::new(),
    }
}

/// A `Msg::ReviewLog` or `Msg::ReviewLogFailed`.
pub fn on_log_msg(app: &mut App, msg: crate::msg::Msg) {
    match msg {
        crate::msg::Msg::ReviewLog { id, chunk } => on_log(app, &id, &chunk),
        crate::msg::Msg::ReviewLogFailed { id, error } => on_log_failed(app, &id, error),
        _ => {}
    }
}

pub fn on_log(app: &mut App, id: &str, chunk: &ReviewLogDto) {
    if let Some(log) = app.reviews.log.as_mut().filter(|l| l.id == id) {
        log.apply(chunk);
    }
}

pub fn on_log_failed(app: &mut App, id: &str, error: String) {
    if let Some(log) = app.reviews.log.as_mut().filter(|l| l.id == id) {
        log.failed(error);
    }
}

pub fn on_resumed(_app: &mut App, _tag: &str) -> Vec<Effect> {
    Vec::new()
}

/// The editor returned `text` for a comment body or the summary. Applied only if the same
/// editor session is still open and still accepts edits.
pub fn on_edited(app: &mut App, target: &EditTarget, text: &str) -> Vec<Effect> {
    let text = text.trim_end().to_string();
    let (review_id, session) = match target {
        EditTarget::ReviewComment {
            review_id, session, ..
        }
        | EditTarget::ReviewSummary { review_id, session } => (review_id, *session),
        EditTarget::AuthorBody { .. } | EditTarget::Workflow(_) => return Vec::new(),
    };
    let Some(ed) = app.reviews.editor.as_mut().filter(|e| {
        &e.id == review_id && e.session == session && e.state == "drafted" && e.busy.is_none()
    }) else {
        app.info("the draft editor was closed; the edit was dropped");
        return Vec::new();
    };
    match target {
        EditTarget::ReviewComment { index, .. } => {
            let Some(comment) = ed.draft.comments.get_mut(*index) else {
                return Vec::new();
            };
            if text.trim().is_empty() {
                app.error("a comment cannot be empty; kept the old text (space excludes it)");
            } else if comment.body != text {
                comment.body = text;
                app.info("comment edited (unsaved: w saves)");
            }
        }
        EditTarget::AuthorBody { .. } | EditTarget::Workflow(_) => {}
        EditTarget::ReviewSummary { .. } => {
            if ed.draft.summary != text {
                ed.draft.summary = text;
                app.info("summary edited (unsaved: w saves)");
            }
        }
    }
    Vec::new()
}

// ---- drawing ----

/// The first line of `text`, made visible and cut to [`PREVIEW`] characters.
fn preview(text: &str) -> String {
    let clean = fmt::draft_text(text);
    let mut lines = clean.lines();
    let first = lines.next().unwrap_or("");
    let more = lines.next().is_some();
    if first.chars().count() > PREVIEW {
        let cut: String = first.chars().take(PREVIEW - 1).collect();
        format!("{cut}…")
    } else if more {
        format!("{first} …")
    } else {
        first.to_string()
    }
}

fn one_line(text: &str) -> String {
    fmt::draft_text(text).replace('\n', " ")
}

/// `path:line (side)`.
fn location(c: &DraftCommentDto) -> String {
    format!("{}:{} ({})", one_line(&c.path), c.line, c.side)
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    if let Some(ed) = &app.reviews.editor {
        draw_editor(ed, frame, area, &app.hits);
        return;
    }
    let [top, bottom] = Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).areas(area);
    draw_requests(app, frame, top);
    if app.reviews.log_open {
        let [runs_area, log_area] =
            Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).areas(bottom);
        draw_runs(app, frame, runs_area);
        match &app.reviews.log {
            Some(log) => draw_log_tail(log, frame, log_area, &app.hits, LogPane::Review),
            None => frame.render_widget(
                Paragraph::new("select a review run to see its log".dim())
                    .block(Block::bordered().title(" Log ")),
                log_area,
            ),
        }
    } else {
        draw_runs(app, frame, bottom);
    }
}

/// `, 2 selected, 1 hidden`: checked rows shown, and checked rows the filter hides.
fn selected_note(sel: &ListSelection, shown: &[String]) -> String {
    let visible = shown.iter().filter(|k| sel.is_checked(k)).count();
    let hidden = sel.checked_count() - visible;
    let mut note = String::new();
    if visible > 0 {
        let _ = write!(note, ", {visible} selected");
    }
    if hidden > 0 {
        let _ = write!(note, ", {hidden} hidden");
    }
    note
}

fn draw_requests(app: &App, frame: &mut Frame, area: Rect) {
    let reqs = visible_requests(app);
    let filter = &app.reviews.requests_filter;
    let keys: Vec<String> = reqs.iter().map(|r| request_key(r)).collect();
    let mut title = format!(
        " Review requests ({}",
        crate::tabs::count_text(app, filter, reqs.len(), requests(&app.data).len())
    );
    title.push_str(&selected_note(&app.reviews.requests, &keys));
    title.push(')');
    if let Some(list) = &app.data.review_requests {
        let repos: Vec<&str> = crate::views::prs::repo_warnings(&list.warnings)
            .map(|w| w.repo.as_str())
            .collect();
        if !repos.is_empty() {
            let _ = write!(title, " · cannot list {}", repos.join(", "));
        }
    }
    if app.prs.requested.streaming {
        title.push_str(" · streaming…");
    } else if app.prs.requested.has_more {
        title.push_str(" · capped");
    }
    title.push_str(&filter.suffix());
    title.push(' ');
    let rows = reqs
        .iter()
        .map(|r| {
            let (review_text, state) = review_text(&app.data, r).unwrap_or_default();
            let failing = fmt::is_ci_failing(r.ci_status.as_ref());
            let pr_cell = Cell::from(fmt::pr_label(&r.repo, r.number, usize::from(PR_WIDTH)));
            let title_cell = Cell::from(one_line(&r.title));
            let (pr_cell, title_cell) = if failing {
                (pr_cell.red(), title_cell.red())
            } else {
                (pr_cell, title_cell)
            };
            TableRow::new(
                request_key(r),
                [
                    pr_cell,
                    title_cell,
                    Cell::from(fmt::board_span(r.board_status.as_ref())),
                    Cell::from(Line::from(fmt::checks_spans(
                        &r.mergeable,
                        r.ci_status.as_ref(),
                    ))),
                    Cell::from(one_line(&r.author)),
                    Cell::from(fmt::age(&r.updated_at, app.wall)),
                    Cell::from(if r.is_draft { "draft" } else { "" }).dim(),
                    Cell::from(review_text).style(fmt::state_style(&state)),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        title,
        &[
            "PR", "title", "status", "checks", "author", "age", "draft", "review",
        ],
        vec![
            Constraint::Length(PR_WIDTH),
            Constraint::Fill(1),
            Constraint::Length(crate::views::milestones::STATUS_WIDTH),
            Constraint::Length(crate::views::prs::CHECKS_WIDTH),
            Constraint::Length(14),
            Constraint::Length(5),
            Constraint::Length(5),
            Constraint::Length(18),
        ],
        rows,
    )
    .cursor(app.reviews.requests.selected(reqs.len()))
    .checkboxes(&app.reviews.requests)
    .focused(app.reviews.focus == Pane::Requests)
    .record(&app.hits, PaneId::Requests, 0)
    .empty(
        if app.data.review_requests.is_none() || app.prs.requested.streaming {
            "loading… (asks GitHub)"
        } else if filter.is_active() {
            NO_MATCH
        } else {
            "no open PRs await your review"
        },
    )
    .render(frame, area);
}

/// The title or reason, after the run's queue priority when it is not `normal`.
fn note_cell(r: &ReviewDto, note: &str, failing: bool) -> Cell<'static> {
    let mut spans = Vec::new();
    if r.priority != "normal" {
        let marker = super::tasks::priority_span(&r.priority);
        spans.push(Span::styled(
            format!("{} {} ", marker.content, r.priority),
            marker.style,
        ));
    }
    let title = Span::from(one_line(note));
    spans.push(if failing { title.red() } else { title.dim() });
    Cell::from(Line::from(spans))
}

fn is_run_ci_failing(data: &Data, repo: &str, number: u64) -> bool {
    requests(data)
        .iter()
        .any(|r| r.repo == repo && r.number == number && fmt::is_ci_failing(r.ci_status.as_ref()))
        || data.my_prs.as_ref().is_some_and(|prs| {
            prs.items.iter().any(|p| {
                p.repo == repo && p.number == number && fmt::is_ci_failing(p.ci_status.as_ref())
            })
        })
}

fn draw_runs(app: &App, frame: &mut Frame, area: Rect) {
    let runs = visible_runs(app);
    let filter = &app.reviews.runs_filter;
    let rows = runs
        .iter()
        .map(|r| {
            let when = r
                .posted_at
                .as_deref()
                .or(r.finished_at.as_deref())
                .or(r.started_at.as_deref())
                .unwrap_or(&r.queued_at);
            let note = r.reason.as_deref().unwrap_or(&r.title);
            let failing = is_run_ci_failing(&app.data, &r.repo, r.number);
            let pr_cell = Cell::from(fmt::pr_label(&r.repo, r.number, usize::from(PR_WIDTH)));
            let pr_cell = if failing { pr_cell.red() } else { pr_cell };
            TableRow::new(
                r.id.clone(),
                [
                    Cell::from(r.short_id.as_str()),
                    pr_cell,
                    state_cell(r),
                    Cell::from(r.effort.as_str()),
                    guide_cell(r.guide.as_ref()),
                    Cell::from(fmt::age(when, app.wall)),
                    Cell::from(r.cost_usd.map(|c| format!("${c:.2}")).unwrap_or_default()),
                    note_cell(r, note, failing),
                ],
            )
            .checkable(is_postable(r))
        })
        .collect();
    let mut title = format!(
        " Review runs ({}",
        crate::tabs::count_text(app, filter, runs.len(), self::runs(&app.data).len())
    );
    let keys: Vec<String> = runs.iter().map(|r| r.id.clone()).collect();
    title.push_str(&selected_note(&app.reviews.runs, &keys));
    title.push(')');
    if let Some(bulk) = &app.reviews.bulk {
        let _ = write!(
            title,
            " · posting {}/{}…",
            bulk.results.len() + 1,
            bulk.items.len()
        );
    }
    if app.reviews.runs_has_more {
        title.push_str(" · latest 100");
    }
    title.push_str(&filter.suffix());
    title.push(' ');
    SelectableTable::new(
        title,
        &[
            "id",
            "PR",
            "state",
            "effort",
            "guide",
            "age",
            "cost",
            "title / reason",
        ],
        vec![
            Constraint::Length(8),
            Constraint::Length(PR_WIDTH),
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(16),
            Constraint::Length(5),
            Constraint::Length(6),
            Constraint::Fill(1),
        ],
        rows,
    )
    .cursor(app.reviews.runs.selected(runs.len()))
    .checkboxes(&app.reviews.runs)
    .focused(app.reviews.focus == Pane::Runs)
    .record(&app.hits, PaneId::Runs, 0)
    .empty(if app.data.reviews.is_none() {
        "loading…"
    } else if filter.is_active() {
        NO_MATCH
    } else {
        "no review runs yet: select requests above and press s"
    })
    .render(frame, area);
}

/// A run's state, with its verdict marker once drafted or posted.
fn state_cell(r: &ReviewDto) -> Cell<'static> {
    let mut spans = vec![Span::styled(r.state.clone(), fmt::state_style(&r.state))];
    if let Some(marker) = fmt::run_verdict_marker(r) {
        spans.extend([Span::from(" "), marker]);
    }
    Cell::from(Line::from(spans))
}

/// A guide's file name.
fn guide_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// A run's guide in the runs pane: its file name, or a dim `-`.
fn guide_cell(guide: Option<&ReviewGuideDto>) -> Cell<'static> {
    match guide {
        Some(g) => Cell::from(one_line(guide_name(&g.path))).cyan(),
        None => Cell::from("-").dim(),
    }
}

/// Summary lines shown in the editor header (the rest is cut with `…`).
const SUMMARY_LINES: usize = 6;

fn draw_editor(ed: &DraftEditor, frame: &mut Frame, area: Rect, hits: &HitMap) {
    let summary_len = fmt::draft_text(&ed.draft.summary).lines().count();
    let header_h = u16::try_from(summary_len.clamp(1, SUMMARY_LINES)).unwrap_or(6) + 4;
    let [header, comments, detail, footer] = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Fill(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_editor_header(ed, frame, header);
    draw_comments(ed, frame, comments, detail, hits);
    frame.render_widget(
        Paragraph::new(
            " space include · e edit · S summary · v verdict · w save · p post · o open · esc back"
                .dim(),
        ),
        footer,
    );
}

fn draw_editor_header(ed: &DraftEditor, frame: &mut Frame, header: Rect) {
    let summary = fmt::draft_text(&ed.draft.summary);
    let summary_lines: Vec<&str> = summary.lines().collect();
    let shown_summary = summary_lines.len().clamp(1, SUMMARY_LINES);

    let mut status = vec![
        Span::from("state ").dim(),
        Span::styled(ed.state.clone(), fmt::state_style(&ed.state)),
        Span::from("   verdict ").dim(),
    ];
    if let Some(marker) = fmt::verdict_marker(&ed.draft.verdict) {
        status.extend([marker, Span::from(" ")]);
    }
    status.push(Span::from(ed.draft.verdict.clone()).bold());
    if !REVIEW_VERDICTS.contains(&ed.draft.verdict.as_str()) {
        status.push(
            Span::from("   not allowed: press v to change it")
                .red()
                .bold(),
        );
    }
    match ed.busy {
        Some(Busy::Saving) => status.push(Span::from("   saving…").yellow()),
        Some(Busy::Posting) => status.push(Span::from("   posting…").yellow()),
        None if ed.dirty() => status.push(Span::from("   [unsaved changes]").yellow().bold()),
        None => {}
    }
    if ed.state == "posted" {
        status.push(Span::from("   posted to GitHub").green().bold());
    }
    if let Some(g) = &ed.guide {
        status.push(Span::from("   guide ").dim());
        status.push(Span::from(format!("{} ({})", one_line(&g.path), fmt::size(g.size))).cyan());
    }
    let mut lines = vec![
        Line::from(status),
        Line::from(one_line(&ed.title)),
        Line::from("summary".dim()),
    ];
    if summary_lines.is_empty() {
        lines.push(Line::from("  (none)".dim()));
    }
    for (i, l) in summary_lines.iter().enumerate() {
        if i + 1 == shown_summary && summary_lines.len() > shown_summary {
            lines.push(Line::from(format!("  {l} …")));
            break;
        }
        lines.push(Line::from(format!("  {l}")));
    }
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(format!(
                    " Draft {} · {}#{} ",
                    ed.short_id, ed.repo, ed.number
                ))
                .border_style(Style::new().cyan()),
        ),
        header,
    );
}

fn draw_comments(ed: &DraftEditor, frame: &mut Frame, comments: Rect, detail: Rect, hits: &HitMap) {
    let included = ed.draft.comments.iter().filter(|c| c.included).count();
    let rows = ed
        .draft
        .comments
        .iter()
        .enumerate()
        .map(|(i, c)| {
            TableRow::new(
                i.to_string(),
                [
                    Cell::from(if c.included { "[x]" } else { "[ ]" }),
                    Cell::from(c.severity.as_str()).style(severity_style(&c.severity)),
                    Cell::from(location(c)),
                    Cell::from(preview(&c.body)),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        format!(
            " Comments ({included} of {} included) ",
            ed.draft.comments.len()
        ),
        &["", "severity", "location", "comment"],
        vec![
            Constraint::Length(3),
            Constraint::Length(8),
            Constraint::Length(32),
            Constraint::Fill(1),
        ],
        rows,
    )
    .cursor(ed.selected())
    .record(hits, PaneId::Comments, 0)
    .empty("no inline comments")
    .render(frame, comments);

    let (title, body) = match ed.selected().map(|i| (i, &ed.draft.comments[i])) {
        Some((i, c)) => (
            format!(" Comment {} · {} ", i + 1, location(c)),
            fmt::draft_text(&c.body),
        ),
        None => (" Comment ".to_string(), String::new()),
    };
    frame.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(title)),
        detail,
    );
}

fn severity_style(severity: &str) -> Style {
    match severity {
        "blocker" => Style::new().red().bold(),
        "major" => Style::new().red(),
        "minor" => Style::new().yellow(),
        _ => Style::new().dim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ViewId, update};
    use crate::msg::{Loaded, Msg};
    use crate::testutil::requests as request_list;
    use crate::testutil::*;
    use crossterm::event::{KeyCode, KeyModifiers};

    fn shift(c: char) -> Msg {
        Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT))
    }

    /// On the Reviews view with requests and runs loaded; requests pane focused.
    fn on_reviews() -> App {
        let mut app = app();
        let fx = update(&mut app, key('2'));
        assert!(
            fx.contains(&Effect::Fetch(Resource::ReviewRequests)),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::Loaded(Loaded::ReviewRequests(request_list())),
        );
        app
    }

    #[test]
    fn requests_show_the_board_status_in_its_colour_and_filter_on_it_at_120_columns() {
        let mut app = on_reviews();
        let buffer = render_buffer(&app, 120, 30);
        let header = find_text(&buffer, "status").unwrap();
        let (x, _) = find_text(&buffer, "Backlog").unwrap();
        assert_eq!(x, header.0, "under the status header");
        assert_eq!(fg_of(&buffer, "Backlog"), ratatui::style::Color::Green);
        let screen = render(&app, 120, 30);
        let row = screen.lines().find(|l| l.contains("Fix the bug")).unwrap();
        for text in ["o/b#7", "Backlog", "bob", "rev00001"] {
            assert!(row.contains(text), "{text}: {row}");
        }
        let other = screen.lines().find(|l| l.contains("Another one")).unwrap();
        assert!(other.contains(" - "), "on no board: {other}");

        update(&mut app, key('/'));
        type_text(&mut app, "backlog");
        let shown: Vec<u64> = visible_requests(&app).iter().map(|r| r.number).collect();
        assert_eq!(shown, [7]);
    }

    #[test]
    fn a_board_warning_is_not_a_repo_that_cannot_be_listed() {
        let mut app = on_reviews();
        let mut list = request_list();
        list.warnings = vec![board_warning("o/b")];
        update(&mut app, Msg::Loaded(Loaded::ReviewRequests(list)));
        let screen = render(&app, 120, 30);
        assert!(!screen.contains("cannot list"), "{screen}");
        assert!(screen.contains("board status unavailable"), "{screen}");
    }

    #[test]
    fn m_and_l_on_a_request_load_its_repo_choices() {
        let mut app = on_reviews();
        let fx = update(&mut app, key('L'));
        assert!(
            matches!(&fx[..], [Effect::LoadLabelChoices { item }] if item.kind == vett_api::ItemKindDto::Pr),
            "{fx:?}"
        );
        let fx = update(&mut app, key('m'));
        assert!(
            matches!(&fx[..], [Effect::LoadMilestoneChoices { .. }]),
            "{fx:?}"
        );
        update(&mut app, key('J'));
        let fx = update(&mut app, key('m'));
        assert!(
            !fx.iter()
                .any(|e| matches!(e, Effect::LoadMilestoneChoices { .. })),
            "not on the runs pane: {fx:?}"
        );
    }

    /// The draft editor of `rev00001`.
    fn in_editor() -> App {
        let mut app = on_reviews();
        update(&mut app, shift('J'));
        update(&mut app, code(KeyCode::Enter));
        assert!(app.reviews.editor.is_some(), "{:?}", app.status);
        app
    }

    fn editor(app: &App) -> &DraftEditor {
        app.reviews.editor.as_ref().unwrap()
    }

    fn saved_run(draft: ReviewDraftDto) -> Box<ReviewDto> {
        let mut run = review("rev00001", "drafted", "o/b", 7);
        run.draft = Some(draft);
        Box::new(run)
    }

    fn confirm_dialog(app: &App) -> (&ConfirmDialog, &Action) {
        match &app.modal {
            Some(Modal::Confirm { dialog, on_yes, .. }) => (dialog, on_yes),
            other => panic!("no confirm dialog: {other:?}"),
        }
    }

    fn guides_info(remembered: Option<GuideChoiceDto>, candidates: usize) -> ReviewGuidesDto {
        ReviewGuidesDto {
            project: "vett".into(),
            project_id: "p1".into(),
            candidates: (0..candidates)
                .map(|i| vett_api::GuideCandidateDto {
                    path: format!(".claude/agents/review-{i}.md"),
                    size: 2048,
                })
                .collect(),
            remembered,
            warnings: Vec::new(),
        }
    }

    /// Answers the guide lookup of the start being planned (project `p1`).
    fn answer_guides(app: &mut App, info: ReviewGuidesDto) -> Vec<Effect> {
        update(
            app,
            Msg::ReviewGuides {
                results: vec![("p1".into(), Ok(info))],
            },
        )
    }

    /// `s` on the highlighted request (#7), effort medium.
    fn start_highlighted(app: &mut App) {
        update(app, key('s'));
        let fx = update(app, code(KeyCode::Enter));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::FetchReviewGuides { .. })),
            "{fx:?}"
        );
    }

    fn start_effect(fx: &[Effect]) -> Option<&BTreeMap<String, GuideSelectionDto>> {
        fx.iter().find_map(|e| match e {
            Effect::StartReviews { guides, .. } => Some(guides),
            _ => None,
        })
    }

    #[test]
    fn the_guide_picker_is_shown_only_without_a_remembered_choice_and_with_candidates() {
        // Remembered: straight to the start.
        let mut app = on_reviews();
        start_highlighted(&mut app);
        let always = GuideChoiceDto::Always {
            path: "g.md".into(),
        };
        let fx = answer_guides(&mut app, guides_info(Some(always), 2));
        assert!(app.modal.is_none(), "{:?}", app.modal);
        assert_eq!(start_effect(&fx), Some(&BTreeMap::new()));

        // No candidates: no question either.
        let mut app = on_reviews();
        start_highlighted(&mut app);
        let fx = answer_guides(&mut app, guides_info(None, 0));
        assert!(app.modal.is_none());
        assert!(start_effect(&fx).is_some());

        // Nothing remembered, candidates: the picker, with "none" last.
        let mut app = on_reviews();
        start_highlighted(&mut app);
        let fx = answer_guides(&mut app, guides_info(None, 2));
        assert!(start_effect(&fx).is_none(), "{fx:?}");
        let Some(Modal::Picker { picker, .. }) = &app.modal else {
            panic!("no guide picker: {:?}", app.modal);
        };
        assert_eq!(picker.title, "Review guide for vett");
        assert_eq!(
            picker.options,
            [
                ".claude/agents/review-0.md (2.0 KiB)",
                ".claude/agents/review-1.md (2.0 KiB)",
                "none"
            ]
        );
    }

    #[test]
    fn always_yes_remembers_the_guide_and_starts_with_it() {
        let mut app = on_reviews();
        start_highlighted(&mut app);
        answer_guides(&mut app, guides_info(None, 2));
        update(&mut app, key('j'));
        assert_eq!(update(&mut app, code(KeyCode::Enter)), vec![]);
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(
            dialog.title,
            "Always use .claude/agents/review-1.md for reviews in vett?"
        );
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::RememberGuide {
                project: "p1".into(),
                choice: GuideChoiceDto::Always {
                    path: ".claude/agents/review-1.md".into()
                },
            }),
            "{fx:?}"
        );
        assert_eq!(
            start_effect(&fx).unwrap()["p1"],
            GuideSelectionDto::Path(".claude/agents/review-1.md".into())
        );
        update(
            &mut app,
            Msg::Done(Done::GuideRemembered(Box::new(guides_info(
                Some(GuideChoiceDto::Always {
                    path: ".claude/agents/review-1.md".into(),
                }),
                2,
            )))),
        );
        assert!(app.status.as_ref().unwrap().text.contains("always use"));
    }

    #[test]
    fn no_uses_the_guide_this_time_only_and_none_can_mean_never_ask() {
        let mut app = on_reviews();
        start_highlighted(&mut app);
        answer_guides(&mut app, guides_info(None, 1));
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('n'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::RememberGuide { .. })));
        assert_eq!(
            start_effect(&fx).unwrap()["p1"],
            GuideSelectionDto::Path(".claude/agents/review-0.md".into())
        );

        let mut app = on_reviews();
        start_highlighted(&mut app);
        answer_guides(&mut app, guides_info(None, 1));
        update(&mut app, key('j'));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(confirm_dialog(&app).0.title, "Never ask again for vett?");
        let fx = update(&mut app, key('y'));
        assert!(fx.contains(&Effect::RememberGuide {
            project: "p1".into(),
            choice: GuideChoiceDto::Never,
        }));
        assert_eq!(start_effect(&fx).unwrap()["p1"], GuideSelectionDto::None);

        // Esc on the "always use it?" question cancels the start.
        let mut app = on_reviews();
        start_highlighted(&mut app);
        answer_guides(&mut app, guides_info(None, 1));
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, code(KeyCode::Esc));
        assert!(start_effect(&fx).is_none());
        assert!(!app.reviews.starting);
        assert!(app.reviews.plan.is_none(), "the cancelled plan lingers");

        // So does Esc on the guide picker itself.
        let mut app = on_reviews();
        start_highlighted(&mut app);
        answer_guides(&mut app, guides_info(None, 1));
        let fx = update(&mut app, code(KeyCode::Esc));
        assert!(start_effect(&fx).is_none());
        assert!(app.reviews.plan.is_none(), "the cancelled plan lingers");
    }

    #[test]
    fn a_failed_guide_lookup_starts_nothing() {
        let mut app = on_reviews();
        start_highlighted(&mut app);
        let fx = update(
            &mut app,
            Msg::ReviewGuides {
                results: vec![(
                    "p1".into(),
                    Err(error(ErrorCode::NotFound, "project gone", None)),
                )],
            },
        );
        assert!(start_effect(&fx).is_none());
        assert!(!app.reviews.starting);
        assert!(app.reviews.plan.is_none());
        assert!(app.status.as_ref().unwrap().text.contains("project gone"));
    }

    #[test]
    fn renders_the_guide_in_the_runs_pane_and_the_editor() {
        let mut app = on_reviews();
        let mut runs = reviews();
        runs[0].guide = Some(ReviewGuideDto {
            path: ".claude/agents/pr-reviewer.md".into(),
            size: 4096,
        });
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        let text = render(&app, 140, 30);
        assert!(text.contains("pr-reviewer.md"), "{text}");
        update(&mut app, shift('J'));
        update(&mut app, code(KeyCode::Enter));
        let text = render(&app, 140, 30);
        assert!(
            text.contains("guide .claude/agents/pr-reviewer.md (4.0 KiB)"),
            "{text}"
        );
    }

    #[test]
    fn the_runs_pane_shows_a_queue_priority_only_when_it_is_not_normal() {
        let mut app = on_reviews();
        let mut runs = reviews();
        runs[0].priority = "urgent".into();
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs.clone())));
        let text = render(&app, 140, 30);
        let line = |id: &str| {
            text.lines()
                .find(|l| l.contains(id) && l.contains("medium"))
                .unwrap()
                .to_string()
        };
        assert!(line(&runs[0].short_id).contains("!! urgent"), "{text}");
        assert!(!line(&runs[1].short_id).contains("normal"), "{text}");
    }

    fn error(code: ErrorCode, message: &str, hint: Option<&str>) -> ErrorBody {
        let mut body = ErrorBody::new(code, message);
        body.hint = hint.map(Into::into);
        body
    }

    #[test]
    fn space_selects_and_a_selects_all_or_none() {
        let mut app = on_reviews();
        update(&mut app, key(' '));
        assert!(app.reviews.requests.is_checked("p1#7"));
        update(&mut app, key(' '));
        assert_eq!(app.reviews.requests.checked_count(), 0);
        update(&mut app, key('a'));
        assert_eq!(app.reviews.requests.checked_count(), 2);
        update(&mut app, key('a'));
        assert_eq!(app.reviews.requests.checked_count(), 0);
        // In the runs pane, space does not select requests.
        update(&mut app, shift('J'));
        update(&mut app, key(' '));
        assert_eq!(app.reviews.requests.checked_count(), 0);
    }

    #[test]
    fn checks_are_dropped_when_the_request_goes_away() {
        let mut app = on_reviews();
        update(&mut app, key('a'));
        let mut list = request_list();
        list.items.truncate(1);
        update(&mut app, Msg::Loaded(Loaded::ReviewRequests(list)));
        assert_eq!(app.reviews.requests.checked().collect::<Vec<_>>(), ["p1#7"]);
    }

    #[test]
    fn s_opens_the_start_dialog_at_medium_and_starts_in_one_bulk_call() {
        let mut app = on_reviews();
        update(&mut app, key('a'));
        let fx = update(&mut app, key('s'));
        assert!(
            fx.contains(&Effect::FetchSelection {
                project: "p1".into()
            }),
            "{fx:?}"
        );
        let Some(Modal::ReviewStart(form)) = &app.modal else {
            panic!("no start dialog: {:?}", app.modal);
        };
        assert_eq!(vett_api::REVIEW_EFFORTS[form.effort], "medium");
        assert_eq!(form.title, "Review 2 PRs");
        update(&mut app, key('j'));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&Effect::FetchReviewGuides {
                projects: vec!["p1".into()]
            }),
            "{fx:?}"
        );
        // A remembered choice: no question, the daemon applies it.
        let fx = answer_guides(&mut app, guides_info(Some(GuideChoiceDto::Never), 1));
        let starts: Vec<&Effect> = fx
            .iter()
            .filter(|e| matches!(e, Effect::StartReviews { .. }))
            .collect();
        assert_eq!(
            starts,
            [&Effect::StartReviews {
                prs: vec![
                    ReviewPrRef {
                        project: "p1".into(),
                        number: 7
                    },
                    ReviewPrRef {
                        project: "p1".into(),
                        number: 8
                    },
                ],
                effort: Some("high".into()),
                model: None,
                priority: None,
                guides: BTreeMap::new(),
                force_over_cap: false,
                selection: vett_api::SelectionRequestDto::default(),
                agents: None,
            }]
        );
    }

    #[test]
    fn s_without_a_selection_starts_the_highlighted_request() {
        let mut app = on_reviews();
        update(&mut app, key('j'));
        update(&mut app, key('s'));
        update(&mut app, code(KeyCode::Enter));
        let fx = answer_guides(&mut app, guides_info(None, 0));
        assert!(fx.contains(&Effect::StartReviews {
            prs: vec![ReviewPrRef {
                project: "p1".into(),
                number: 8
            }],
            effort: None,
            model: None,
            priority: None,
            guides: BTreeMap::new(),
            force_over_cap: false,
            selection: vett_api::SelectionRequestDto::default(),
            agents: None,
        }));
    }

    #[test]
    fn started_reports_new_and_existing_runs_and_clears_the_selection() {
        let mut app = on_reviews();
        update(&mut app, key('a'));
        let mut fresh = review("rev00009", "queued", "o/b", 8);
        fresh.queued_at = "2026-11-26T12:00:05Z".into();
        let existing = reviews()[0].clone();
        let fx = update(
            &mut app,
            Msg::Done(Done::ReviewsStarted {
                runs: vec![existing, fresh],
                requested_at: "2026-11-26T12:00:04Z".parse().unwrap(),
            }),
        );
        assert_eq!(
            app.status.as_ref().unwrap().text,
            "started 1, already running 1"
        );
        assert_eq!(app.reviews.requests.checked_count(), 0);
        assert!(fx.contains(&Effect::Fetch(Resource::Reviews)), "{fx:?}");
    }

    #[test]
    fn cancel_and_enter_act_on_the_highlighted_run_after_new_runs_arrive() {
        let mut app = on_reviews();
        update(&mut app, shift('J'));
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        assert_eq!(highlighted_run(&app).unwrap().short_id, "rev00003");
        update(&mut app, key('k'));
        let mut list = reviews();
        list.insert(0, review("rev00008", "queued", "o/b", 8));
        list.insert(0, review("rev00009", "queued", "o/b", 9));
        update(&mut app, Msg::Loaded(Loaded::Reviews(list)));
        assert_eq!(highlighted_run(&app).unwrap().short_id, "rev00002");
        update(&mut app, key('c'));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Cancel review rev00002?");
    }

    #[test]
    fn enter_opens_only_drafted_runs() {
        let mut app = on_reviews();
        update(&mut app, shift('J'));
        update(&mut app, key('j'));
        update(&mut app, code(KeyCode::Enter));
        assert!(app.reviews.editor.is_none());
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Review rev00002 (running)");
        update(&mut app, code(KeyCode::Esc));
        assert!(app.modal.is_none());
        // From the requests pane, enter opens the request's drafted run.
        update(&mut app, shift('K'));
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(editor(&app).short_id, "rev00001");
    }

    #[test]
    fn editor_toggles_cycles_the_verdict_and_tracks_changes() {
        let mut app = in_editor();
        assert!(!editor(&app).dirty());
        update(&mut app, key('j'));
        update(&mut app, key(' '));
        assert!(editor(&app).draft.comments[1].included);
        assert!(editor(&app).dirty());
        update(&mut app, key(' '));
        assert!(!editor(&app).dirty());
        update(&mut app, key('v'));
        assert_eq!(editor(&app).draft.verdict, "approve");
        update(&mut app, key('v'));
        assert_eq!(editor(&app).draft.verdict, "request_changes");
        assert!(!editor(&app).dirty());
    }

    /// An editor on a draft stored with the legacy `comment` verdict, as an old row loads.
    fn in_legacy_editor() -> App {
        let mut app = in_editor();
        let ed = app.reviews.editor.as_mut().unwrap();
        ed.draft.verdict = "comment".into();
        ed.saved.verdict = "comment".into();
        app
    }

    #[test]
    fn a_legacy_comment_draft_blocks_save_and_post_until_the_verdict_changes() {
        let mut app = in_legacy_editor();
        assert_eq!(editor(&app).draft.verdict, "comment", "shown as-is");
        for k in ['w', 'p'] {
            let fx = update(&mut app, key(k));
            assert!(fx.is_empty(), "{k}: {fx:?}");
            assert!(app.modal.is_none(), "{k}");
            let status = app.status.as_ref().unwrap();
            assert!(
                status.error && status.text.contains("press v"),
                "{status:?}"
            );
            assert_eq!(editor(&app).busy, None);
        }
        update(&mut app, key('v'));
        assert_eq!(editor(&app).draft.verdict, "approve");
        let fx = update(&mut app, key('w'));
        assert!(
            fx.iter().any(|e| matches!(e, Effect::SaveDraft { .. })),
            "{fx:?}"
        );
    }

    #[test]
    fn the_editor_hints_at_v_for_a_legacy_comment_draft() {
        let app = in_legacy_editor();
        let screen = render(&app, 120, 30);
        assert!(screen.contains("verdict ● comment"), "{screen}");
        assert!(screen.contains("press v"), "{screen}");
        let mut app = in_editor();
        update(&mut app, key('v'));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("verdict ✔ approve"), "{screen}");
        assert!(!screen.contains("press v"), "{screen}");
    }

    #[test]
    fn i_drafts_an_issue_from_the_highlighted_comment() {
        let mut app = in_editor();
        let id = editor(&app).id.clone();
        let repo = editor(&app).repo.clone();
        let fx = update(&mut app, key('i'));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::Author {
                    call: crate::views::author::AuthorCall::DraftIssue(r),
                    ..
                } if r.from_review == Some(vett_api::ReviewFindingRef { review: id.clone(), comment: 1 })
                    && r.project.as_deref() == Some(repo.as_str())
            )),
            "{fx:?}"
        );
        assert!(matches!(app.modal, Some(crate::app::Modal::Author(_))));
    }

    #[test]
    fn e_and_s_edit_in_the_editor_and_results_apply_to_the_same_review() {
        let mut app = in_editor();
        let fx = update(&mut app, key('e'));
        let Some(Effect::Edit {
            initial, target, ..
        }) = fx.first()
        else {
            panic!("no edit: {fx:?}");
        };
        assert_eq!(initial, "This panics on empty input.");
        let target = target.clone();
        update(
            &mut app,
            Msg::Edited {
                target: target.clone(),
                result: Ok("Panics when empty.\n".into()),
            },
        );
        assert_eq!(editor(&app).draft.comments[0].body, "Panics when empty.");
        assert!(editor(&app).dirty());
        // An empty body is refused.
        update(
            &mut app,
            Msg::Edited {
                target,
                result: Ok("  \n".into()),
            },
        );
        assert_eq!(editor(&app).draft.comments[0].body, "Panics when empty.");
        let fx = update(&mut app, shift('S'));
        let Some(Effect::Edit { target, .. }) = fx.first() else {
            panic!("no edit: {fx:?}");
        };
        update(
            &mut app,
            Msg::Edited {
                target: target.clone(),
                result: Ok("One problem.\n".into()),
            },
        );
        assert_eq!(editor(&app).draft.summary, "One problem.");
        // A result for another review is ignored.
        let session = editor(&app).session;
        update(
            &mut app,
            Msg::Edited {
                target: EditTarget::ReviewSummary {
                    review_id: "review-other".into(),
                    session,
                },
                result: Ok("nope".into()),
            },
        );
        assert_eq!(editor(&app).draft.summary, "One problem.");
    }

    #[test]
    fn an_edit_for_a_closed_editor_session_is_dropped() {
        let mut app = in_editor();
        let fx = update(&mut app, shift('S'));
        let Some(Effect::Edit { target, .. }) = fx.first().cloned() else {
            panic!("no edit: {fx:?}");
        };
        // Closed and reopened on the same review before the result was handled.
        update(&mut app, code(KeyCode::Esc));
        update(&mut app, code(KeyCode::Enter));
        update(
            &mut app,
            Msg::Edited {
                target,
                result: Ok("stale text".into()),
            },
        );
        assert_eq!(editor(&app).draft.summary, draft().summary);
    }

    #[test]
    fn a_second_start_waits_for_the_first() {
        let mut app = on_reviews();
        update(&mut app, key('s'));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::FetchReviewGuides { .. }))
        );
        update(&mut app, key('s'));
        assert!(
            app.modal.is_none(),
            "no second picker while looking up guides"
        );
        let fx = answer_guides(&mut app, guides_info(None, 0));
        assert!(fx.iter().any(|e| matches!(e, Effect::StartReviews { .. })));
        update(&mut app, key('s'));
        assert!(app.modal.is_none(), "no second picker while starting");
        update(
            &mut app,
            Msg::ReviewsStartFailed {
                error: error(
                    ErrorCode::DependencyMissing,
                    "claude is not installed",
                    None,
                ),
            },
        );
        assert!(app.status.as_ref().unwrap().text.contains("claude"));
        update(&mut app, key('s'));
        assert!(matches!(app.modal, Some(Modal::ReviewStart(_))));
    }

    #[test]
    fn a_cost_cap_refusal_asks_and_y_resends_the_start_forced() {
        let mut app = on_reviews();
        app.reviews.last_start = Some(Effect::StartReviews {
            prs: Vec::new(),
            effort: Some("medium".into()),
            model: None,
            priority: None,
            guides: BTreeMap::new(),
            force_over_cap: false,
            selection: vett_api::SelectionRequestDto::default(),
            agents: None,
        });
        app.modal = None;
        update(
            &mut app,
            Msg::ReviewsStartFailed {
                error: error(
                    ErrorCode::Refused,
                    "daily cost cap $5.00 reached (spent $5.10); raise cost.daily_cap_usd or wait until midnight",
                    None,
                ),
            },
        );
        assert!(
            matches!(app.modal, Some(Modal::Confirm { .. })),
            "{:?}",
            app.modal
        );
        let fx = update(&mut app, key('y'));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::StartReviews {
                    force_over_cap: true,
                    ..
                }
            )),
            "{fx:?}"
        );
        // Nothing is left to resend: a second refusal cannot loop.
        assert!(app.reviews.last_start.is_none());
    }

    #[test]
    fn post_saves_a_changed_draft_first_then_confirms_with_the_saved_draft() {
        let mut app = in_editor();
        update(&mut app, key('v'));
        let fx = update(&mut app, key('p'));
        let mut changed = draft();
        changed.verdict = "approve".into();
        assert!(fx.contains(&Effect::SaveDraft {
            id: "review-rev00001".into(),
            draft: changed.clone(),
        }));
        assert!(app.modal.is_none(), "no confirm before the save");
        assert_eq!(editor(&app).busy, Some(Busy::Saving));
        // Keys that edit wait for the save.
        update(&mut app, key('v'));
        assert_eq!(editor(&app).draft.verdict, "approve");

        update(
            &mut app,
            Msg::Done(Done::DraftSaved(saved_run(changed.clone()))),
        );
        assert!(!editor(&app).dirty());
        let (dialog, _) = confirm_dialog(&app);
        assert!(dialog.lines.iter().any(|l| l == "verdict  approve"));
        let fx = update(&mut app, key('y'));
        assert!(fx.contains(&Effect::PostReview {
            id: "review-rev00001".into(),
            allow_stale: false,
            expected: changed,
        }));
        assert_eq!(editor(&app).busy, Some(Busy::Posting));
        // A second post while the first is in flight is refused.
        assert!(
            !update(&mut app, key('p'))
                .iter()
                .any(|e| matches!(e, Effect::PostReview { .. }))
        );
        assert!(app.modal.is_none());

        let mut posted = saved_run(draft());
        posted.state = "posted".into();
        let fx = update(&mut app, Msg::Done(Done::ReviewPosted(posted)));
        assert_eq!(editor(&app).state, "posted");
        assert!(app.status.as_ref().unwrap().text.contains("posted review"));
        // Reviews is still in flight from the save; refetched once it answers.
        assert!(fx.contains(&Effect::Fetch(Resource::Status)), "{fx:?}");
        // A posted draft can no longer be changed.
        update(&mut app, key(' '));
        assert!(!editor(&app).dirty());
    }

    #[test]
    fn post_confirm_lists_exactly_what_is_posted() {
        let mut app = in_editor();
        assert_eq!(update(&mut app, key('p')), vec![]);
        let (dialog, action) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Post review on o/b#7 to GitHub?");
        let text = dialog.lines.join("\n");
        assert!(text.contains("verdict  request_changes"), "{text}");
        assert!(text.contains("  Two problems.\n  See inline."), "{text}");
        assert!(text.contains("comments 1 of 2 included:"), "{text}");
        assert!(
            text.contains("  [major] src/lib.rs:3 (right)\n      This panics on empty input."),
            "{text}"
        );
        assert!(!text.contains("src/main.rs"), "{text}");
        assert!(text.contains("1 excluded"), "{text}");
        assert_eq!(
            action,
            &Action::PostReview {
                id: "review-rev00001".into(),
                allow_stale: false,
                expected: draft(),
            }
        );
        // n cancels without posting.
        let fx = update(&mut app, key('n'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::PostReview { .. })));
        assert!(app.modal.is_none());
    }

    #[test]
    fn post_confirm_scrolls_to_show_every_included_comment() {
        let mut app = on_reviews();
        let mut many = draft();
        many.comments = (1..=30)
            .map(|i| comment("src/lib.rs", i, "minor", &format!("Note number {i}."), true))
            .collect();
        let mut list = reviews();
        list[0].draft = Some(many);
        update(&mut app, Msg::Loaded(Loaded::Reviews(list)));
        update(&mut app, shift('J'));
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('p'));
        let top = render(&app, 100, 30);
        assert!(top.contains("verdict  request_changes"), "{top}");
        assert!(top.contains("y post"), "{top}");
        assert!(!top.contains("Note number 30."));
        update(&mut app, key('G'));
        let bottom = render(&app, 100, 30);
        assert!(bottom.contains("Note number 30."), "{bottom}");
        assert!(bottom.contains("y post"), "{bottom}");
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    }

    #[test]
    fn stale_head_offers_f_to_post_anyway() {
        let mut app = in_editor();
        update(&mut app, key('p'));
        update(&mut app, key('y'));
        update(
            &mut app,
            Msg::ReviewPostFailed {
                id: "review-rev00001".into(),
                allow_stale: false,
                expected: draft(),
                error: error(
                    ErrorCode::Conflict,
                    "PR head moved since the draft; re-run or pass allow_stale",
                    Some("reviewed abc1234, head is def5678"),
                ),
            },
        );
        assert_eq!(editor(&app).busy, None);
        let (dialog, _) = confirm_dialog(&app);
        let text = dialog.lines.join("\n");
        assert!(text.contains("PR head moved"), "{text}");
        assert!(text.contains("def5678"), "{text}");
        assert!(
            text.contains("press f to post anyway (allow stale)"),
            "{text}"
        );
        // y is not the key here.
        assert!(
            !update(&mut app, key('y'))
                .iter()
                .any(|e| matches!(e, Effect::PostReview { .. }))
        );
        let fx = update(&mut app, key('f'));
        assert!(fx.contains(&Effect::PostReview {
            id: "review-rev00001".into(),
            allow_stale: true,
            expected: draft(),
        }));
    }

    #[test]
    fn maybe_posted_is_shown_in_a_modal_that_needs_acknowledging() {
        let mut app = in_editor();
        update(&mut app, key('p'));
        update(&mut app, key('y'));
        update(
            &mut app,
            Msg::ReviewPostFailed {
                id: "review-rev00001".into(),
                allow_stale: false,
                expected: draft(),
                error: error(
                    ErrorCode::Unavailable,
                    "the review may already be posted on GitHub (timed out)",
                    None,
                ),
            },
        );
        let Some(Modal::Notice(notice)) = &app.modal else {
            panic!("no notice: {:?}", app.modal);
        };
        assert!(notice.lines[0].contains("MAY ALREADY BE POSTED"));
        assert!(app.status.as_ref().unwrap().error);
        update(&mut app, key('y'));
        assert!(matches!(app.modal, Some(Modal::Notice(_))));
        update(&mut app, code(KeyCode::Esc));
        assert!(app.modal.is_none());
        let screen = render(&app, 100, 30);
        assert!(screen.contains("may already be posted"), "{screen}");
    }

    #[test]
    fn other_post_errors_go_to_the_status_line() {
        let mut app = in_editor();
        update(&mut app, key('p'));
        update(&mut app, key('y'));
        let fx = update(
            &mut app,
            Msg::ReviewPostFailed {
                id: "review-rev00001".into(),
                allow_stale: false,
                expected: draft(),
                error: error(
                    ErrorCode::Conflict,
                    "the draft changed since it was shown; review it again",
                    None,
                ),
            },
        );
        assert!(app.modal.is_none());
        assert!(app.status.as_ref().unwrap().text.contains("draft changed"));
        assert!(fx.contains(&Effect::Fetch(Resource::Reviews)));
    }

    #[test]
    fn esc_asks_before_dropping_unsaved_changes() {
        let mut app = in_editor();
        update(&mut app, code(KeyCode::Esc));
        assert!(app.reviews.editor.is_none(), "clean: closes at once");

        let mut app = in_editor();
        update(&mut app, key('v'));
        update(&mut app, code(KeyCode::Esc));
        assert!(app.reviews.editor.is_some());
        let (dialog, _) = confirm_dialog(&app);
        assert!(dialog.title.contains("Discard"));
        update(&mut app, key('n'));
        assert!(app.reviews.editor.is_some());
        update(&mut app, key('q'));
        update(&mut app, key('y'));
        assert!(app.reviews.editor.is_none());
        assert!(!app.quit);
        assert_eq!(app.view, ViewId::Reviews);
    }

    #[test]
    fn save_with_w_and_failures_unblock_the_editor() {
        let mut app = in_editor();
        assert_eq!(update(&mut app, key('w')), vec![]);
        assert!(app.status.as_ref().unwrap().text.contains("no changes"));
        update(&mut app, key(' '));
        let fx = update(&mut app, key('w'));
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveDraft { .. })));
        update(
            &mut app,
            Msg::DraftSaveFailed {
                id: "review-rev00001".into(),
                error: error(ErrorCode::Invalid, "invalid draft", None),
            },
        );
        assert_eq!(editor(&app).busy, None);
        assert!(editor(&app).dirty());
        assert!(app.status.as_ref().unwrap().error);
    }

    #[test]
    fn cancel_asks_first_and_only_for_active_runs() {
        let mut app = on_reviews();
        update(&mut app, shift('J'));
        update(&mut app, key('c'));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Cancel review rev00001?");
        assert!(dialog.lines.iter().any(|l| l.contains("discarded")));
        let fx = update(&mut app, key('y'));
        assert!(fx.contains(&Effect::CancelReview {
            id: "review-rev00001".into()
        }));
        // n does nothing.
        update(&mut app, key('c'));
        let fx = update(&mut app, key('n'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::CancelReview { .. })));
        // A posted run is not cancelled.
        update(&mut app, key('G'));
        update(&mut app, key('c'));
        assert!(app.modal.is_none());
        assert!(app.status.as_ref().unwrap().text.contains("already posted"));
    }

    #[test]
    fn retry_asks_first_and_only_for_failed_or_cancelled_runs() {
        let mut app = on_reviews();
        let mut failed = review("rev00009", "failed", "o/b", 9);
        failed.reason = Some("the agent crashed".into());
        failed.effort = "high".into();
        failed.model = Some("opus".into());
        failed.priority = "high".into();
        update(
            &mut app,
            Msg::Loaded(Loaded::Reviews(vec![
                failed,
                review("rev00002", "running", "o/a", 3),
            ])),
        );
        update(&mut app, shift('J'));
        update(&mut app, shift('R'));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Retry review rev00009?");
        assert!(dialog.lines.iter().any(|l| l.contains("agent crashed")));
        let fx = update(&mut app, key('y'));
        assert!(fx.contains(&Effect::FetchReviewGuides {
            projects: vec!["p1".into()]
        }));
        let plan = app.reviews.plan.as_ref().unwrap();
        assert_eq!(
            (plan.prs[0].number, plan.effort.as_deref()),
            (9, Some("high"))
        );
        assert_eq!(plan.model.as_deref(), Some("opus"));
        assert_eq!(plan.priority.as_deref(), Some("high"));

        // A running run is not retried.
        app.reviews.plan = None;
        app.reviews.starting = false;
        update(&mut app, key('j'));
        update(&mut app, shift('R'));
        assert!(app.modal.is_none());
        assert!(app.status.as_ref().unwrap().text.contains("only failed"));
    }

    #[test]
    fn l_follows_the_highlighted_runs_log() {
        let mut app = on_reviews();
        update(&mut app, shift('J'));
        let fx = update(&mut app, key('l'));
        assert!(fx.contains(&Effect::FetchReviewLog {
            id: "review-rev00001".into(),
            offset: 0
        }));
        update(
            &mut app,
            Msg::ReviewLog {
                id: "review-rev00001".into(),
                chunk: log_chunk(0, "reading src/lib.rs\n", false),
            },
        );
        assert!(render(&app, 100, 40).contains("reading src/lib.rs"));
        let fx = update(&mut app, key('j'));
        assert!(fx.contains(&Effect::FetchReviewLog {
            id: "review-rev00002".into(),
            offset: 0
        }));
        update(&mut app, key('l'));
        assert!(app.reviews.log.is_none());
    }

    #[test]
    fn review_events_refetch_runs_soon_and_requests_throttled() {
        use crate::refresh::REQUESTS_GAP;
        use std::time::Duration;
        let mut app = on_reviews();
        update(&mut app, Msg::Loaded(Loaded::Reviews(reviews())));
        update(&mut app, Msg::Loaded(Loaded::Status(status())));
        tick(&mut app, Duration::from_secs(2));
        let fx = update(&mut app, Msg::Event(event(1, "review.started")));
        assert!(fx.contains(&Effect::Fetch(Resource::Reviews)), "{fx:?}");
        assert!(!fx.contains(&Effect::Fetch(Resource::ReviewRequests)));
        let fx = tick(&mut app, REQUESTS_GAP);
        assert!(
            fx.contains(&Effect::Fetch(Resource::ReviewRequests)),
            "{fx:?}"
        );
        // A draft edit does not ask GitHub again.
        update(
            &mut app,
            Msg::Loaded(Loaded::ReviewRequests(request_list())),
        );
        update(&mut app, Msg::Event(event(2, "review.edited")));
        let fx = tick(&mut app, REQUESTS_GAP);
        assert!(
            !fx.contains(&Effect::Fetch(Resource::ReviewRequests)),
            "{fx:?}"
        );
    }

    #[test]
    fn renders_requests_and_runs() {
        let mut app = on_reviews();
        update(&mut app, key(' '));
        let screen = render(&app, 120, 30);
        assert!(
            screen.contains("Review requests (2, 1 selected)"),
            "{screen}"
        );
        assert!(screen.contains("cannot list o/c"), "{screen}");
        assert!(screen.contains("[x]"), "{screen}");
        assert!(screen.contains("o/b#7"));
        assert!(screen.contains("Fix the bug"));
        assert!(screen.contains("bob"));
        assert!(screen.contains("1d"), "age: {screen}");
        assert!(screen.contains("drafted rev00001"), "{screen}");
        assert!(screen.contains("Review runs (3)"));
        assert!(screen.contains("rev00002"));
        assert!(screen.contains("running"));
        assert!(screen.contains("medium"));
    }

    #[test]
    fn runs_show_a_coloured_verdict_marker_once_drafted_or_posted() {
        use ratatui::style::Color;
        let mut app = on_reviews();
        let mut runs = reviews();
        // rev00001: drafted, request_changes. A posted approve, a posted comment, and a
        // running run whose draft must not show (and a posted one without a draft).
        let with = |short: &str, state: &str, verdict: &str| {
            let mut r = review(short, state, "o/a", 4);
            let mut d = draft();
            d.verdict = verdict.into();
            r.draft = Some(d);
            r
        };
        runs.push(with("rev00004", "posted", "approve"));
        runs.push(with("rev00005", "posted", "comment"));
        runs.push(with("rev00006", "running", "approve"));
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        let buffer = render_buffer(&app, 140, 30);
        let screen = render(&app, 140, 30);
        assert!(screen.contains("drafted ✘"), "{screen}");
        assert!(screen.contains("posted ✔"), "{screen}");
        assert!(screen.contains("posted ●"), "{screen}");
        assert_eq!(
            find_symbol(&buffer, "✘")
                .iter()
                .map(|c| c.2)
                .collect::<Vec<_>>(),
            [Color::Red]
        );
        assert_eq!(
            find_symbol(&buffer, "✔")
                .iter()
                .map(|c| c.2)
                .collect::<Vec<_>>(),
            [Color::Green],
            "only the posted approve, not the running one"
        );
        assert_eq!(
            find_symbol(&buffer, "●")
                .iter()
                .map(|c| c.2)
                .collect::<Vec<_>>(),
            [Color::Yellow]
        );
    }

    #[test]
    fn the_editor_marker_follows_the_verdict_as_v_cycles_it() {
        use ratatui::style::Color;
        let mut app = in_editor();
        let marker = |app: &App| {
            let buffer = render_buffer(app, 120, 30);
            let screen = render(app, 120, 30);
            let line = screen
                .lines()
                .find(|l| l.contains("verdict"))
                .unwrap()
                .to_string();
            let fg = ["✔", "✘", "●"]
                .iter()
                .flat_map(|s| find_symbol(&buffer, s))
                .filter(|(_, y, _)| screen.lines().nth(usize::from(*y)) == Some(line.as_str()))
                .map(|c| c.2)
                .collect::<Vec<_>>();
            (line, fg)
        };
        let (line, fg) = marker(&app);
        assert!(line.contains("verdict ✘ request_changes"), "{line}");
        assert_eq!(fg, [Color::Red]);
        update(&mut app, key('v'));
        let (line, fg) = marker(&app);
        assert!(line.contains("verdict ✔ approve"), "{line}");
        assert_eq!(fg, [Color::Green]);
        // A legacy draft shows its comment verdict in yellow; `v` leaves it for approve.
        let mut app = in_legacy_editor();
        let (line, fg) = marker(&app);
        assert!(line.contains("verdict ● comment"), "{line}");
        assert_eq!(fg, [Color::Yellow]);
        update(&mut app, key('v'));
        let (line, fg) = marker(&app);
        assert!(line.contains("verdict ✔ approve"), "{line}");
        assert_eq!(fg, [Color::Green]);
    }

    #[test]
    fn long_repo_names_keep_the_pr_number_visible() {
        let mut app = on_reviews();
        let mut runs = reviews();
        runs[0].repo = "IABTechLab/trusted-server".into();
        runs[0].number = 1613;
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        let mut list = request_list();
        list.items[0].repo = "IABTechLab/trusted-server".into();
        list.items[0].number = 1614;
        update(&mut app, Msg::Loaded(Loaded::ReviewRequests(list)));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("…usted-server#1613"), "runs: {screen}");
        assert!(screen.contains("…usted-server#1614"), "requests: {screen}");
    }

    #[test]
    fn renders_the_loading_state() {
        let mut app = app();
        update(&mut app, key('2'));
        assert!(render(&app, 100, 20).contains("loading… (asks GitHub)"));
    }

    #[test]
    fn renders_the_draft_editor() {
        let mut app = in_editor();
        update(&mut app, key('v'));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("Draft rev00001 · o/b#7"), "{screen}");
        assert!(screen.contains("verdict ✔ approve"), "{screen}");
        assert!(screen.contains("[unsaved changes]"), "{screen}");
        assert!(screen.contains("Two problems."));
        assert!(screen.contains("Comments (1 of 2 included)"));
        assert!(screen.contains("src/lib.rs:3 (right)"));
        assert!(screen.contains("[ ]"));
        assert!(
            screen.contains("Comment 1 · src/lib.rs:3 (right)"),
            "{screen}"
        );
    }

    #[test]
    fn renders_the_post_confirm() {
        let mut app = in_editor();
        update(&mut app, key('p'));
        let screen = render(&app, 120, 30);
        assert!(
            screen.contains("Post review on o/b#7 to GitHub?"),
            "{screen}"
        );
        assert!(screen.contains("verdict  request_changes"));
        assert!(screen.contains("src/lib.rs:3 (right)"));
        assert!(screen.contains("y post"), "{screen}");
    }

    #[test]
    fn post_confirm_shows_hidden_characters_instead_of_obeying_them() {
        let mut app = in_editor();
        let ed = app.reviews.editor.as_mut().unwrap();
        ed.saved.summary = "ok\u{1b}]8;;https://evil\u{7}hidden\u{1b}[2K".into();
        ed.saved.comments[0].body = "Please see https://evil.example/fix\rNit: rename".into();
        ed.saved.comments[0].path = "src/\u{202e}lib.rs".into();
        let text = post_dialog(editor(&app)).lines.join("\n");
        assert!(
            text.contains("ok\u{241b}]8;;https://evil\u{2407}hidden\u{241b}[2K"),
            "{text}"
        );
        assert!(
            text.contains("Please see https://evil.example/fix\u{240d}Nit: rename"),
            "{text}"
        );
        assert!(text.contains("src/\\u{202e}lib.rs"), "{text}");
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "{text:?}"
        );
    }

    #[test]
    fn posted_but_unrecorded_says_do_not_post_again() {
        let mut app = in_editor();
        update(&mut app, key('p'));
        update(&mut app, key('y'));
        update(
            &mut app,
            Msg::ReviewPostFailed {
                id: "review-rev00001".into(),
                allow_stale: false,
                expected: draft(),
                error: error(
                    ErrorCode::Internal,
                    "the review is already posted on GitHub (https://x/1) but vett could not \
                     record it (disk is full); do not post it again",
                    None,
                ),
            },
        );
        let Some(Modal::Notice(notice)) = &app.modal else {
            panic!("no notice: {:?}", app.modal);
        };
        assert!(
            notice.lines[0].contains("IS ALREADY POSTED"),
            "{:?}",
            notice.lines
        );
        assert!(
            notice
                .lines
                .iter()
                .any(|l| l.contains("Do NOT post it again"))
        );
    }

    #[test]
    fn help_lists_the_keys_of_the_current_mode() {
        let mut app = on_reviews();
        update(&mut app, key('?'));
        let screen = render(&app, 100, 40);
        assert!(screen.contains("start reviews of the selected"), "{screen}");
        assert!(!screen.contains("next verdict"));
        update(&mut app, key('x'));
        update(&mut app, shift('J'));
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('?'));
        let screen = render(&app, 100, 40);
        assert!(screen.contains("Reviews: draft editor"), "{screen}");
        assert!(screen.contains("next verdict"), "{screen}");
    }

    // ---- bulk post ----

    /// On the Reviews view with a second drafted run (rev00004, o/a#4, approve, no summary)
    /// after the three fixture runs; the runs pane focused, cursor on rev00001.
    fn with_two_drafts() -> App {
        let mut app = on_reviews();
        let mut runs = reviews();
        let mut other = review("rev00004", "drafted", "o/a", 4);
        let mut d = draft();
        d.verdict = "approve".into();
        d.summary = String::new();
        other.draft = Some(d);
        runs.push(other);
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        update(&mut app, shift('J'));
        app
    }

    fn bulk_action(app: &App) -> (&ConfirmDialog, &Action, Option<&Action>) {
        match &app.modal {
            Some(Modal::Confirm {
                dialog,
                on_yes,
                on_alt,
                ..
            }) => (dialog, on_yes, on_alt.as_deref()),
            other => panic!("no confirm dialog: {other:?}"),
        }
    }

    fn bulk_effect(fx: &[Effect]) -> Option<(&Vec<BulkPostItem>, bool)> {
        fx.iter().find_map(|e| match e {
            Effect::PostReviews { items, allow_stale } => Some((items, *allow_stale)),
            _ => None,
        })
    }

    fn checked_runs(app: &App) -> Vec<&str> {
        app.reviews.runs.checked().collect()
    }

    #[test]
    fn space_and_a_select_only_drafted_runs_and_follow_their_ids() {
        let mut app = with_two_drafts();
        update(&mut app, key(' '));
        assert_eq!(checked_runs(&app), ["review-rev00001"]);
        // A running run cannot be selected.
        update(&mut app, key('j'));
        update(&mut app, key(' '));
        assert_eq!(checked_runs(&app), ["review-rev00001"]);
        assert!(app.status.as_ref().unwrap().text.contains("only drafted"));
        assert_eq!(app.reviews.requests.checked_count(), 0, "not the requests");
        // a: every drafted run, then none.
        update(&mut app, key('a'));
        assert_eq!(checked_runs(&app), ["review-rev00001", "review-rev00004"]);
        update(&mut app, key('a'));
        assert_eq!(checked_runs(&app), Vec::<&str>::new());
        update(&mut app, key('a'));
        // New runs above keep the selection on the same rows; a posted one drops out.
        let mut runs = runs(&app.data).to_vec();
        runs.insert(0, review("rev00009", "queued", "o/b", 9));
        runs[1].state = "posted".into();
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        assert_eq!(checked_runs(&app), ["review-rev00004"]);
        let screen = render(&app, 140, 30);
        assert!(screen.contains("Review runs (5, 1 selected)"), "{screen}");
        // Only the drafted row has a checkbox.
        let boxes = screen.matches("[x]").count() + screen.matches("[ ]").count();
        assert_eq!(boxes, 1 + 2, "1 drafted run + 2 requests: {screen}");
    }

    #[test]
    fn p_confirms_once_listing_every_selected_review_and_posts_them_in_one_effect() {
        let mut app = with_two_drafts();
        update(&mut app, key('a'));
        assert_eq!(update(&mut app, shift('P')), vec![]);
        let (dialog, on_yes, on_alt) = bulk_action(&app);
        assert_eq!(dialog.title, "Post 2 reviews to GitHub?");
        let text = dialog.lines.join("\n");
        assert!(text.contains("✘ o/b#7  PR 7"), "{text}");
        assert!(
            text.contains("request_changes · 1 of 2 comments included · review rev00001"),
            "{text}"
        );
        assert!(text.contains("    Two problems. …"), "{text}");
        assert!(text.contains("✔ o/a#4  PR 4"), "{text}");
        assert!(text.contains("(no summary)"), "{text}");
        assert!(!text.contains("This panics"), "compact: {text}");
        let Action::PostReviews { items, allow_stale } = on_yes else {
            panic!("{on_yes:?}");
        };
        assert!(!allow_stale);
        assert_eq!(items.len(), 2);
        // Each is sent with the stored draft that was shown.
        assert_eq!(items[0].expected, draft());
        assert_eq!(items[0].id, "review-rev00001");
        assert!(matches!(
            on_alt,
            Some(Action::PostReviews {
                allow_stale: true,
                ..
            })
        ));
        let fx = update(&mut app, key('y'));
        let (items, allow_stale) = bulk_effect(&fx).expect("one bulk effect");
        assert_eq!(
            items.iter().map(|i| i.pr.as_str()).collect::<Vec<_>>(),
            ["o/b#7", "o/a#4"]
        );
        assert!(!allow_stale);
        assert!(app.reviews.bulk.is_some());
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("posting 2 review")
        );
    }

    #[test]
    fn f_in_the_bulk_confirm_posts_all_allowing_stale_heads() {
        let mut app = with_two_drafts();
        update(&mut app, key('a'));
        update(&mut app, shift('P'));
        let fx = update(&mut app, key('f'));
        let (items, allow_stale) = bulk_effect(&fx).expect("one bulk effect");
        assert!(allow_stale);
        assert_eq!(items.len(), 2);
        assert!(app.modal.is_none());
    }

    #[test]
    fn p_without_a_selection_posts_the_highlighted_drafted_run() {
        let mut app = with_two_drafts();
        update(&mut app, key('G'));
        update(&mut app, shift('P'));
        let (dialog, ..) = bulk_action(&app);
        assert_eq!(dialog.title, "Post 1 review to GitHub?");
        assert!(dialog.lines.join("\n").contains("o/a#4"));
        update(&mut app, code(KeyCode::Esc));
        // A running run: nothing to post.
        update(&mut app, key('g'));
        update(&mut app, key('j'));
        update(&mut app, shift('P'));
        assert!(app.modal.is_none());
        assert!(app.status.as_ref().unwrap().text.contains("running"));
        // The requests pane without a selection: nothing either.
        update(&mut app, shift('K'));
        update(&mut app, shift('P'));
        assert!(app.modal.is_none());
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("no drafted review")
        );
        // n cancels.
        update(&mut app, shift('J'));
        update(&mut app, key('g'));
        update(&mut app, shift('P'));
        let fx = update(&mut app, key('n'));
        assert!(bulk_effect(&fx).is_none());
        assert!(app.reviews.bulk.is_none());
    }

    #[test]
    fn a_second_bulk_post_waits_for_the_first() {
        let mut app = with_two_drafts();
        update(&mut app, key('a'));
        update(&mut app, shift('P'));
        update(&mut app, key('y'));
        update(&mut app, shift('P'));
        assert!(app.modal.is_none(), "no second confirm");
        assert!(app.status.as_ref().unwrap().text.contains("wait"));
        // Not even through a stale confirm still on screen.
        let fx = post_many(&mut app, vec![], false);
        assert_eq!(fx, vec![]);
        // Nor a single post from the editor.
        update(&mut app, key('g'));
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('p'));
        assert!(fx.is_empty() && app.modal.is_none(), "{fx:?}");
        update(&mut app, code(KeyCode::Esc));
        update(&mut app, Msg::BulkPostFinished { error: None });
        update(&mut app, code(KeyCode::Esc));
        update(&mut app, shift('P'));
        assert!(
            matches!(app.modal, Some(Modal::Confirm { .. })),
            "{:?}",
            app.modal
        );
    }

    #[test]
    fn bulk_results_stream_to_the_status_line_and_end_in_a_report() {
        let mut app = with_two_drafts();
        let mut third = review("rev00005", "drafted", "o/c", 5);
        third.draft = Some(draft());
        let mut runs = runs(&app.data).to_vec();
        runs.push(third);
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        update(&mut app, key('a'));
        update(&mut app, shift('P'));
        update(&mut app, key('y'));

        let mut posted = review("rev00001", "posted", "o/b", 7);
        posted.url = "https://github.com/o/b/pull/7".into();
        update(
            &mut app,
            Msg::BulkPostProgress {
                index: 0,
                id: "review-rev00001".into(),
                result: Ok(Box::new(posted)),
            },
        );
        let status = app.status.clone().unwrap();
        assert!(!status.error);
        assert_eq!(status.text, "posting reviews 1/3: o/b#7 posted");
        assert!(render(&app, 140, 30).contains("posting 2/3…"));
        update(
            &mut app,
            Msg::BulkPostProgress {
                index: 1,
                id: "review-rev00004".into(),
                result: Err(error(
                    ErrorCode::Conflict,
                    "PR head moved since the draft; re-run or pass allow_stale",
                    None,
                )),
            },
        );
        assert!(app.status.as_ref().unwrap().text.contains("o/a#4 stale"));
        update(
            &mut app,
            Msg::BulkPostProgress {
                index: 2,
                id: "review-rev00005".into(),
                result: Err(error(
                    ErrorCode::Unavailable,
                    "the review may already be posted on GitHub (timeout)",
                    Some("check the PR"),
                )),
            },
        );
        let status = app.status.clone().unwrap();
        assert!(
            status.error && status.text.contains("MAY ALREADY BE POSTED"),
            "{status:?}"
        );
        // A late message for another post is ignored.
        update(
            &mut app,
            Msg::BulkPostProgress {
                index: 2,
                id: "review-other".into(),
                result: Err(error(ErrorCode::Internal, "x", None)),
            },
        );
        assert_eq!(app.reviews.bulk.as_ref().unwrap().results.len(), 3);

        let fx = update(&mut app, Msg::BulkPostFinished { error: None });
        assert!(app.reviews.bulk.is_none());
        assert!(fx.contains(&Effect::Fetch(Resource::Status)), "{fx:?}");
        let Some(Modal::Notice(notice)) = &app.modal else {
            panic!("no report: {:?}", app.modal);
        };
        assert_eq!(
            notice.title,
            "Posted 1 of 3, 1 stale, 1 may already be posted"
        );
        assert_eq!(notice.lines[0], "THESE REVIEWS MAY ALREADY BE POSTED:");
        assert_eq!(notice.lines[1], "  o/c#5");
        let text = notice.lines.join("\n");
        assert!(
            text.contains("posted    o/b#7\n          https://github.com/o/b/pull/7"),
            "{text}"
        );
        assert!(text.contains("stale     o/a#4"), "{text}");
        assert!(text.contains("P then f"), "{text}");
        // Only the stale one stays selected: the ambiguous one is never retried by accident.
        assert_eq!(checked_runs(&app), ["review-rev00004"]);
        assert!(app.status.as_ref().unwrap().error);
        let screen = render(&app, 120, 30);
        assert!(screen.contains("MAY ALREADY BE POSTED"), "{screen}");
    }

    #[test]
    fn a_bulk_post_that_stops_early_reports_what_was_not_posted() {
        let mut app = with_two_drafts();
        update(&mut app, key('a'));
        update(&mut app, shift('P'));
        update(&mut app, key('y'));
        update(
            &mut app,
            Msg::BulkPostProgress {
                index: 0,
                id: "review-rev00001".into(),
                result: Err(error(
                    ErrorCode::Internal,
                    "the review is already posted on GitHub (https://x/1) but vett could not \
                     record it (disk is full); do not post it again",
                    None,
                )),
            },
        );
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("IS ALREADY POSTED")
        );
        update(
            &mut app,
            Msg::BulkPostFinished {
                error: Some(ErrorBody::internal("a panic")),
            },
        );
        let Some(Modal::Notice(notice)) = &app.modal else {
            panic!("no report: {:?}", app.modal);
        };
        let text = notice.lines.join("\n");
        assert!(text.contains("ARE ALREADY POSTED"), "{text}");
        assert!(text.contains("Do NOT post them again"), "{text}");
        assert!(text.contains("not posted o/a#4"), "{text}");
        assert!(text.contains("stopped: a panic"), "{text}");
        assert!(app.reviews.bulk.is_none());
    }

    #[test]
    fn p_in_a_dirty_editor_does_not_post_the_unsaved_draft() {
        let mut app = in_editor();
        update(&mut app, key(' '));
        assert!(editor(&app).dirty());
        let fx = update(&mut app, shift('P'));
        assert!(fx.is_empty() && app.modal.is_none(), "{fx:?}");
        assert!(app.status.as_ref().unwrap().text.contains("save (w)"));
        // Back in the runs pane after saving, the bulk post takes the stored draft only.
        let mut stored = draft();
        stored.verdict = "approve".into();
        let mut list = reviews();
        list[0].draft = Some(stored.clone());
        update(&mut app, Msg::Loaded(Loaded::Reviews(list)));
        update(&mut app, code(KeyCode::Esc));
        update(&mut app, key('y'));
        assert!(app.reviews.editor.is_none());
        update(&mut app, shift('P'));
        let (_, on_yes, _) = bulk_action(&app);
        let Action::PostReviews { items, .. } = on_yes else {
            panic!("{on_yes:?}");
        };
        assert_eq!(items[0].expected, stored);
    }

    #[test]
    fn renders_the_bulk_confirm_with_coloured_markers_and_both_keys() {
        use ratatui::style::Color;
        let mut app = with_two_drafts();
        update(&mut app, key('a'));
        update(&mut app, shift('P'));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("Post 2 reviews to GitHub?"), "{screen}");
        assert!(screen.contains("✘ o/b#7  PR 7"), "{screen}");
        assert!(screen.contains("✔ o/a#4  PR 4"), "{screen}");
        assert!(screen.contains("y post all"), "{screen}");
        assert!(
            screen.contains("f post all, allowing stale heads"),
            "{screen}"
        );
        let buffer = render_buffer(&app, 120, 30);
        let fg = |s: &str| {
            find_symbol(&buffer, s)
                .iter()
                .map(|c| c.2)
                .collect::<Vec<_>>()
        };
        // The dialog's markers; the runs pane's are hidden behind it or the same colour.
        assert!(fg("✘").contains(&Color::Red), "{:?}", fg("✘"));
        assert!(fg("✔").iter().all(|c| *c == Color::Green), "{:?}", fg("✔"));
        assert_ne!(fg("✔"), vec![]);
    }

    #[test]
    fn the_bulk_confirm_scrolls_to_the_last_review() {
        let mut app = on_reviews();
        let runs: Vec<ReviewDto> = (1..=15)
            .map(|n| {
                let mut r = review(&format!("rev{n:05}"), "drafted", "o/b", n);
                r.draft = Some(draft());
                r
            })
            .collect();
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        update(&mut app, shift('J'));
        update(&mut app, key('a'));
        update(&mut app, shift('P'));
        let top = render(&app, 100, 30);
        assert!(top.contains("Post 15 reviews"), "{top}");
        assert!(!top.contains("o/b#15"), "{top}");
        update(&mut app, key('G'));
        let bottom = render(&app, 100, 30);
        assert!(bottom.contains("o/b#15  PR 15"), "{bottom}");
        assert!(bottom.contains("y post all"), "{bottom}");
    }

    #[test]
    fn help_names_the_bulk_post_keys() {
        let mut app = on_reviews();
        update(&mut app, key('?'));
        let screen = render(&app, 140, 40);
        assert!(
            screen.contains("P           post selected (or highlighted) drafted runs"),
            "{screen}"
        );
        assert!(
            screen.contains("space       select highlighted request or drafted run"),
            "{screen}"
        );
    }

    fn too_large_run() -> ReviewDto {
        let mut run = review("rev00009", "failed", "o/big", 275);
        run.effort = "high".into();
        run.reason = Some("the diff is 20 MiB, more than one agent reviews".into());
        run.too_large = Some(vett_api::TooLargeDto {
            diff_bytes: 19 * 1024 * 1024 + 5,
            limit_bytes: 8 * 1024 * 1024,
            agents: 3,
        });
        run
    }

    /// Loads the fixture runs plus one that failed as too large for one agent.
    fn load_too_large(app: &mut App) {
        let mut runs = reviews();
        runs.push(too_large_run());
        update(app, Msg::Loaded(Loaded::Reviews(runs)));
    }

    /// The start `y` sends: the PR again, with its effort and three agents.
    fn three_agents(app: &mut App, fx: &[Effect]) {
        assert!(
            fx.contains(&Effect::FetchReviewGuides {
                projects: vec!["p1".into()]
            }),
            "{fx:?}"
        );
        let plan = app.reviews.plan.as_ref().unwrap();
        assert_eq!(
            (plan.prs[0].number, plan.effort.as_deref(), plan.agents),
            (275, Some("high"), Some(3))
        );
        let fx = answer_guides(app, guides_info(None, 0));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::StartReviews {
                    agents: Some(3),
                    ..
                }
            )),
            "{fx:?}"
        );
    }

    #[test]
    fn a_too_large_review_asks_once_whether_to_use_more_agents() {
        let mut app = app();
        assert!(app.modal.is_none());
        load_too_large(&mut app);
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "o/big#275 is too large for one agent");
        assert!(
            dialog
                .lines
                .iter()
                .any(|l| l == "diff     20 MiB; one agent reviews at most 8 MiB"),
            "{:?}",
            dialog.lines
        );
        assert!(
            dialog
                .lines
                .iter()
                .any(|l| l.starts_with("Review it with 3 agents?")),
            "{:?}",
            dialog.lines
        );
        let screen = render(&app, 120, 40);
        assert!(screen.contains("review with 3 agents"), "{screen}");
        assert!(screen.contains("not now (R asks again)"), "{screen}");
        let fx = update(&mut app, key('y'));
        three_agents(&mut app, &fx);
        // Once a session: the same run listed again does not ask again.
        load_too_large(&mut app);
        assert!(app.modal.is_none());
    }

    #[test]
    fn no_leaves_it_failed_and_r_asks_again() {
        let mut app = on_reviews();
        load_too_large(&mut app);
        let fx = update(&mut app, key('n'));
        assert!(app.modal.is_none());
        assert!(
            !fx.iter()
                .any(|e| matches!(e, Effect::FetchReviewGuides { .. })),
            "{fx:?}"
        );
        tick(&mut app, std::time::Duration::from_secs(1));
        assert!(app.modal.is_none(), "asked again after n");
        update(&mut app, shift('J'));
        let at = visible_runs(&app)
            .iter()
            .position(|r| r.id == "review-rev00009")
            .unwrap();
        for _ in 0..at {
            update(&mut app, key('j'));
        }
        update(&mut app, shift('R'));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "o/big#275 is too large for one agent");
        let fx = update(&mut app, key('y'));
        three_agents(&mut app, &fx);
    }

    #[test]
    fn a_later_run_of_the_pull_request_means_no_question() {
        let mut app = app();
        let mut later = review("rev00010", "queued", "o/big", 275);
        later.queued_at = "2026-11-26T12:00:00Z".into();
        let mut runs = reviews();
        runs.push(too_large_run());
        runs.push(later);
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        assert!(app.modal.is_none(), "{:?}", app.modal);
    }

    #[test]
    fn retrying_a_run_keeps_its_agents() {
        let mut app = on_reviews();
        let mut failed = review("rev00009", "failed", "o/b", 9);
        failed.agents = 4;
        update(&mut app, Msg::Loaded(Loaded::Reviews(vec![failed])));
        update(&mut app, shift('J'));
        update(&mut app, shift('R'));
        let (dialog, _) = confirm_dialog(&app);
        assert!(
            dialog.lines.iter().any(|l| l == "agents  up to 4"),
            "{:?}",
            dialog.lines
        );
        update(&mut app, key('y'));
        assert_eq!(app.reviews.plan.as_ref().unwrap().agents, Some(4));
    }

    #[test]
    fn the_question_waits_for_the_editor_and_other_dialogs() {
        let mut app = in_editor();
        load_too_large(&mut app);
        assert!(app.modal.is_none(), "it must not cover the editor");
        update(&mut app, code(KeyCode::Esc));
        assert!(app.reviews.editor.is_none());
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "o/big#275 is too large for one agent");

        let mut app = on_reviews();
        update(&mut app, shift('J'));
        update(&mut app, key('c'));
        let (dialog, _) = confirm_dialog(&app);
        assert!(
            dialog.title.starts_with("Cancel review"),
            "{}",
            dialog.title
        );
        load_too_large(&mut app);
        let (dialog, _) = confirm_dialog(&app);
        assert!(
            dialog.title.starts_with("Cancel review"),
            "{}",
            dialog.title
        );
        update(&mut app, code(KeyCode::Esc));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "o/big#275 is too large for one agent");
    }

    #[test]
    fn a_too_large_failure_event_fetches_the_reviews_in_any_view() {
        let mut app = app();
        update(&mut app, key('4'));
        assert_ne!(app.view, ViewId::Reviews);
        let mut e = event(5, "review.failed");
        e.payload = serde_json::json!({
            "review_id": "review-rev00009",
            "too_large": {"diff_bytes": 1, "limit_bytes": 1, "agents": 2},
        });
        let fx = update(&mut app, Msg::Event(e));
        assert!(fx.contains(&Effect::Fetch(Resource::Reviews)), "{fx:?}");
    }

    #[test]
    fn d_in_the_editor_discards_or_deletes_the_draft() {
        let mut app = in_editor();
        update(&mut app, key('d'));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Discard the draft of review rev00001?");
        assert!(dialog.lines.iter().any(|l| l == "Nothing is posted."));
        let screen = render(&app, 120, 40);
        assert!(screen.contains("x discard and delete"), "{screen}");
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::CancelReview {
                id: "review-rev00001".into()
            }),
            "{fx:?}"
        );
        assert!(app.reviews.editor.is_none());

        let mut app = in_editor();
        update(&mut app, key('d'));
        let fx = update(&mut app, key('x'));
        assert!(
            fx.contains(&Effect::DeleteReviews {
                ids: vec!["review-rev00001".into()]
            }),
            "{fx:?}"
        );
        assert!(app.reviews.editor.is_none());

        // esc keeps the draft and the editor.
        let mut app = in_editor();
        update(&mut app, key('d'));
        let fx = update(&mut app, code(KeyCode::Esc));
        assert!(fx.is_empty(), "{fx:?}");
        assert!(app.reviews.editor.is_some());
    }

    /// The runs of `o/big#275`, newest first: failed, drafted, running, failed; then one of
    /// another PR.
    fn big_runs() -> Vec<ReviewDto> {
        let mut runs: Vec<ReviewDto> = [
            ("f0000001", "failed"),
            ("d0000002", "drafted"),
            ("r0000003", "running"),
            ("f0000004", "failed"),
        ]
        .into_iter()
        .map(|(short, state)| review(short, state, "o/big", 275))
        .collect();
        runs[1].draft = Some(draft());
        runs.push(review("f0000005", "failed", "o/other", 1));
        runs
    }

    fn on_runs(runs: Vec<ReviewDto>) -> App {
        let mut app = on_reviews();
        update(&mut app, Msg::Loaded(Loaded::Reviews(runs)));
        update(&mut app, shift('J'));
        app
    }

    #[test]
    fn capital_d_deletes_the_highlighted_ended_run_or_all_of_its_pr() {
        let mut app = on_runs(big_runs());
        update(&mut app, shift('D'));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Delete review f0000001?");
        assert!(
            dialog.lines.iter().any(|l| l
                == "a deletes all 3 ended runs of o/big#275 (1 drafted, 2 failed); drafts \
                    among them are discarded."),
            "{:?}",
            dialog.lines
        );
        let fx = update(&mut app, key('a'));
        assert!(
            fx.contains(&Effect::DeleteReviews {
                ids: vec![
                    "review-f0000001".into(),
                    "review-d0000002".into(),
                    "review-f0000004".into(),
                ]
            }),
            "{fx:?}"
        );

        let mut app = on_runs(big_runs());
        update(&mut app, shift('D'));
        let fx = update(&mut app, key('y'));
        assert!(
            fx.contains(&Effect::DeleteReviews {
                ids: vec!["review-f0000001".into()]
            }),
            "{fx:?}"
        );

        // A PR with one ended run: no `a`.
        let mut app = on_runs(vec![review("f0000005", "failed", "o/other", 1)]);
        update(&mut app, shift('D'));
        let (dialog, _) = confirm_dialog(&app);
        assert!(dialog.alt.is_none());
        assert!(!dialog.lines.iter().any(|l| l.starts_with("a deletes")));
    }

    #[test]
    fn capital_d_refuses_a_running_review() {
        let mut runs = big_runs();
        runs.rotate_left(2);
        let mut app = on_runs(runs);
        assert_eq!(highlighted_run(&app).unwrap().state, "running");
        let fx = update(&mut app, shift('D'));
        assert!(app.modal.is_none());
        assert!(fx.is_empty(), "{fx:?}");
        let status = app.status.as_ref().unwrap();
        assert_eq!(
            status.text,
            "review r0000003 is running; cancel it (c) before deleting it"
        );
    }

    #[test]
    fn deleted_runs_leave_the_list_and_failures_are_said() {
        let mut app = in_editor();
        let gone = review("rev00001", "drafted", "o/b", 7);
        let refused = ErrorBody::new(ErrorCode::Conflict, "review x is running")
            .with_hint("cancel it first, then delete it");
        let fx = update(
            &mut app,
            Msg::Done(Done::ReviewsDeleted {
                deleted: vec![gone],
                failed: vec![("review-rev00002".into(), refused)],
            }),
        );
        assert!(app.reviews.editor.is_none(), "the editor showed it");
        assert!(!runs(&app.data).iter().any(|r| r.id == "review-rev00001"));
        let status = app.status.as_ref().unwrap();
        assert!(status.error);
        assert_eq!(
            status.text,
            "deleted review rev00001 (o/b#7); cannot delete review rev00002: review x is \
             running (cancel it first, then delete it)"
        );
        assert!(fx.contains(&Effect::Fetch(Resource::Reviews)), "{fx:?}");

        let mut app = on_reviews();
        update(
            &mut app,
            Msg::Done(Done::ReviewsDeleted {
                deleted: vec![
                    review("rev00002", "running", "o/a", 3),
                    review("rev00003", "posted", "o/a", 1),
                ],
                failed: vec![],
            }),
        );
        assert_eq!(app.status.as_ref().unwrap().text, "deleted 2 reviews");
    }

    #[test]
    fn enter_on_failed_run_opens_inspect_popup_and_x_deletes() {
        let mut failed = review("fail0001", "failed", "o/a", 42);
        failed.reason = Some("exit status 1".into());
        let mut app = on_reviews();
        update(&mut app, Msg::Loaded(Loaded::Reviews(vec![failed])));
        update(&mut app, shift('J'));

        update(&mut app, code(KeyCode::Enter));
        let (dialog, _) = confirm_dialog(&app);
        assert_eq!(dialog.title, "Review fail0001 (failed)");
        assert!(dialog.lines.iter().any(|l| l.contains("exit status 1")));
        assert!(dialog.extras.iter().any(|(k, l)| *k == 'R' && l == "retry"));
        assert!(
            dialog
                .extras
                .iter()
                .any(|(k, l)| *k == 'x' && l == "delete")
        );

        update(&mut app, key('x'));
        let (confirm, _) = confirm_dialog(&app);
        assert_eq!(confirm.title, "Delete review fail0001?");
        let fx = update(&mut app, key('y'));
        assert!(fx.contains(&Effect::DeleteReviews {
            ids: vec!["review-fail0001".into()]
        }));

        // Pressing x directly on the runs pane also asks before deleting.
        update(&mut app, key('x'));
        let (confirm, _) = confirm_dialog(&app);
        assert_eq!(confirm.title, "Delete review fail0001?");
    }
}
