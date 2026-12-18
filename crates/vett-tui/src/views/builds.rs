//! Builds: the queue (running, then queued), recent finished builds, and the selected build's
//! log tail, polled by offset while selected.

use std::cell::Cell as Lazy;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::{Block, Cell, Paragraph};
use vett_api::{BuildDto, BuildLogDto};

use crate::app::{Action, App, Data};
use crate::effect::Effect;
use crate::fmt;
use crate::msg::Resource;
use crate::widgets::filter::NO_MATCH;
use crate::widgets::{
    ConfirmDialog, Filter, HitMap, ListSelection, LogPane, Nav, PaneId, SelectableTable, TableRow,
};

pub const SHOWN: &[Resource] = &[Resource::Builds];
pub const KEYS: &[(&str, &str)] = &[
    ("enter", "inspect the build and its actions"),
    ("c", "cancel the selected build (asks first)"),
    ("R", "run the selected build again (asks first)"),
    ("f", "how to fetch files from the selected remote build"),
];

/// Poll a running build's log this often.
const LOG_POLL: Duration = Duration::from_secs(1);
/// Keep at most this much of a log in memory (the tail).
const LOG_KEEP: usize = 256 * 1024;
/// Characters of one log line drawn (the rest would be off screen anyway).
const LINE_MAX: usize = 1000;

#[derive(Debug, Default)]
pub struct BuildsState {
    /// Over [`ordered`]: queue rows first, then recent ones.
    pub sel: ListSelection,
    pub log: Option<LogTail>,
    /// Over both tables.
    pub filter: Filter,
}

/// The tail of one build's log, read by offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogTail {
    pub id: String,
    pub offset: u64,
    /// Raw log text (at most [`LOG_KEEP`] bytes of the end); sanitized when drawn.
    pub text: String,
    /// The build finished and the whole log has been read.
    pub complete: bool,
    pub inflight: bool,
    pub last_poll: Option<Instant>,
    /// The last chunk had data: there may be more right away.
    pub more: bool,
    pub error: Option<String>,
    /// Lines scrolled back from the end (the mouse wheel); 0 follows the tail.
    pub back: usize,
    /// The largest useful `back`, learnt when drawn.
    max_back: Lazy<usize>,
}

/// Log lines one wheel step scrolls.
const WHEEL_LINES: usize = 3;

impl LogTail {
    /// A wheel step: `up` scrolls back into the log, down towards its end.
    pub fn wheel(&mut self, up: bool) {
        self.back = if up {
            (self.back + WHEEL_LINES).min(self.max_back.get())
        } else {
            self.back.saturating_sub(WHEEL_LINES)
        };
    }

    pub(crate) fn new(id: &str) -> Self {
        Self {
            id: id.to_string(),
            offset: 0,
            text: String::new(),
            complete: false,
            inflight: false,
            last_poll: None,
            more: false,
            error: None,
            back: 0,
            max_back: Lazy::new(0),
        }
    }

    /// The offset to read next, if a read is due at `now` (then marks it in flight).
    pub(crate) fn next_read(&mut self, now: Instant) -> Option<u64> {
        let due = self
            .last_poll
            .is_none_or(|at| self.more || now.saturating_duration_since(at) >= LOG_POLL);
        if self.inflight || self.complete || !due {
            return None;
        }
        self.inflight = true;
        self.last_poll = Some(now);
        Some(self.offset)
    }

    /// A chunk read from `chunk.offset` arrived.
    pub(crate) fn apply(&mut self, chunk: &BuildLogDto) {
        self.inflight = false;
        self.error = None;
        if chunk.offset != self.offset {
            return; // A stale answer; ask again from our offset.
        }
        self.append(&chunk.data);
        self.offset = chunk.next_offset;
        self.more = !chunk.data.is_empty();
        self.complete = chunk.finished && chunk.data.is_empty();
    }

    pub(crate) fn failed(&mut self, error: String) {
        self.inflight = false;
        self.more = false;
        self.error = Some(error);
    }

    fn append(&mut self, data: &str) {
        self.text.push_str(data);
        if self.text.len() > LOG_KEEP {
            let cut = self.text.len() - LOG_KEEP;
            // Cut after the first newline past `cut` (a newline byte is always a char
            // boundary); with none (one huge line, `\r` progress bars), at the first char
            // boundary, so the tail is kept rather than the whole buffer dropped.
            let start = self.text.as_bytes()[cut..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or_else(
                    || {
                        (cut..=self.text.len())
                            .find(|i| self.text.is_char_boundary(*i))
                            .unwrap_or(cut)
                    },
                    |i| cut + i + 1,
                );
            self.text.drain(..start);
        }
    }
}

fn is_active(b: &BuildDto) -> bool {
    matches!(b.state.as_str(), "queued" | "running")
}

/// `(queue, recent)`: running then queued (oldest first), and finished builds newest first.
pub fn split(data: &Data) -> (Vec<&BuildDto>, Vec<&BuildDto>) {
    let Some(builds) = &data.builds else {
        return (Vec::new(), Vec::new());
    };
    let mut queue: Vec<&BuildDto> = builds.iter().filter(|b| is_active(b)).collect();
    queue.sort_by(|a, b| {
        (a.state != "running", &a.queued_at).cmp(&(b.state != "running", &b.queued_at))
    });
    let recent = builds.iter().filter(|b| !is_active(b)).collect();
    (queue, recent)
}

/// The state column's text.
fn state_text(b: &BuildDto) -> String {
    match (b.state.as_str(), b.exit_code) {
        ("failed", Some(code)) => format!("failed ({code})"),
        (s, _) => s.to_string(),
    }
}

/// Why a build was cancelled when a daemon that died left it queued or running.
const RESTARTED: &str = "daemon restarted";

fn note(b: &BuildDto) -> std::borrow::Cow<'_, str> {
    if b.state == "cancelled" && b.reason.as_deref() == Some(RESTARTED) {
        // Builds are not rerun on their own: offer it.
        return format!("{RESTARTED} · R to run again").into();
    }
    b.waiting
        .as_deref()
        .or(b.fallback.as_deref())
        .or(b.reason.as_deref())
        .unwrap_or("")
        .into()
}

/// The "where" column: `local`, the remote's name, or `name→local` after a fallback.
fn where_text(b: &BuildDto) -> String {
    let host = b.target.strip_prefix("remote:");
    match (host, b.fallback.is_some()) {
        (Some(h), true) => format!("{h}→local"),
        (Some(h), false) => h.to_string(),
        (None, _) => "local".to_string(),
    }
}

/// Each remote host's load for the queue's title: ` · buildbox 1/2 +3`.
fn hosts_text(app: &App) -> String {
    let Some(status) = &app.data.status else {
        return String::new();
    };
    let mut out = String::new();
    for r in &status.remotes {
        let _ = write!(out, " · {} {}/{}", r.name, r.running, r.max_concurrent);
        if r.queued > 0 {
            let _ = write!(out, " +{}", r.queued);
        }
    }
    out
}

/// Whether `/` lets `b` through: its columns (but its relative age).
fn matches(filter: &Filter, b: &BuildDto) -> bool {
    let state = state_text(b);
    let place = where_text(b);
    filter.matches([
        b.short_id.as_str(),
        &state,
        &place,
        b.project.as_deref().unwrap_or("-"),
        &b.command,
        &note(b),
    ])
}

/// [`split`] after the filter.
pub fn visible_split(app: &App) -> (Vec<&BuildDto>, Vec<&BuildDto>) {
    let f = &app.builds.filter;
    let (mut queue, mut recent) = split(&app.data);
    queue.retain(|b| {
        app.matches_project_name(crate::app::ViewId::Builds, b.project.as_deref()) && matches(f, b)
    });
    recent.retain(|b| {
        app.matches_project_name(crate::app::ViewId::Builds, b.project.as_deref()) && matches(f, b)
    });
    (queue, recent)
}

/// All rows the filter (and any active custom tab) shows, in display order.
pub fn ordered(app: &App) -> Vec<&BuildDto> {
    let (mut queue, recent) = visible_split(app);
    queue.extend(recent);
    let tab = app
        .active_tab_spec()
        .filter(|t| t.base_view == vett_api::flow::TabBaseView::Builds);
    crate::tabs::filter_for_list(app, "builds", tab, queue)
}

pub fn selected(app: &App) -> Option<&BuildDto> {
    let rows = ordered(app);
    let i = app.builds.sel.selected(rows.len())?;
    rows.get(i).copied()
}

pub(crate) fn confirm_cancel_by_id(app: &mut App, id: &str) {
    let Some(build) = app
        .data
        .builds
        .iter()
        .flatten()
        .find(|b| b.id == id)
        .cloned()
    else {
        app.info("no build selected");
        return;
    };
    confirm_cancel_build(app, &build);
}

pub(crate) fn confirm_rerun_by_id(app: &mut App, id: &str) {
    let Some(build) = app
        .data
        .builds
        .iter()
        .flatten()
        .find(|b| b.id == id)
        .cloned()
    else {
        app.info("no build selected");
        return;
    };
    confirm_rerun_build(app, &build);
}

fn confirm_cancel_build(app: &mut App, build: &BuildDto) {
    if !is_active(build) {
        let text = format!("build {} already {}", build.short_id, build.state);
        app.info(text);
        return;
    }
    let dialog = ConfirmDialog::new(
        format!("Cancel build {}?", build.short_id),
        vec![
            format!("command  {}", build.command),
            format!("state    {}", build.state),
            format!("cwd      {}", build.cwd),
        ],
    );
    let id = build.id.clone();
    app.confirm(dialog, Action::CancelBuild { id });
}

fn confirm_rerun_build(app: &mut App, build: &BuildDto) {
    let dialog = ConfirmDialog::new(
        format!("Run build {} again?", build.short_id),
        vec![
            format!("command  {}", build.command),
            format!("cwd      {}", build.cwd),
            format!("on       {}", build.target),
        ],
    );
    let id = build.id.clone();
    app.confirm(dialog, Action::RerunBuild { id });
}

fn inspect(app: &mut App) {
    let Some(b) = selected(app).cloned() else {
        app.info("no build selected");
        return;
    };
    let mut lines = vec![format!("command  {}", b.command)];
    if let Some(p) = &b.project {
        lines.push(format!("project  {p}"));
    }
    if let Some(t) = &b.task {
        lines.push(format!("task     {t}"));
    }
    lines.push(format!("state    {}", state_text(&b)));
    lines.push(format!("on       {}", where_text(&b)));
    lines.push(format!("cwd      {}", b.cwd));
    lines.push(format!("priority {}", b.priority));
    lines.push(format!("by       {}", b.requested_by));
    if let Some(w) = &b.waiting {
        lines.push(format!("waiting  {w}"));
    }
    if let Some(fb) = &b.fallback {
        lines.push(format!("fallback {fb}"));
    }
    if let Some(r) = &b.reason {
        lines.push(format!("reason   {r}"));
    }
    let mut extras = Vec::new();
    let (mut dialog, primary) = if is_active(&b) {
        extras.push(('R', Action::ConfirmRerunBuild(b.id.clone())));
        (
            ConfirmDialog::new(format!("Build {} ({})", b.short_id, state_text(&b)), lines)
                .with_key('c', "cancel build")
                .with_extra('R', "run again")
                .with_esc("close"),
            Action::ConfirmCancelBuild(b.id.clone()),
        )
    } else {
        (
            ConfirmDialog::new(format!("Build {} ({})", b.short_id, state_text(&b)), lines)
                .with_key('R', "run again")
                .with_esc("close"),
            Action::ConfirmRerunBuild(b.id.clone()),
        )
    };
    if b.ran_on == "local" {
        dialog = dialog.with_extra('t', "terminal");
        extras.push((
            't',
            Action::OpenShell {
                path: b.cwd,
                project: b.project.unwrap_or_default(),
            },
        ));
    }
    app.confirm_with(dialog, primary, extras);
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    match key.code {
        KeyCode::Enter => {
            inspect(app);
            Some(Vec::new())
        }
        KeyCode::Char('c') => {
            let Some(build) = selected(app).cloned() else {
                app.info("no build selected");
                return Some(Vec::new());
            };
            confirm_cancel_build(app, &build);
            Some(Vec::new())
        }
        KeyCode::Char('R') => {
            let Some(build) = selected(app).cloned() else {
                app.info("no build selected");
                return Some(Vec::new());
            };
            confirm_rerun_build(app, &build);
            Some(Vec::new())
        }
        KeyCode::Char('f') => {
            let text = match selected(app) {
                None => "no build selected".to_string(),
                Some(b) if b.ran_on == "local" => {
                    format!(
                        "build {} ran locally; its files are already here",
                        b.short_id
                    )
                }
                Some(b) if b.state != "succeeded" => format!(
                    "build {} is {}; only a succeeded remote build can be fetched from",
                    b.short_id, b.state
                ),
                Some(b) => format!(
                    "fetch with: vett build fetch {} --destination DIR PATH…",
                    b.short_id
                ),
            };
            app.info(text);
            Some(Vec::new())
        }
        _ => None,
    }
}

pub fn nav(app: &mut App, nav: Nav) {
    let len = ordered(app).len();
    app.builds.sel.nav(nav, len);
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = ordered(app).iter().map(|b| b.id.clone()).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.builds.sel.follow(&keys);
}

/// Remembers the highlighted build so a refetch keeps the cursor on it.
pub fn remember(app: &mut App) {
    let key = selected(app).map(|b| b.id.clone());
    app.builds.sel.remember(key.as_deref());
}

/// Follows the selection with the log tail and asks for the next chunk when due.
pub fn poll(app: &mut App) -> Vec<Effect> {
    let Some(build) = selected(app) else {
        app.builds.log = None;
        return Vec::new();
    };
    let id = build.id.clone();
    let now = app.now;
    let log = match &mut app.builds.log {
        Some(log) if log.id == id => log,
        slot => slot.insert(LogTail::new(&id)),
    };
    match log.next_read(now) {
        Some(offset) => vec![Effect::FetchBuildLog { id, offset }],
        None => Vec::new(),
    }
}

pub fn on_log(app: &mut App, id: &str, chunk: &BuildLogDto) {
    if let Some(log) = app.builds.log.as_mut().filter(|l| l.id == id) {
        log.apply(chunk);
    }
}

pub fn on_log_failed(app: &mut App, id: &str, error: String) {
    if let Some(log) = app.builds.log.as_mut().filter(|l| l.id == id) {
        log.failed(error);
    }
}

fn row<'a>(b: &'a BuildDto, app: &App) -> TableRow<'a> {
    let when = b
        .finished_at
        .as_deref()
        .or(b.started_at.as_deref())
        .unwrap_or(&b.queued_at);
    let state = state_text(b);
    let note = note(b);
    TableRow::new(
        b.id.clone(),
        [
            Cell::from(b.short_id.as_str()),
            Cell::from(state).style(fmt::state_style(&b.state)),
            Cell::from(b.project.as_deref().unwrap_or("-")),
            Cell::from(where_text(b)),
            Cell::from(b.command.as_str()),
            Cell::from(fmt::age(when, app.wall)),
            Cell::from(note).dim(),
        ],
    )
}

const HEADER: &[&str] = &["id", "state", "project", "where", "command", "age", "note"];

fn widths() -> Vec<Constraint> {
    vec![
        Constraint::Length(8),
        Constraint::Length(12),
        Constraint::Length(14),
        Constraint::Length(12),
        Constraint::Fill(2),
        Constraint::Length(5),
        Constraint::Fill(1),
    ]
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let (queue, recent) = visible_split(app);
    let (all_queue, all_recent) = split(&app.data);
    let filter = &app.builds.filter;
    let cursor = app.builds.sel.selected(queue.len() + recent.len());
    let loading = app.data.builds.is_none();
    let queue_h = u16::try_from(queue.len().clamp(1, 8)).unwrap_or(8) + 3;
    let [top, middle, bottom] = Layout::vertical([
        Constraint::Length(queue_h),
        Constraint::Fill(1),
        Constraint::Fill(1),
    ])
    .areas(area);
    let queue_len = queue.len();
    SelectableTable::new(
        format!(
            " Queue ({}){}{} ",
            crate::tabs::count_text(app, filter, queue_len, all_queue.len()),
            hosts_text(app),
            filter.suffix()
        ),
        HEADER,
        widths(),
        queue.into_iter().map(|b| row(b, app)).collect(),
    )
    .cursor(cursor.filter(|c| *c < queue_len))
    .focused((queue_len == 0 && recent.is_empty()) || cursor.is_some_and(|c| c < queue_len))
    .record(&app.hits, PaneId::Builds, 0)
    .empty(if loading {
        "loading…"
    } else if filter.is_active() {
        NO_MATCH
    } else {
        "no queued or running builds"
    })
    .render(frame, top);
    SelectableTable::new(
        format!(
            " Recent ({}){} ",
            crate::tabs::count_text(app, filter, recent.len(), all_recent.len()),
            filter.suffix()
        ),
        HEADER,
        widths(),
        recent.into_iter().map(|b| row(b, app)).collect(),
    )
    .cursor(cursor.and_then(|c| c.checked_sub(queue_len)))
    .focused(cursor.is_some_and(|c| c >= queue_len))
    .record(&app.hits, PaneId::Builds, queue_len)
    .empty(if loading {
        "loading…"
    } else if filter.is_active() {
        NO_MATCH
    } else {
        "no finished builds"
    })
    .render(frame, middle);
    draw_log(app, frame, bottom);
}

fn draw_log(app: &App, frame: &mut Frame, area: Rect) {
    let Some(log) = &app.builds.log else {
        frame.render_widget(
            Paragraph::new("select a build to see its log".dim())
                .block(Block::bordered().title(" Log ")),
            area,
        );
        return;
    };
    draw_log_tail(log, frame, area, &app.hits, LogPane::Build);
}

/// A log tail in a bordered box titled with its short id and whether it is still followed.
pub(crate) fn draw_log_tail(
    log: &LogTail,
    frame: &mut Frame,
    area: Rect,
    hits: &HitMap,
    pane: LogPane,
) {
    hits.log(area, pane);
    let short = log
        .id
        .get(log.id.len().saturating_sub(8)..)
        .unwrap_or(&log.id);
    let mut title = format!(" Log {short} ");
    if log.complete {
        title.push_str("(complete) ");
    } else if log.inflight || log.last_poll.is_some() {
        title.push_str("(following) ");
    }
    let height = usize::from(area.height.saturating_sub(2));
    let clean = fmt::sanitize(&log.text);
    let all: Vec<&str> = clean.lines().collect();
    let max_back = all.len().saturating_sub(height);
    log.max_back.set(max_back);
    let back = log.back.min(max_back);
    if back > 0 {
        let _ = write!(title, "({back} lines up) ");
    }
    let end = all.len() - back;
    let mut lines: Vec<Line> = all[end.saturating_sub(height)..end]
        .iter()
        .map(|l| Line::from(l.chars().take(LINE_MAX).collect::<String>()))
        .collect();
    if let Some(e) = &log.error {
        lines.push(Line::from(format!("cannot read the log: {e}").red()));
    } else if lines.is_empty() {
        lines.push(
            Line::from(if log.complete {
                "(empty log)"
            } else {
                "(no output yet)"
            })
            .dim(),
        );
    }
    let skip = lines.len().saturating_sub(height);
    let lines = lines.split_off(skip);
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(title)),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Modal, ViewId, update};
    use crate::msg::{Done, Loaded, Msg};
    use crate::testutil::*;
    use crossterm::event::KeyCode;

    fn on_builds() -> App {
        let mut app = app();
        update(&mut app, key('4'));
        app
    }

    #[test]
    fn queue_comes_first_running_before_queued() {
        let app = on_builds();
        let ids: Vec<&str> = ordered(&app).iter().map(|b| b.short_id.as_str()).collect();
        assert_eq!(ids, vec!["run00001", "que00002", "fin00003"]);
    }

    #[test]
    fn selection_stays_in_bounds() {
        let mut app = on_builds();
        for _ in 0..10 {
            update(&mut app, key('j'));
        }
        assert_eq!(app.builds.sel.cursor(), 2);
        update(&mut app, key('g'));
        assert_eq!(app.builds.sel.cursor(), 0);
        update(&mut app, key('G'));
        update(
            &mut app,
            Msg::Loaded(Loaded::Builds(vec![build("a", "running")])),
        );
        assert_eq!(app.builds.sel.cursor(), 0);
    }

    #[test]
    fn a_huge_line_without_newlines_keeps_its_tail() {
        let mut log = LogTail::new("b");
        log.append("start\n");
        log.append(&"é".repeat(LOG_KEEP)); // 2 bytes each, no newline
        assert!(log.text.len() <= LOG_KEEP + 1, "{}", log.text.len());
        assert!(log.text.len() >= LOG_KEEP - 1);
        assert!(log.text.ends_with('é'));
        assert!(!log.text.contains("start"));
    }

    #[test]
    fn cursor_stays_on_its_build_when_one_is_queued_above() {
        let mut app = on_builds();
        update(&mut app, key('G'));
        assert_eq!(selected(&app).unwrap().short_id, "fin00003");
        let mut list = builds();
        list.insert(0, build("new00004", "queued"));
        update(&mut app, Msg::Loaded(Loaded::Builds(list)));
        assert_eq!(selected(&app).unwrap().short_id, "fin00003");
    }

    #[test]
    fn cancel_asks_first_and_y_cancels() {
        let mut app = on_builds();
        let fx = update(&mut app, key('c'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::CancelBuild { .. })));
        let Some(Modal::Confirm { dialog, .. }) = &app.modal else {
            panic!("no confirm dialog: {:?}", app.modal);
        };
        assert!(dialog.title.contains("run00001"));
        let fx = update(&mut app, key('y'));
        assert!(fx.contains(&Effect::CancelBuild {
            id: "build-run00001".into()
        }));
        assert_eq!(app.modal, None);
        let fx = update(
            &mut app,
            Msg::Done(Done::BuildCancelled(Box::new(build("run00001", "running")))),
        );
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)));
    }

    #[test]
    fn a_build_cancelled_by_a_restart_offers_a_rerun() {
        let mut b = build("a", "cancelled");
        b.reason = Some(RESTARTED.into());
        assert_eq!(note(&b), "daemon restarted · R to run again");
        b.reason = Some("cancelled by user".into());
        assert_eq!(note(&b), "cancelled by user");
    }

    #[test]
    fn rerun_asks_first_and_y_queues_it_again() {
        // `r` stays the global refresh.
        let mut refresh = on_builds();
        let fx = update(&mut refresh, key('r'));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)), "{fx:?}");
        assert_eq!(refresh.modal, None);

        let mut app = on_builds();
        let fx = update(&mut app, key('R'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::RerunBuild { .. })));
        let Some(Modal::Confirm { dialog, .. }) = &app.modal else {
            panic!("no confirm dialog: {:?}", app.modal);
        };
        assert!(dialog.title.contains("run00001"));
        let fx = update(&mut app, key('y'));
        assert!(fx.contains(&Effect::RerunBuild {
            id: "build-run00001".into()
        }));
        let fx = update(
            &mut app,
            Msg::Done(Done::BuildQueued(Box::new(build("new00009", "queued")))),
        );
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)));
    }

    #[test]
    fn cancel_n_or_esc_does_nothing() {
        for k in [key('n'), code(KeyCode::Esc)] {
            let mut app = on_builds();
            update(&mut app, key('c'));
            let fx = update(&mut app, k);
            assert!(!fx.iter().any(|e| matches!(e, Effect::CancelBuild { .. })));
            assert_eq!(app.modal, None);
            assert_eq!(app.view, ViewId::Builds);
        }
    }

    #[test]
    fn other_keys_keep_the_dialog_open() {
        let mut app = on_builds();
        update(&mut app, key('c'));
        update(&mut app, key('j'));
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        assert_eq!(app.builds.sel.cursor(), 0);
    }

    #[test]
    fn finished_builds_are_not_cancelled() {
        let mut app = on_builds();
        update(&mut app, key('G'));
        update(&mut app, key('c'));
        assert_eq!(app.modal, None);
        assert!(app.status.unwrap().text.contains("already"));
    }

    #[test]
    fn log_is_polled_by_offset_while_selected() {
        let mut app = app();
        let fx = update(&mut app, key('4'));
        assert!(fx.contains(&Effect::FetchBuildLog {
            id: "build-run00001".into(),
            offset: 0
        }));
        // In flight: nothing more.
        assert_eq!(tick(&mut app, Duration::from_secs(5)), vec![]);
        let fx = update(
            &mut app,
            Msg::BuildLog {
                id: "build-run00001".into(),
                chunk: log_chunk(0, "hello\n", false),
            },
        );
        assert!(fx.contains(&Effect::FetchBuildLog {
            id: "build-run00001".into(),
            offset: 6
        }));
        update(
            &mut app,
            Msg::BuildLog {
                id: "build-run00001".into(),
                chunk: log_chunk(6, "", false),
            },
        );
        // Caught up: wait for the poll interval.
        assert_eq!(update(&mut app, key('?')), vec![]);
        update(&mut app, code(KeyCode::Esc));
        let fx = tick(&mut app, LOG_POLL);
        assert!(fx.contains(&Effect::FetchBuildLog {
            id: "build-run00001".into(),
            offset: 6
        }));
        update(
            &mut app,
            Msg::BuildLog {
                id: "build-run00001".into(),
                chunk: log_chunk(6, "", true),
            },
        );
        assert!(app.builds.log.as_ref().unwrap().complete);
        assert!(
            tick(&mut app, LOG_POLL * 3)
                .iter()
                .all(|e| !matches!(e, Effect::FetchBuildLog { .. }))
        );
        // Moving the cursor follows another build from offset 0.
        let fx = update(&mut app, key('j'));
        assert!(fx.contains(&Effect::FetchBuildLog {
            id: "build-que00002".into(),
            offset: 0
        }));
    }

    #[test]
    fn renders_queue_recent_and_log() {
        let mut app = on_builds();
        update(
            &mut app,
            Msg::BuildLog {
                id: "build-run00001".into(),
                chunk: log_chunk(0, "compiling foo\n\u{1b}[32mok\u{1b}[0m\n", false),
            },
        );
        let screen = render(&app, 110, 30);
        assert!(screen.contains("Queue (2)"), "{screen}");
        assert!(screen.contains("Recent (1)"));
        assert!(screen.contains("run00001"));
        assert!(screen.contains("failed (2)"));
        assert!(screen.contains("cargo test"));
        assert!(screen.contains("compiling foo"));
        assert!(screen.contains("Log run00001"));
        assert!(!screen.contains("[32m"));
    }

    #[test]
    fn renders_the_cancel_dialog() {
        let mut app = on_builds();
        update(&mut app, key('c'));
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Cancel build run00001?"), "{screen}");
        assert!(screen.contains("confirm"));
    }

    fn remote_build(short: &str, state: &str, host: &str, fell_back: bool) -> BuildDto {
        let mut b = build(short, state);
        b.target = format!("remote:{host}");
        if fell_back {
            b.ran_on = "local".into();
            b.fallback = Some(format!("could not start on `{host}`; ran locally instead"));
        } else {
            b.ran_on = b.target.clone();
        }
        b
    }

    #[test]
    fn where_column_and_note_show_targets_and_fallbacks() {
        assert_eq!(where_text(&build("a", "running")), "local");
        assert_eq!(
            where_text(&remote_build("b", "running", "buildbox", false)),
            "buildbox"
        );
        let fell = remote_build("c", "succeeded", "flaky", true);
        assert_eq!(where_text(&fell), "flaky→local");
        assert!(note(&fell).contains("ran locally"));
    }

    #[test]
    fn the_queue_title_shows_each_hosts_load() {
        let mut app = on_builds();
        let mut status = status();
        status.remotes = vec![
            vett_api::RemoteStatusDto {
                name: "buildbox".into(),
                running: 1,
                queued: 3,
                max_concurrent: 2,
            },
            vett_api::RemoteStatusDto {
                name: "spare".into(),
                running: 0,
                queued: 0,
                max_concurrent: 1,
            },
        ];
        app.data.status = Some(status);
        assert_eq!(hosts_text(&app), " · buildbox 1/2 +3 · spare 0/1");
    }

    #[test]
    fn fetch_explains_itself_or_refuses() {
        let cases = [
            (build("loc00001", "succeeded"), "ran locally"),
            (
                remote_build("run00002", "running", "buildbox", false),
                "is running",
            ),
            (
                remote_build("fel00003", "succeeded", "flaky", true),
                "ran locally",
            ),
            (
                remote_build("rem00004", "succeeded", "buildbox", false),
                "vett build fetch rem00004 --destination",
            ),
        ];
        for (b, expected) in cases {
            let mut app = on_builds();
            update(&mut app, Msg::Loaded(Loaded::Builds(vec![b])));
            let fx = update(&mut app, key('f'));
            assert!(fx.is_empty(), "{fx:?}");
            let text = app.status.unwrap().text;
            assert!(text.contains(expected), "{text}");
        }
    }

    #[test]
    fn the_filter_matches_the_host() {
        let mut app = on_builds();
        let mut list = builds();
        list.push(remote_build("rem00009", "succeeded", "buildbox", false));
        update(&mut app, Msg::Loaded(Loaded::Builds(list)));
        app.builds.filter.open();
        for c in "buildbox".chars() {
            app.builds
                .filter
                .key(crossterm::event::KeyEvent::from(KeyCode::Char(c)));
        }
        let ids: Vec<&str> = ordered(&app).iter().map(|b| b.short_id.as_str()).collect();
        assert_eq!(ids, vec!["rem00009"]);
    }

    #[test]
    fn enter_opens_build_inspect_popup_and_actions() {
        let mut app = on_builds();
        update(&mut app, code(KeyCode::Enter));
        let screen = render(&app, 110, 30);
        assert!(screen.contains("Build run00001 (running)"), "{screen}");
        assert!(screen.contains("cancel build"), "{screen}");
        assert!(screen.contains("run again"), "{screen}");
        assert!(screen.contains("terminal"), "{screen}");
        update(&mut app, key('c'));
        let screen = render(&app, 110, 30);
        assert!(screen.contains("Cancel build run00001?"), "{screen}");
        update(&mut app, code(KeyCode::Esc));

        update(&mut app, key('j'));
        update(&mut app, key('j'));
        update(&mut app, code(KeyCode::Enter));
        let screen = render(&app, 110, 30);
        assert!(screen.contains("Build fin00003 (failed (2))"), "{screen}");
        update(&mut app, key('R'));
        assert!(render(&app, 110, 30).contains("Run build fin00003 again?"));
        update(&mut app, code(KeyCode::Esc));

        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('t'));
        assert_eq!(
            fx,
            vec![Effect::OpenShell {
                path: "/src/trd".into(),
                project: "vett".into(),
            }]
        );
    }
}
