//! Saved bug bundles (`!`): the "Bug report saved" dialog and Settings › Bug reports.
//!
//! The directory is read only on explicit actions ([`refresh`], selecting a row, a dialog
//! key), never while drawing; clipboard / open run as [`Effect`]s.

mod draw;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent};
use vett_client::trace::{
    CaptureSummary, LoadedCapture, delete_capture, human_size, list_captures, load_capture,
    model_prompt,
};

use crate::app::{App, Modal, ViewId, nav_of};
use crate::effect::Effect;
use crate::views::settings::{Pane, SECTIONS};
use crate::widgets::{ConfirmDialog, Filter, ListSelection};

pub use draw::draw;

/// Steps the saved dialog lists.
const DIALOG_STEPS: usize = 6;
/// Lines a page key scrolls the preview by.
const PAGE: usize = 10;
/// Most preview bytes kept in memory (the file and the copy keys use the whole bundle).
const PREVIEW_MAX: usize = 2 * 1024 * 1024;

/// Cached state of Settings › Bug reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturesState {
    /// Bundles, newest first, as of the last [`refresh`].
    pub list: Vec<CaptureSummary>,
    /// Whether `list` was read at least once (the dashboard loads it lazily).
    pub loaded: bool,
    /// The bundle `preview` belongs to.
    pub preview_for: Option<PathBuf>,
    pub preview: Option<Result<LoadedCapture, String>>,
    /// Full-page preview.
    pub full: bool,
    /// First visible preview line.
    pub scroll: usize,
}

/// Whether Settings is showing the Bug reports section.
#[must_use]
pub fn is_section(app: &App) -> bool {
    !app.settings.filter.is_active()
        && SECTIONS
            .get(app.settings.section)
            .is_some_and(|(k, _)| *k == "bugreports")
}

pub fn list_len(app: &App) -> usize {
    app.settings.captures.list.len()
}

/// The highlighted bundle.
#[must_use]
pub fn selected(app: &App) -> Option<&CaptureSummary> {
    let list = &app.settings.captures.list;
    app.settings.sel.selected(list.len()).map(|i| &list[i])
}

/// Re-reads the directory and the selected bundle.
pub fn refresh(app: &mut App) {
    let dir = crate::capture::captures_dir_or_default(app);
    app.settings.captures.list = list_captures(&dir);
    app.settings.captures.loaded = true;
    app.settings.captures.preview_for = None;
    sync_preview(app);
}

/// Loads the preview of the highlighted bundle when it changed.
pub fn sync_preview(app: &mut App) {
    let path = selected(app).map(|s| s.path.clone());
    let st = &mut app.settings.captures;
    if st.preview_for == path {
        return;
    }
    st.scroll = 0;
    st.preview = path.as_deref().map(|p| {
        load_capture(p).map(|mut l| {
            if l.json.len() > PREVIEW_MAX {
                let mut end = PREVIEW_MAX;
                while !l.json.is_char_boundary(end) {
                    end -= 1;
                }
                l.json.truncate(end);
                l.json
                    .push_str("\n… (preview truncated; copy/open for the whole file)");
            }
            l
        })
    });
    st.preview_for = path;
}

/// Entered the section (or the Settings tab while on it).
pub fn on_enter(app: &mut App) {
    if is_section(app) {
        app.settings.captures.full = false;
        refresh(app);
    }
}

/// Navigation inside the section: scroll the full preview, else move the selection.
pub fn nav(app: &mut App, nav: crate::widgets::Nav) {
    use crate::widgets::Nav;
    if app.settings.captures.full {
        match nav {
            Nav::Up => scroll(app, true, 1),
            Nav::Down => scroll(app, false, 1),
            Nav::PageUp => scroll(app, true, PAGE),
            Nav::PageDown => scroll(app, false, PAGE),
            Nav::Top => app.settings.captures.scroll = 0,
            Nav::Bottom => scroll(app, false, usize::MAX),
        }
        return;
    }
    let len = list_len(app);
    app.settings.sel.nav(nav, len);
    sync_preview(app);
}

fn preview_lines(app: &App) -> usize {
    match &app.settings.captures.preview {
        Some(Ok(l)) => l.json.lines().count() + draw::summary_lines(l).len(),
        _ => 0,
    }
}

fn scroll(app: &mut App, up: bool, by: usize) {
    let max = preview_lines(app).saturating_sub(1);
    let s = &mut app.settings.captures.scroll;
    *s = if up {
        s.saturating_sub(by)
    } else {
        s.saturating_add(by).min(max)
    };
}

/// Keys of Settings › Bug reports (list focused). `None` leaves the key to the caller.
pub fn on_settings_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let fx = match key.code {
        KeyCode::Enter => {
            open_selected(app);
            Vec::new()
        }
        KeyCode::Char('x') => {
            match selected(app).map(|s| s.path.clone()) {
                Some(path) => ask_delete(app, &path),
                None => app.info("no bug report selected"),
            }
            Vec::new()
        }
        KeyCode::Char('v') => {
            app.settings.captures.full = !app.settings.captures.full;
            Vec::new()
        }
        KeyCode::Esc if app.settings.captures.full => {
            app.settings.captures.full = false;
            Vec::new()
        }
        KeyCode::PageUp => {
            scroll(app, true, PAGE);
            Vec::new()
        }
        KeyCode::PageDown => {
            scroll(app, false, PAGE);
            Vec::new()
        }
        KeyCode::Char('K') => {
            scroll(app, true, 1);
            Vec::new()
        }
        KeyCode::Char('J') => {
            scroll(app, false, 1);
            Vec::new()
        }
        KeyCode::Char(c @ ('c' | 'y' | 'm' | 'o' | 'r')) => {
            let Some(path) = selected(app).map(|s| s.path.clone()) else {
                app.info("no bug report selected");
                return Some(Vec::new());
            };
            perform(app, c, &path)
        }
        _ => return None,
    };
    Some(fx)
}

fn open_selected(app: &mut App) {
    match selected(app).cloned() {
        Some(s) => {
            let steps = load_capture(&s.path).map(|l| l.steps).unwrap_or_default();
            app.modal = Some(Modal::CaptureSaved(
                SavedDialog::new(
                    "Bug report",
                    &s.path,
                    s.note.as_deref(),
                    s.events,
                    s.size_bytes,
                )
                .with_steps(&steps),
            ));
        }
        None => app.info("no bug report selected"),
    }
}

/// Performs copy/open key `c` (`c y m o r`) on the bundle at `path`.
pub fn perform(app: &mut App, c: char, path: &Path) -> Vec<Effect> {
    let copy = |text: String, what: &str| {
        vec![Effect::ClipboardCopy {
            text,
            what: what.into(),
        }]
    };
    match c {
        'c' => copy(path.display().to_string(), "bug report path"),
        'o' | 'r' => vec![Effect::OpenPath {
            path: path.display().to_string(),
            reveal: c == 'r',
        }],
        _ => match load_capture(path) {
            Ok(l) if c == 'y' => copy(l.json, "bug report JSON"),
            Ok(l) => copy(
                model_prompt(l.summary.note.as_deref(), path, &l.json),
                "bug report prompt for a model",
            ),
            Err(e) => {
                app.error(e);
                Vec::new()
            }
        },
    }
}

/// Asks whether to delete the bundle at `path`.
pub fn ask_delete(app: &mut App, path: &Path) {
    app.modal = Some(Modal::CaptureSaved(SavedDialog::confirm_delete(path)));
}

/// Reads the directory once, when nothing has yet (the dashboard's bug report card).
pub fn ensure_loaded(app: &mut App) {
    if !app.settings.captures.loaded {
        refresh(app);
    }
}

/// Jumps to Settings › Bug reports with the bundle at `path` highlighted.
pub fn open_browser_at(app: &mut App, path: &Path) -> Vec<Effect> {
    let fx = open_browser(app);
    let list = &app.settings.captures.list;
    if let Some(i) = list.iter().position(|s| s.path == path) {
        let len = list.len();
        app.settings.sel.set_cursor(i, len);
        sync_preview(app);
    }
    fx
}

/// Jumps to Settings › Bug reports.
pub fn open_browser(app: &mut App) -> Vec<Effect> {
    app.select_builtin_view(ViewId::Settings);
    if let Some(i) = SECTIONS.iter().position(|(k, _)| *k == "bugreports") {
        app.settings.section = i;
    }
    app.settings.focus = Pane::Rows;
    app.settings.sel = ListSelection::default();
    app.settings.filter = Filter::default();
    app.settings.captures.full = false;
    refresh(app);
    crate::views::settings::on_show(app)
}

/// A bundle was just saved at `path`: copy the path, open the dialog.
pub fn on_saved(app: &mut App, path: &Path) -> Vec<Effect> {
    app.last_capture = Some(path.to_path_buf());
    let loaded = load_capture(path).ok();
    let (note, events, size) = loaded.as_ref().map_or((None, 0, 0), |l| {
        (
            l.summary.note.as_deref(),
            l.summary.events,
            l.summary.size_bytes,
        )
    });
    app.modal = Some(Modal::CaptureSaved(
        SavedDialog::new("Bug report saved", path, note, events, size)
            .with_steps(loaded.as_ref().map_or(&[], |l| l.steps.as_slice())),
    ));
    if is_section(app) || app.settings.captures.loaded {
        refresh(app);
    }
    vec![Effect::ClipboardCopy {
        text: path.display().to_string(),
        what: "capture path".into(),
    }]
}

/// The "Bug report saved" dialog (also the actions of one bundle opened from the list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDialog {
    pub path: PathBuf,
    pub deleting: bool,
    /// The note and event-count lines (for GUIs that draw the path themselves).
    pub info: Vec<String>,
    pub dialog: ConfirmDialog,
}

impl SavedDialog {
    #[must_use]
    pub fn new(title: &str, path: &Path, note: Option<&str>, events: usize, size: u64) -> Self {
        let lines = vec![
            "Path (also copied to the clipboard when saved):".to_string(),
            path.display().to_string(),
            String::new(),
            format!("Note: {}", note.unwrap_or("-")),
            format!("Events: {events} · {}", human_size(size)),
            String::new(),
            "c copy path · y copy JSON · m copy a prompt for a model".to_string(),
            "o open · r reveal in the file manager · b browse all bug reports".to_string(),
        ];
        let dialog = ConfirmDialog::new(title, lines.clone())
            .with_key('c', "path")
            .with_alt('y', "JSON")
            .with_extra('m', "for model")
            .with_extra('o', "open")
            .with_extra('r', "reveal")
            .with_extra('b', "browse")
            .with_esc("close");
        let info = lines[3..5].to_vec();
        Self {
            path: path.to_path_buf(),
            deleting: false,
            info,
            dialog,
        }
    }

    /// Adds the first reproduction `steps` under the event count.
    #[must_use]
    pub fn with_steps(mut self, steps: &[String]) -> Self {
        if steps.is_empty() {
            return self;
        }
        let mut extra = vec![format!("Steps to reproduce ({}):", steps.len())];
        extra.extend(
            steps
                .iter()
                .take(DIALOG_STEPS)
                .enumerate()
                .map(|(i, s)| format!("  {}. {s}", i + 1)),
        );
        if steps.len() > DIALOG_STEPS {
            extra.push(format!(
                "  … {} more (browse: Z)",
                steps.len() - DIALOG_STEPS
            ));
        }
        // After the note and event lines (index 5 is the blank line before the key hints).
        let at = 5.min(self.dialog.lines.len());
        for (i, l) in extra.iter().enumerate() {
            self.dialog.lines.insert(at + i, l.clone());
        }
        self.info.extend(extra);
        self
    }

    /// Asks whether to delete the bundle.
    #[must_use]
    pub fn confirm_delete(path: &Path) -> Self {
        let dialog = ConfirmDialog::new(
            "Delete bug report?",
            vec![path.display().to_string(), "The file is removed.".into()],
        )
        .with_esc("keep");
        Self {
            path: path.to_path_buf(),
            deleting: true,
            info: Vec::new(),
            dialog,
        }
    }
}

/// Keys of the dialog.
pub fn saved_key(app: &mut App, mut d: SavedDialog, key: KeyEvent) -> Vec<Effect> {
    if d.deleting {
        match key.code {
            KeyCode::Char('y' | 'Y') => {
                match delete_capture(&d.path) {
                    Ok(()) => app.info(format!("deleted {}", d.path.display())),
                    Err(e) => app.error(format!("cannot delete {}: {e}", d.path.display())),
                }
                refresh(app);
            }
            KeyCode::Char('n') | KeyCode::Esc => {}
            _ => app.modal = Some(Modal::CaptureSaved(d)),
        }
        return Vec::new();
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('n' | 'q') => Vec::new(),
        KeyCode::Char('b') => open_browser(app),
        KeyCode::Char(c @ ('c' | 'y' | 'm' | 'o' | 'r')) => {
            let fx = perform(app, c, &d.path);
            app.modal = Some(Modal::CaptureSaved(d));
            fx
        }
        _ => {
            if let Some(nav) = nav_of(key) {
                d.dialog.scroll.nav(nav);
            }
            app.modal = Some(Modal::CaptureSaved(d));
            Vec::new()
        }
    }
}
