//! Reviews: review requests (top pane, multi-select, bulk start with an effort picker), the
//! agent's review runs (bottom pane, cancel, log tail) and the draft editor of a drafted run
//! (toggle and edit comments, verdict, summary, save, post after a confirm listing exactly
//! what will be posted).

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Wrap};
use trd_api::{
    DraftCommentDto, ErrorBody, ErrorCode, GuideChoiceDto, GuideSelectionDto, REVIEW_EFFORTS,
    REVIEW_VERDICTS, ReviewDraftDto, ReviewDto, ReviewGuideDto, ReviewGuidesDto, ReviewLogDto,
    ReviewPrRef, ReviewRequestDto,
};

use crate::app::{Action, App, Data, Modal};
use crate::effect::{EditTarget, Effect};
use crate::fmt;
use crate::msg::{Done, Resource, describe};
use crate::views::builds::{LogTail, draw_log_tail};
use crate::widgets::{
    ConfirmDialog, ListSelection, Nav, Notice, Picker, SelectableTable, TableRow,
};

pub const SHOWN: &[Resource] = &[Resource::Reviews, Resource::ReviewRequests];
pub const KEYS: &[(&str, &str)] = &[
    ("K / J", "focus the requests / runs pane"),
    ("space", "select the highlighted request"),
    ("a", "select all requests, or none"),
    (
        "s",
        "start reviews of the selected (or highlighted) requests",
    ),
    ("enter", "open the draft of a drafted run"),
    ("c", "cancel the highlighted run (asks first)"),
    ("l", "show / hide the highlighted run's log"),
    ("o", "open the PR in the browser"),
];
pub const EDITOR_KEYS: &[(&str, &str)] = &[
    ("space", "include / exclude the comment"),
    ("e", "edit the comment in $EDITOR"),
    ("S", "edit the summary in $EDITOR"),
    ("v", "next verdict"),
    ("w", "save the draft"),
    ("p", "post (saves first, then asks)"),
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

#[derive(Debug, Default)]
pub struct ReviewsState {
    pub focus: Pane,
    /// Over the review requests; checks keyed by [`request_key`].
    pub requests: ListSelection,
    /// Over the review runs (newest first).
    pub runs: ListSelection,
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
}

/// A start whose review guides are being chosen, project by project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartPlan {
    pub prs: Vec<ReviewPrRef>,
    pub effort: String,
    /// Projects (with no remembered choice and some candidates) still to ask about.
    pub ask: VecDeque<ReviewGuidesDto>,
    /// Project names by id, for the questions.
    pub names: BTreeMap<String, String>,
    /// Chosen so far, by project id. Projects not in it use their remembered choice.
    pub guides: BTreeMap<String, GuideSelectionDto>,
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

fn highlighted_request(app: &App) -> Option<&ReviewRequestDto> {
    let reqs = requests(&app.data);
    reqs.get(app.reviews.requests.selected(reqs.len())?)
}

pub fn highlighted_run(app: &App) -> Option<&ReviewDto> {
    let runs = runs(&app.data);
    runs.get(app.reviews.runs.selected(runs.len())?)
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
        KeyCode::Char(' ') => {
            if app.reviews.focus == Pane::Requests {
                if let Some(k) = highlighted_request(app).map(request_key) {
                    app.reviews.requests.toggle(&k);
                }
            } else {
                app.info("space selects review requests (K focuses them)");
            }
            Vec::new()
        }
        KeyCode::Char('a') => {
            let keys: Vec<String> = requests(&app.data).iter().map(request_key).collect();
            app.reviews.requests.toggle_all(keys);
            Vec::new()
        }
        KeyCode::Char('s') => {
            start(app);
            Vec::new()
        }
        KeyCode::Enter => {
            open_editor(app);
            Vec::new()
        }
        KeyCode::Char('c') => {
            cancel(app);
            Vec::new()
        }
        KeyCode::Char('l') => {
            app.reviews.log_open = !app.reviews.log_open;
            if !app.reviews.log_open {
                app.reviews.log = None;
            }
            Vec::new()
        }
        KeyCode::Char('o') => {
            let url = match app.reviews.focus {
                Pane::Requests => highlighted_request(app).map(|r| r.url.clone()),
                Pane::Runs => highlighted_run(app).map(|r| r.url.clone()),
            };
            url.map(Effect::OpenUrl).into_iter().collect()
        }
        _ => return None,
    };
    Some(effects)
}

/// `s`: the checked requests, else the highlighted one (requests pane), then the effort picker.
fn start(app: &mut App) {
    if app.reviews.starting {
        app.info("wait: the reviews are being started…");
        return;
    }
    let reqs = requests(&app.data);
    let mut chosen: Vec<&ReviewRequestDto> = reqs
        .iter()
        .filter(|r| app.reviews.requests.is_checked(&request_key(r)))
        .collect();
    if chosen.is_empty() && app.reviews.focus == Pane::Requests {
        chosen.extend(highlighted_request(app));
    }
    if chosen.is_empty() {
        app.info("no review request selected (space selects, K focuses the requests)");
        return;
    }
    let prs: Vec<ReviewPrRef> = chosen
        .iter()
        .map(|r| ReviewPrRef {
            project: r.project_id.clone(),
            number: r.number,
        })
        .collect();
    let title = if let [one] = chosen.as_slice() {
        format!("Review {}#{} at effort", one.repo, one.number)
    } else {
        format!("Review {} PRs at effort", prs.len())
    };
    let options: Vec<String> = REVIEW_EFFORTS.iter().map(|e| (*e).to_string()).collect();
    let actions = REVIEW_EFFORTS
        .iter()
        .map(|e| Action::StartReviews {
            prs: prs.clone(),
            effort: (*e).to_string(),
        })
        .collect();
    let medium = REVIEW_EFFORTS
        .iter()
        .position(|e| *e == "medium")
        .unwrap_or(0);
    app.pick(Picker::new(title, options).with_cursor(medium), actions);
}

/// After the effort picker: looks up each project's review guides first.
pub fn plan_start(app: &mut App, prs: Vec<ReviewPrRef>, effort: String) -> Vec<Effect> {
    let mut projects: Vec<String> = Vec::new();
    for pr in &prs {
        if !projects.contains(&pr.project) {
            projects.push(pr.project.clone());
        }
    }
    app.reviews.plan = Some(StartPlan {
        prs,
        effort,
        ask: VecDeque::new(),
        names: BTreeMap::new(),
        guides: BTreeMap::new(),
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
    app.info(format!(
        "starting {} review(s) at {} effort…",
        plan.prs.len(),
        plan.effort
    ));
    vec![Effect::StartReviews {
        prs: plan.prs,
        effort: plan.effort,
        guides: plan.guides,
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
                    "(change it later with `trd review guide`)".to_string(),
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
                    "y: reviews in this project use no guide, and trd does not ask again"
                        .to_string(),
                    "n: no guide this time; ask next time".to_string(),
                    "(change it later with `trd review guide`)".to_string(),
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

fn cancel(app: &mut App) {
    if app.reviews.focus != Pane::Runs {
        app.info("c cancels a review run (J focuses the runs)");
        return;
    }
    let Some(run) = highlighted_run(app) else {
        app.info("no review run selected");
        return;
    };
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
    if run.state == "drafted" {
        lines.push("The draft is discarded; nothing is posted.".to_string());
    }
    let dialog = ConfirmDialog::new(format!("Cancel review {}?", run.short_id), lines);
    let id = run.id.clone();
    app.confirm(dialog, Action::CancelReview { id });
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

pub fn nav(app: &mut App, nav: Nav) {
    if let Some(ed) = app.reviews.editor.as_mut() {
        let len = ed.draft.comments.len();
        ed.sel.nav(nav, len);
        return;
    }
    match app.reviews.focus {
        Pane::Requests => {
            let len = requests(&app.data).len();
            app.reviews.requests.nav(nav, len);
        }
        Pane::Runs => {
            let len = runs(&app.data).len();
            app.reviews.runs.nav(nav, len);
        }
    }
}

// ---- results ----

/// Called for every loaded resource (not only [`SHOWN`] ones).
pub fn on_loaded(app: &mut App, resource: Resource) {
    match resource {
        Resource::ReviewRequests => {
            let keys: Vec<String> = requests(&app.data).iter().map(request_key).collect();
            let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
            app.reviews.requests.follow(&keys);
            app.reviews.requests.retain(keys);
        }
        Resource::Reviews => {
            let runs = runs(&app.data);
            let keys: Vec<&str> = runs.iter().map(|r| r.id.as_str()).collect();
            app.reviews.runs.follow(&keys);
            if let Some(ed) = app.reviews.editor.as_mut()
                && let Some(run) = runs.iter().find(|r| r.id == ed.id)
            {
                ed.state.clone_from(&run.state);
            }
        }
        _ => {}
    }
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
        Done::BuildCancelled(_) => Vec::new(),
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
            refetch_reviews(app)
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
        lines.push("Do NOT post it again: trd records it at the next post or edit.".to_string());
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
        draw_editor(ed, frame, area);
        return;
    }
    let [top, bottom] = Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).areas(area);
    draw_requests(app, frame, top);
    if app.reviews.log_open {
        let [runs_area, log_area] =
            Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).areas(bottom);
        draw_runs(app, frame, runs_area);
        match &app.reviews.log {
            Some(log) => draw_log_tail(log, frame, log_area),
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

fn draw_requests(app: &App, frame: &mut Frame, area: Rect) {
    let reqs = requests(&app.data);
    let mut title = format!(" Review requests ({}", reqs.len());
    let checked = app.reviews.requests.checked_count();
    if checked > 0 {
        let _ = write!(title, ", {checked} selected");
    }
    title.push(')');
    if let Some(list) = &app.data.review_requests
        && !list.warnings.is_empty()
    {
        let repos: Vec<&str> = list.warnings.iter().map(|w| w.repo.as_str()).collect();
        let _ = write!(title, " · cannot list {}", repos.join(", "));
    }
    title.push(' ');
    let rows = reqs
        .iter()
        .map(|r| {
            let review = request_review(&app.data, r);
            let (state, review_text) = match &review {
                Some((state, short)) => (state.as_str(), format!("{state} {short}")),
                None => ("", String::new()),
            };
            TableRow::new(
                request_key(r),
                [
                    Cell::from(fmt::pr_label(&r.repo, r.number, usize::from(PR_WIDTH))),
                    Cell::from(one_line(&r.title)),
                    Cell::from(one_line(&r.author)),
                    Cell::from(fmt::age(&r.updated_at, app.wall)),
                    Cell::from(if r.is_draft { "draft" } else { "" }).dim(),
                    Cell::from(review_text).style(fmt::state_style(state)),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        title,
        &["PR", "title", "author", "age", "draft", "review"],
        vec![
            Constraint::Length(PR_WIDTH),
            Constraint::Fill(1),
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
    .empty(if app.data.review_requests.is_none() {
        "loading… (asks GitHub)"
    } else {
        "no open PRs await your review"
    })
    .render(frame, area);
}

fn draw_runs(app: &App, frame: &mut Frame, area: Rect) {
    let runs = runs(&app.data);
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
            TableRow::new(
                r.id.clone(),
                [
                    Cell::from(r.short_id.as_str()),
                    Cell::from(fmt::pr_label(&r.repo, r.number, usize::from(PR_WIDTH))),
                    state_cell(r),
                    Cell::from(r.effort.as_str()),
                    guide_cell(r.guide.as_ref()),
                    Cell::from(fmt::age(when, app.wall)),
                    Cell::from(one_line(note)).dim(),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        format!(" Review runs ({}) ", runs.len()),
        &[
            "id",
            "PR",
            "state",
            "effort",
            "guide",
            "age",
            "title / reason",
        ],
        vec![
            Constraint::Length(8),
            Constraint::Length(PR_WIDTH),
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(16),
            Constraint::Length(5),
            Constraint::Fill(1),
        ],
        rows,
    )
    .cursor(app.reviews.runs.selected(runs.len()))
    .focused(app.reviews.focus == Pane::Runs)
    .empty(if app.data.reviews.is_none() {
        "loading…"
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

/// A run's guide in the runs pane: its file name, or a dim `-`.
fn guide_cell(guide: Option<&ReviewGuideDto>) -> Cell<'static> {
    match guide {
        Some(g) => Cell::from(one_line(g.path.rsplit('/').next().unwrap_or(&g.path))).cyan(),
        None => Cell::from("-").dim(),
    }
}

/// Summary lines shown in the editor header (the rest is cut with `…`).
const SUMMARY_LINES: usize = 6;

fn draw_editor(ed: &DraftEditor, frame: &mut Frame, area: Rect) {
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
    draw_comments(ed, frame, comments, detail);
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

fn draw_comments(ed: &DraftEditor, frame: &mut Frame, comments: Rect, detail: Rect) {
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
            project: "trd".into(),
            project_id: "p1".into(),
            candidates: (0..candidates)
                .map(|i| trd_api::GuideCandidateDto {
                    path: format!(".claude/agents/review-{i}.md"),
                    size: 2048,
                })
                .collect(),
            remembered,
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
        assert_eq!(picker.title, "Review guide for trd");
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
            "Always use .claude/agents/review-1.md for reviews in trd?"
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
        assert_eq!(confirm_dialog(&app).0.title, "Never ask again for trd?");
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
    fn s_opens_the_effort_picker_at_medium_and_starts_in_one_bulk_call() {
        let mut app = on_reviews();
        update(&mut app, key('a'));
        assert_eq!(update(&mut app, key('s')), vec![]);
        let Some(Modal::Picker { picker, .. }) = &app.modal else {
            panic!("no picker: {:?}", app.modal);
        };
        assert_eq!(picker.options, ["low", "medium", "high", "xhigh"]);
        assert_eq!(picker.chosen(), Some(1));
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
                effort: "high".into(),
                guides: BTreeMap::new(),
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
            effort: "medium".into(),
            guides: BTreeMap::new(),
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
        assert!(app.status.as_ref().unwrap().text.contains("running"));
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
        assert!(matches!(app.modal, Some(Modal::Picker { .. })));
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
                    "the review is already posted on GitHub (https://x/1) but trd could not \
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
}
