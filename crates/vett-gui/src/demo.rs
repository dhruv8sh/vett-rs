//! `VETT_GUI_DEMO=1`: a scripted tour of every view and panel, for screen recordings. It only
//! looks: it moves selections, types filters, opens dialogs and cancels them with `esc`, and
//! never presses a key that submits, posts, deletes or confirms anything.

use crossterm::event::KeyCode;
use vett_tui::app::ViewId;
use vett_tui::views::reviews::{Pane, visible_runs};

use crate::app::App;

/// One step: seconds on screen, and the move made at its start.
type Step = (f64, fn(&mut App));

/// The tour: how long each step stays on screen (seconds), and what it does first.
#[allow(clippy::semicolon_if_nothing_returned)] // one-line moves
const STEPS: &[Step] = &[
    (3.5, |a| a.demo_view(ViewId::Dashboard)),
    (2.5, |a| a.demo_nav(true)),
    (1.0, |a| a.demo_nav(false)),
    (3.0, |a| {
        a.demo_view(ViewId::Reviews);
        a.engine.app.reviews.focus = Pane::Runs;
    }),
    (4.5, |a| {
        let runs = visible_runs(&a.engine.app);
        let n = runs.len();
        if let Some(i) = runs
            .iter()
            .position(|r| r.draft.as_ref().is_some_and(|d| !d.comments.is_empty()))
        {
            a.engine.app.reviews.runs.set_cursor(i, n);
        }
    }),
    (3.0, |a| {
        a.demo_query("runs", "verdict:request_changes sort:cost")
    }),
    (1.0, |a| a.demo_query("runs", "")),
    (2.5, |a| {
        a.engine.app.reviews.focus = Pane::Requests;
        let n = vett_tui::views::reviews::visible_requests(&a.engine.app).len();
        a.engine.app.reviews.requests.set_cursor(0, n);
    }),
    (4.0, |a| a.engine.press('s')), // the review start dialog: looked at, then cancelled
    (1.0, |a| a.engine.press_code(KeyCode::Esc)),
    (3.5, |a| a.demo_view(ViewId::Prs)),
    (3.0, |a| a.demo_query("prs", "repo:vett-rs sort:updated")),
    (1.0, |a| a.demo_query("prs", "")),
    (3.0, |a| a.demo_view(ViewId::Builds)),
    (3.0, |a| a.demo_view(ViewId::Tasks)),
    (3.0, |a| a.demo_query("tasks", "priority:high sort:updated")),
    (2.0, |a| {
        a.demo_query("tasks", "");
        let n = vett_tui::views::tasks::visible(&a.engine.app).len();
        a.engine
            .app
            .tasks
            .sel
            .set_cursor(2.min(n.saturating_sub(1)), n);
    }),
    (4.0, |a| a.engine.press('n')), // the new task form: cancelled
    (1.0, |a| a.engine.press_code(KeyCode::Esc)),
    (5.0, |a| a.engine.press('l')), // the launch form: cancelled
    (1.0, |a| a.engine.press_code(KeyCode::Esc)),
    (3.5, |a| a.demo_view(ViewId::Milestones)),
    (3.5, |a| a.demo_view(ViewId::Worktrees)),
    (3.0, |a| a.demo_query("worktrees", "is:dirty")),
    (1.0, |a| a.demo_query("worktrees", "")),
    (3.0, |a| a.demo_view(ViewId::Settings)),
    (2.5, |a| {
        vett_tui::views::settings::select_section(&mut a.engine.app, 1)
    }),
    (2.5, |a| {
        vett_tui::views::settings::select_section(&mut a.engine.app, 3)
    }),
    (3.0, |a| a.demo_terminal()),
    (4.0, |a| a.demo_type("ls --color=auto\r")),
    (3.0, |a| a.demo_view(ViewId::Dashboard)),
    (3.0, |a| a.demo_palette(true)),
    (1.0, |a| a.demo_palette(false)),
    (3.5, |a| a.engine.press('?')),
    (1.0, |a| a.engine.press_code(KeyCode::Esc)),
    (3.0, |a| a.demo_classic(true)),
    (2.0, |a| a.demo_classic(false)),
    (2.0, |_| {}),
];

/// Where the tour is.
#[derive(Debug, Default)]
pub struct Demo {
    step: usize,
    next_at: f64,
    started: bool,
}

impl Demo {
    pub fn from_env() -> Option<Self> {
        (std::env::var_os("VETT_GUI_DEMO").is_some_and(|v| v == "1")).then(Self::default)
    }
}

/// Runs the steps that are due at `now`; true when the tour is over.
pub fn tick(app: &mut App, demo: &mut Demo, now: f64) -> bool {
    if !demo.started {
        // Data first: wait until the daemon has answered.
        if app.engine.app.data.tasks.is_none() || app.engine.app.data.reviews.is_none() {
            return false;
        }
        demo.started = true;
        demo.next_at = now + 1.5;
        return false;
    }
    while now >= demo.next_at {
        let Some((secs, step)) = STEPS.get(demo.step) else {
            return true;
        };
        step(app);
        demo.step += 1;
        demo.next_at = now + secs;
    }
    false
}
