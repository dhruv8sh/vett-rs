//! One session, with `vt100` keeping its screen: a shell on a pseudo-terminal of the window,
//! or an agent in the daemon, which goes on without the window.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Modifiers};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use vett_launch::Embedded;
use vett_session::{Attachment, Control, replies};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

use super::keys;
use super::screen::Prepared;
use crate::theme;

const SCROLLBACK: usize = 5000;
/// A shell that fails sooner than this never got to its prompt.
const BROKEN_SHELL: Duration = Duration::from_secs(2);

/// What the program asked of its terminal, collected while its output is parsed.
#[derive(Debug, Default)]
pub struct Requests {
    pub bell: bool,
    /// The window title it set (`ESC ] 0 ;`), if any.
    pub title: Option<String>,
    /// Text it asked to copy to the clipboard (OSC 52).
    pub copy: Option<String>,
}

impl vt100::Callbacks for Requests {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }

    fn visual_bell(&mut self, _: &mut vt100::Screen) {
        self.bell = true;
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let t = String::from_utf8_lossy(title).trim().to_owned();
        self.title = (!t.is_empty()).then_some(t);
    }

    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        use base64::Engine as _;
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
            self.copy = Some(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
}

type Parser = vt100::Parser<Requests>;
type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

/// A cell: (row, column).
pub type Pos = (u16, u16);

/// Where its program runs.
enum Runs {
    Here {
        master: Box<dyn MasterPty + Send>,
        child: Option<Box<dyn portable_pty::Child + Send + Sync>>,
    },
    InDaemon {
        id: String,
        control: Control,
        /// How it ended, once it did.
        status: Arc<Mutex<Option<i32>>>,
        /// The daemon was told the size of this window: it was shown.
        shown: bool,
    },
}

pub struct Session {
    pub of: Embedded,
    /// The title its program set.
    title: Option<String>,
    parser: Arc<Mutex<Parser>>,
    writer: Writer,
    runs: Runs,
    /// All its output was read.
    ended: Arc<AtomicBool>,
    /// Output arrived: the screen must be prepared again.
    changed: Arc<AtomicBool>,
    size: (u16, u16),
    /// The selection's fixed and its moving end.
    selection: Option<(Pos, Pos)>,
    /// Output arrived since it was last looked at.
    pub activity: bool,
    pub bell: bool,
    /// The screen as last prepared, and the text colour then.
    cache: Option<(Prepared, Color32)>,
    prepares: u64,
    started: Instant,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

fn pty_size((rows, cols): (u16, u16)) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Feeds the program's output to its screen and answers its questions, until it ends.
struct Reader {
    from: Box<dyn Read + Send>,
    parser: Arc<Mutex<Parser>>,
    answers: Writer,
    changed: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    wake: egui::Context,
}

impl Reader {
    fn run(mut self) {
        let mut buf = [0u8; 8192];
        let mut pending = Vec::new();
        while let Ok(n) = self.from.read(&mut buf) {
            if n == 0 {
                break;
            }
            let cursor = {
                let mut p = lock(&self.parser);
                let (back, before) = (p.screen().scrollback(), p.screen().scrollback_len());
                p.process(&buf[..n]);
                if back > 0 {
                    // What is being read stays in view.
                    let added = p.screen().scrollback_len().saturating_sub(before);
                    p.screen_mut().set_scrollback(back + added);
                }
                p.screen().cursor_position()
            };
            let rgb = |c: Color32| [c.r(), c.g(), c.b()];
            let colors = (rgb(theme::text()), rgb(theme::bg0()));
            let answer = replies(&mut pending, &buf[..n], cursor, colors);
            if !answer.is_empty() {
                write(&self.answers, &answer);
            }
            self.changed.store(true, Ordering::Relaxed);
            self.wake.request_repaint();
        }
        self.ended.store(true, Ordering::Relaxed);
        self.changed.store(true, Ordering::Relaxed);
        self.wake.request_repaint();
    }
}

/// A program that ended takes nothing any more: that is no error.
fn write(to: &Writer, bytes: &[u8]) {
    let mut w = lock(to);
    let _ = w.write_all(bytes).and_then(|()| w.flush());
}

impl Session {
    pub fn spawn(of: Embedded, size: (u16, u16), wake: egui::Context) -> Result<Self, String> {
        let (program, args) = of.argv.split_first().ok_or("the command is empty")?;
        if !of.cwd.is_dir() {
            return Err(format!("{} does not exist", of.cwd.display()));
        }
        let pair = native_pty_system()
            .openpty(pty_size(size))
            .map_err(|e| e.to_string())?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(&of.cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "vett");
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        // Else reading would not end with the program.
        drop(pair.slave);
        let from = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let runs = Runs::Here {
            master: pair.master,
            child: Some(child),
        };
        Self::follow(of, size, (from, writer), runs, wake)
    }

    /// An agent in the daemon.
    pub fn attached(a: Attachment, wake: egui::Context) -> Result<Self, String> {
        let of = Embedded {
            title: a.session.title,
            cwd: a.session.cwd,
            argv: Vec::new(),
            shell: false,
        };
        let ends = (
            Box::new(a.output) as Box<dyn Read + Send>,
            Box::new(a.control.clone()) as Box<dyn Write + Send>,
        );
        let runs = Runs::InDaemon {
            id: a.session.id,
            control: a.control,
            status: a.status,
            shown: false,
        };
        Self::follow(of, a.session.size, ends, runs, wake)
    }

    fn follow(
        of: Embedded,
        size: (u16, u16),
        (from, writer): (Box<dyn Read + Send>, Box<dyn Write + Send>),
        runs: Runs,
        wake: egui::Context,
    ) -> Result<Self, String> {
        let writer = Arc::new(Mutex::new(writer));
        let (rows, cols) = (nz(size.0), nz(size.1));
        let parser = Parser::new_with_callbacks(rows, cols, SCROLLBACK, Requests::default());
        let parser = Arc::new(Mutex::new(parser));
        let (changed, ended) = <(Arc<AtomicBool>, Arc<AtomicBool>)>::default();
        let reader = Reader {
            from,
            parser: parser.clone(),
            answers: writer.clone(),
            changed: changed.clone(),
            ended: ended.clone(),
            wake,
        };
        std::thread::Builder::new()
            .name("vett-gui-pty".into())
            .spawn(move || reader.run())
            .map_err(|e| e.to_string())?;
        Ok(Self {
            of,
            title: None,
            parser,
            writer,
            runs,
            ended,
            changed,
            size,
            selection: None,
            activity: false,
            bell: false,
            cache: None,
            prepares: 0,
            started: Instant::now(),
        })
    }

    /// Its id in the daemon.
    pub fn agent(&self) -> Option<&str> {
        match &self.runs {
            Runs::InDaemon { id, .. } => Some(id),
            Runs::Here { .. } => None,
        }
    }

    /// An agent that ended without ever being shown here: some other terminal showed it.
    pub fn passed_by(&self) -> bool {
        matches!(self.runs, Runs::InDaemon { shown: false, .. }) && self.exited()
    }

    /// What to say of its end.
    pub fn end(&self) -> String {
        match &self.runs {
            Runs::InDaemon { status, .. } => match *lock(status) {
                None => "ended with the daemon".into(),
                Some(0) => "ended".into(),
                Some(code) => format!("ended ({code})"),
            },
            Runs::Here { .. } => "ended".into(),
        }
    }

    /// A shell is called what it calls itself; an agent by its task.
    pub fn label(&self) -> &str {
        match &self.title {
            Some(t) if self.of.shell => t,
            _ => &self.of.title,
        }
    }

    pub fn tooltip(&self) -> String {
        let cwd = self.of.cwd.display();
        match &self.title {
            Some(t) => format!("{t}\n{cwd}"),
            None => cwd.to_string(),
        }
    }

    pub fn exited(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    /// A shell the person left. One that failed at once has something to say.
    pub fn left(&mut self) -> bool {
        let ended = self.of.shell && self.exited();
        let Runs::Here { child, .. } = &mut self.runs else {
            return false;
        };
        let status = child.as_mut().and_then(|c| c.try_wait().ok().flatten());
        ended && status.is_some_and(|s| s.success() || self.started.elapsed() > BROKEN_SHELL)
    }

    /// Closing it would stop something: an agent, or a command of the shell.
    pub fn busy(&self) -> bool {
        let Runs::Here { child, master } = &self.runs else {
            return !self.exited();
        };
        let shell = child.as_ref().and_then(|c| c.process_id());
        let front = master.process_group_leader();
        let at_prompt = front.and_then(|p| u32::try_from(p).ok()) == shell;
        !self.exited() && (!self.of.shell || !at_prompt)
    }

    pub fn resize(&mut self, size: (u16, u16)) {
        let new = self.size != size;
        self.size = size;
        match &mut self.runs {
            Runs::Here { master, .. } if new => {
                let _ = master.resize(pty_size(size));
            }
            Runs::InDaemon { control, shown, .. } if new || !*shown => {
                *shown = true;
                let _ = control.resize(size);
            }
            _ => {}
        }
        if !new {
            return;
        }
        let mut p = lock(&self.parser);
        p.screen_mut().set_size(nz(size.0), nz(size.1));
        drop(p);
        self.redraw();
        self.selection = None;
    }

    fn redraw(&mut self) {
        self.cache = None;
    }

    /// Sends what was typed: back at the newest output, with nothing selected.
    pub fn write(&mut self, bytes: &[u8]) {
        self.selection = None;
        self.scroll_to(0);
        write(&self.writer, bytes);
    }

    pub fn paste(&mut self, text: &str) {
        let text = text.replace('\n', "\r");
        if lock(&self.parser).screen().bracketed_paste() {
            // Pasted text cannot end the paste and be read as typed.
            let text = text.replace("\x1b[201~", "");
            self.write(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        } else {
            self.write(text.as_bytes());
        }
    }

    pub fn key(&mut self, key: Key, m: Modifiers) {
        let app_cursor = lock(&self.parser).screen().application_cursor();
        if let Some(bytes) = keys::bytes(key, m, app_cursor) {
            self.write(&bytes);
        }
    }

    pub fn select(&mut self, from: Pos, to: Pos) {
        self.selection = Some((from, to));
    }

    pub fn select_to(&mut self, to: Pos) {
        if let Some((_, end)) = &mut self.selection {
            *end = to;
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// The selection in reading order, both cells included.
    fn selected(&self) -> Option<(Pos, Pos)> {
        let (a, b) = self.selection.filter(|(a, b)| a != b)?;
        Some((a.min(b), a.max(b)))
    }

    /// The selection as bars: row, first column, columns.
    pub fn selected_cells(&self) -> Vec<(u16, u16, u16)> {
        let Some(((r0, c0), (r1, c1))) = self.selected() else {
            return Vec::new();
        };
        let bar = |r| {
            let from = if r == r0 { c0 } else { 0 };
            let to = if r == r1 { c1 + 1 } else { self.size.1 };
            (r, from, to.saturating_sub(from))
        };
        (r0..=r1).map(bar).collect()
    }

    pub fn selected_text(&self) -> Option<String> {
        let ((r0, c0), (r1, c1)) = self.selected()?;
        let p = lock(&self.parser);
        Some(p.screen().contents_between(r0, c0, r1, c1 + 1))
    }

    /// Lines scrolled back from the newest.
    pub fn scrolled(&self) -> usize {
        lock(&self.parser).screen().scrollback()
    }

    fn scroll_to(&mut self, lines: usize) {
        if self.scrolled() != lines {
            lock(&self.parser).screen_mut().set_scrollback(lines);
            self.selection = None;
            self.redraw();
        }
    }

    /// The wheel turned `lines` up over the cell `at`: for the program if it wants the mouse
    /// or has the whole screen, else through the lines above.
    pub fn wheel(&mut self, lines: isize, at: Pos) {
        let (mouse, sgr, whole, app_cursor) = {
            let p = lock(&self.parser);
            let s = p.screen();
            (
                s.mouse_protocol_mode() != MouseProtocolMode::None,
                s.mouse_protocol_encoding() == MouseProtocolEncoding::Sgr,
                s.alternate_screen(),
                s.application_cursor(),
            )
        };
        let up = lines > 0;
        let one = if mouse && sgr {
            let button = if up { 64 } else { 65 };
            format!("\x1b[<{button};{};{}M", at.1 + 1, at.0 + 1).into_bytes()
        } else if whole {
            let key = if up { Key::ArrowUp } else { Key::ArrowDown };
            keys::bytes(key, Modifiers::NONE, app_cursor).unwrap_or_default()
        } else {
            self.scroll_to(self.scrolled().saturating_add_signed(lines));
            return;
        };
        write(&self.writer, &one.repeat(lines.unsigned_abs()));
    }

    /// The screen as text.
    pub fn text(&self) -> String {
        lock(&self.parser).screen().contents()
    }

    /// Text the program wants on the clipboard. Also notes its title, bell and output.
    pub fn poll(&mut self) -> Option<String> {
        self.activity |= self.changed.load(Ordering::Relaxed);
        let asked = std::mem::take(lock(&self.parser).callbacks_mut());
        self.bell |= asked.bell;
        self.title = asked.title.or(self.title.take());
        asked.copy
    }

    /// The cursor, where it shows.
    pub fn cursor(&self) -> Option<Pos> {
        let p = lock(&self.parser);
        let s = p.screen();
        (!s.hide_cursor() && s.scrollback() == 0).then(|| s.cursor_position())
    }

    /// The screen, ready to paint: prepared again only when it changed.
    pub fn prepared(&mut self) -> &Prepared {
        if self.changed.swap(false, Ordering::Relaxed) {
            self.redraw();
        }
        let now = theme::text();
        let same = self.cache.take().filter(|(_, then)| *then == now);
        let (prepared, _) = self.cache.insert(same.unwrap_or_else(|| {
            self.prepares += 1;
            (Prepared::new(lock(&self.parser).screen()), now)
        }));
        prepared
    }

    /// The cells of `row`, blank ones as a space.
    pub fn row(&self, row: u16) -> Vec<String> {
        let p = lock(&self.parser);
        let cell = |c| p.screen().cell(row, c).filter(|x| x.has_contents());
        (0..self.size.1)
            .map(|c| cell(c).map_or_else(|| " ".to_owned(), |x| x.contents().to_owned()))
            .collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        match &mut self.runs {
            Runs::Here { child, .. } => {
                if let Some(mut child) = child.take() {
                    // It is given a moment to end by itself, which the window does not wait for.
                    std::thread::spawn(move || {
                        let _ = child.kill();
                        let _ = child.wait();
                    });
                }
            }
            Runs::InDaemon { control, .. } => control.detach(),
        }
    }
}

/// The columns of the word at `col` (cells up to the next blank), both included.
pub fn word_at(row: &[String], col: u16) -> (u16, u16) {
    let blank = |c: usize| row.get(c).is_none_or(|s| s.trim().is_empty());
    if blank(usize::from(col)) {
        return (col, col);
    }
    let (mut first, mut last) = (col, col);
    while first > 0 && !blank(usize::from(first) - 1) {
        first -= 1;
    }
    while !blank(usize::from(last) + 1) {
        last += 1;
    }
    (first, last)
}

/// The `http(s)://` link at `col`, without the punctuation after it.
pub fn link_at(row: &[String], col: u16) -> Option<String> {
    let (a, b) = word_at(row, col);
    let word: String = row.get(usize::from(a)..=usize::from(b))?.concat();
    let start = word.find("https://").or_else(|| word.find("http://"))?;
    if usize::from(col - a) < word[..start].chars().count() {
        return None;
    }
    let link = word[start..].trim_end_matches(['.', ',', ';', ':', ')', ']', '\'', '"', '>']);
    (link.len() > "https://".len()).then(|| link.to_owned())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sh(script: &str) -> Embedded {
        Embedded {
            title: "fix-login".into(),
            cwd: std::env::temp_dir(),
            argv: ["sh", "-c", script].map(Into::into).to_vec(),
            shell: false,
        }
    }

    pub fn wait_for(what: &str, mut is: impl FnMut() -> bool) {
        let start = Instant::now();
        while !is() {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn start(e: Embedded) -> Session {
        Session::spawn(e, (5, 40), egui::Context::default()).unwrap()
    }

    fn cells(s: &str) -> Vec<String> {
        s.chars().map(String::from).collect()
    }

    #[test]
    fn words_and_links_are_found_under_a_column() {
        let row = cells("ab cd-ef  g");
        assert_eq!(word_at(&row, 4), (3, 7));
        assert_eq!(word_at(&row, 0), (0, 1));
        assert_eq!(word_at(&row, 8), (8, 8));
        let row = cells("see https://x.io/a?b=1, ok");
        assert_eq!(link_at(&row, 8).as_deref(), Some("https://x.io/a?b=1"));
        assert_eq!(link_at(&row, 1), None);
        assert_eq!(link_at(&cells("«é»https://x.io/"), 1), None);
    }

    #[test]
    fn a_program_runs_and_its_output_is_selected_and_copied() {
        let mut s = start(sh("printf 'hello vett\\nmore'"));
        wait_for("end", || s.exited());
        assert!(s.text().contains("hello vett"), "{:?}", s.text());
        s.select((1, 1), (0, 6));
        assert_eq!(s.selected_text().as_deref(), Some("vett\nmo"));
        assert_eq!(s.selected_cells(), [(0, 6, 34), (1, 0, 2)]);
        let _ = s.prepared();
        let before = s.prepares;
        let _ = s.prepared();
        assert_eq!(s.prepares, before, "the same screen is prepared once");
        assert!(!s.busy());
    }

    #[test]
    fn the_bell_the_title_and_copies_are_noted() {
        let mut s = start(sh(
            r"printf '\007\033]0;claude: vett\007\033]52;c;aGVsbG8=\007'",
        ));
        wait_for("end", || s.exited());
        assert_eq!(s.poll().as_deref(), Some("hello"));
        assert!(s.bell && s.activity);
        assert_eq!(s.label(), "fix-login", "an agent goes by its task");
        assert!(s.tooltip().contains("claude: vett"));
        assert_eq!(s.poll(), None);
        s.of.shell = true;
        assert_eq!(s.label(), "claude: vett");
    }

    #[test]
    fn what_is_typed_and_pasted_reaches_the_program() {
        let mut s = start(sh("read a; read b; echo \"<$a|$b>\"; read c"));
        s.write(b"one");
        s.key(Key::Enter, Modifiers::NONE);
        s.paste("two\n");
        wait_for("echo", || s.text().contains("<one|two>"));
        assert!(s.busy(), "an agent always is until it ends");
        s.key(Key::D, Modifiers::CTRL);
        wait_for("end", || s.exited());
    }

    #[test]
    fn scrolling_back_keeps_its_place_while_output_goes_on() {
        let mut s = start(sh("seq 1 50; read a; seq 51 60; read b"));
        wait_for("50", || s.text().contains("50"));
        s.wheel(10, (0, 0));
        assert_eq!(s.scrolled(), 10);
        let seen = s.text();
        write(&s.writer, b"\r");
        wait_for("60", || s.scrolled() > 18);
        assert!(s.text().starts_with(seen.lines().next().unwrap()));
        assert_eq!(s.cursor(), None);
        s.write(b"\r");
        assert_eq!(s.scrolled(), 0, "typing goes back to the newest");
    }

    #[test]
    fn a_shell_is_busy_only_while_it_runs_something() {
        let shell = Embedded {
            argv: vec!["sh".into()],
            shell: true,
            ..sh("")
        };
        let mut s = start(shell);
        s.write(b"echo re''ady\r");
        wait_for("prompt", || s.text().contains("ready") && !s.busy());
        s.write(b"sleep 30\r");
        wait_for("sleep", || s.busy());
        s.write(&[3]);
        wait_for("prompt again", || !s.busy());
        s.write(b"exit 0\r");
        wait_for("end", || s.left());
    }

    #[test]
    fn what_cannot_start_says_why() {
        let gone = Embedded {
            cwd: "/no/such/dir".into(),
            ..sh("")
        };
        let e = Session::spawn(gone, (5, 40), egui::Context::default());
        assert_eq!(e.err().unwrap(), "/no/such/dir does not exist");
    }
}
