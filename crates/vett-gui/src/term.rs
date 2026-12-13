//! Terminal sessions inside the window: each launched agent session or shell runs on a
//! pseudo-terminal, `vt100` keeps its screen, and the screen is painted as a cell grid.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Context as _;
use eframe::egui::{self, Color32, Key, Modifiers};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use vett_tui::Embedded;

use crate::cells::{Cell, Grid, Look};
use crate::theme;

const SCROLLBACK: usize = 5000;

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
        let t = String::from_utf8_lossy(title).trim().to_string();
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

pub struct Session {
    pub title: String,
    pub cwd: String,
    parser: Arc<Mutex<Parser>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    exited: Arc<AtomicBool>,
    size: (u16, u16),
    /// Lines scrolled back from the bottom.
    pub scroll: usize,
    /// The selection, in screen cells, made at scroll position `.2`.
    sel: Option<(Pos, Pos, usize)>,
    /// Set by the reader when output arrived: the screen must be prepared again.
    changed: Arc<AtomicBool>,
    /// Output arrived since the tab was last looked at.
    pub activity: bool,
    pub bell: bool,
    /// The screen as last prepared, at which scroll position, and its cursor.
    cache: Option<(crate::cells::Prepared, usize, Option<Pos>)>,
    pub prepares: u64,
    /// Its exit was announced.
    pub reported_exit: bool,
}

/// A cell: (row, column).
pub type Pos = (u16, u16);

/// `a` and `b` in reading order.
pub fn ordered(a: Pos, b: Pos) -> (Pos, Pos) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Whether cell `p` lies in the stream selection from `start` to `end` (both included).
pub fn selected((start, end): (Pos, Pos), p: Pos) -> bool {
    start <= p && p <= end
}

/// The columns of the word around `col` in `row` (runs of non-blank cells), both included.
pub fn word_at(row: &[String], col: u16) -> (u16, u16) {
    let blank = |c: usize| row.get(c).is_none_or(|s| s.trim().is_empty());
    let col = usize::from(col);
    if blank(col) {
        #[allow(clippy::cast_possible_truncation)]
        return (col as u16, col as u16);
    }
    let mut a = col;
    while a > 0 && !blank(a - 1) {
        a -= 1;
    }
    let mut b = col;
    while b + 1 < row.len() && !blank(b + 1) {
        b += 1;
    }
    #[allow(clippy::cast_possible_truncation)]
    (a as u16, b as u16)
}

impl Session {
    pub fn spawn(
        e: &Embedded,
        (rows, cols): (u16, u16),
        wake: egui::Context,
    ) -> anyhow::Result<Self> {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("cannot open a pseudo-terminal")?;
        let (program, args) = e.argv.split_first().context("empty command")?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(&e.cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("cannot start {}", program.to_string_lossy()))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let writer: Arc<Mutex<Box<dyn Write + Send>>> =
            Arc::new(Mutex::new(pair.master.take_writer()?));
        let parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            nz(rows),
            nz(cols),
            SCROLLBACK,
            Requests::default(),
        )));
        let exited = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(AtomicBool::new(true));
        let (p, done, dirty) = (parser.clone(), exited.clone(), changed.clone());
        let answer = writer.clone();
        std::thread::Builder::new()
            .name("vett-gui-pty".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                let mut pending = Vec::new();
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let cursor = {
                        let mut parser = p.lock().unwrap_or_else(PoisonError::into_inner);
                        parser.process(&buf[..n]);
                        parser.screen().cursor_position()
                    };
                    let reply = replies(&mut pending, &buf[..n], cursor);
                    if !reply.is_empty() {
                        let mut w = answer.lock().unwrap_or_else(PoisonError::into_inner);
                        let _ = w.write_all(&reply);
                        let _ = w.flush();
                    }
                    dirty.store(true, Ordering::Relaxed);
                    wake.request_repaint();
                }
                done.store(true, Ordering::Relaxed);
                dirty.store(true, Ordering::Relaxed);
                wake.request_repaint();
            })?;
        Ok(Self {
            title: e.title.clone(),
            cwd: e.cwd.display().to_string(),
            parser,
            writer,
            master: pair.master,
            child,
            exited,
            size: (rows, cols),
            scroll: 0,
            sel: None,
            changed,
            activity: false,
            bell: false,
            cache: None,
            prepares: 0,
            reported_exit: false,
        })
    }

    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        if self.size == (rows, cols) || rows == 0 || cols == 0 {
            return;
        }
        self.size = (rows, cols);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        self.lock().screen_mut().set_size(nz(rows), nz(cols));
        self.cache = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Parser> {
        self.parser.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.scroll = 0;
        self.sel = None;
        let mut w = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }

    pub fn paste(&mut self, text: &str) {
        let bracketed = self.lock().screen().bracketed_paste();
        if bracketed {
            self.write(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        } else {
            self.write(text.as_bytes());
        }
    }

    /// Sends an egui key, if it means something to a terminal.
    pub fn key(&mut self, key: Key, m: Modifiers) {
        let app_cursor = self.lock().screen().application_cursor();
        if let Some(bytes) = key_bytes(key, m, app_cursor) {
            self.write(&bytes);
        }
    }

    /// Starts a selection at `p`.
    pub fn select_start(&mut self, p: Pos) {
        self.sel = Some((p, p, self.scroll));
    }

    /// Moves the selection's free end to `p`.
    pub fn select_to(&mut self, p: Pos) {
        if let Some((a, _, at)) = self.sel {
            self.sel = Some((a, p, at));
        }
    }

    pub fn select_range(&mut self, a: Pos, b: Pos) {
        self.sel = Some((a, b, self.scroll));
    }

    pub fn clear_selection(&mut self) {
        self.sel = None;
    }

    /// The selection in reading order, while the view is where it was made.
    pub fn selection(&self) -> Option<(Pos, Pos)> {
        self.sel
            .filter(|&(a, b, at)| at == self.scroll && a != b)
            .map(|(a, b, _)| ordered(a, b))
    }

    /// The selected text, lines joined with newlines and trailing blanks trimmed.
    pub fn selected_text(&self) -> Option<String> {
        let ((r0, c0), (r1, c1)) = self.selection()?;
        let mut parser = self.lock();
        parser.screen_mut().set_scrollback(self.scroll);
        let text = parser.screen().contents_between(r0, c0, r1, c1 + 1);
        parser.screen_mut().set_scrollback(0);
        Some(text)
    }

    pub fn scroll_by(&mut self, lines: isize) {
        self.scroll = self.scroll.saturating_add_signed(lines).min(SCROLLBACK);
    }

    /// The whole visible screen as text, for copying.
    pub fn text(&self) -> String {
        self.lock().screen().contents()
    }

    /// Takes what the program asked since the last call: (bell, new title, text to copy).
    /// Output since then marks the tab active.
    pub fn poll(&mut self) -> (bool, Option<String>, Option<String>) {
        if self.changed.load(Ordering::Relaxed) {
            self.activity = true;
        }
        let mut p = self.lock();
        let r = p.callbacks_mut();
        let out = (std::mem::take(&mut r.bell), r.title.take(), r.copy.take());
        drop(p);
        if out.0 {
            self.bell = true;
        }
        if let Some(t) = &out.1 {
            self.title.clone_from(t);
        }
        out
    }

    /// The screen (scrolled back by `scroll`) ready to paint, and the cursor when it shows.
    /// Prepared again only after output, a scroll or a resize.
    pub fn prepared(&mut self) -> (&crate::cells::Prepared, Option<Pos>) {
        let fresh = self.changed.swap(false, Ordering::Relaxed);
        let stale = fresh || self.cache.as_ref().is_none_or(|c| c.1 != self.scroll);
        if stale {
            let (grid, cursor) = self.grid();
            self.cache = Some((crate::cells::Prepared::new(&grid), self.scroll, cursor));
            self.prepares += 1;
        }
        let (prep, _, cursor) = self.cache.as_ref().expect("prepared above");
        (prep, *cursor)
    }

    /// The cell symbols of screen row `r` (for word selection and links).
    pub fn row_symbols(&self, r: u16) -> Vec<String> {
        let mut p = self.lock();
        p.screen_mut().set_scrollback(self.scroll);
        let screen = p.screen();
        let (_, cols) = screen.size();
        let row = (0..cols.get())
            .map(|c| {
                screen
                    .cell(r, c)
                    .filter(|x| x.has_contents())
                    .map_or_else(|| " ".to_string(), |x| x.contents().to_string())
            })
            .collect();
        p.screen_mut().set_scrollback(0);
        row
    }

    /// The screen (scrolled back by `scroll`) as cells, and the cursor when it shows.
    fn grid(&mut self) -> (Grid, Option<(u16, u16)>) {
        let scroll = self.scroll;
        let mut parser = self.lock();
        parser.screen_mut().set_scrollback(scroll);
        let screen = parser.screen();
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let grid = Grid {
            cols,
            rows: (0..rows)
                .map(|r| {
                    (0..cols)
                        .map(|c| match screen.cell(r, c) {
                            Some(cell) => Cell {
                                symbol: if cell.has_contents() {
                                    cell.contents().to_string()
                                } else {
                                    " ".to_string()
                                },
                                look: look(cell),
                            },
                            None => Cell {
                                symbol: " ".to_string(),
                                look: Look::default(),
                            },
                        })
                        .collect()
                })
                .collect(),
        };
        let (cr, cc) = screen.cursor_position();
        let cursor = (!screen.hide_cursor() && scroll == 0).then_some((cc, cr));
        // Scrolled-back state is per draw; keep the live screen for the reader.
        drop(parser);
        self.lock().screen_mut().set_scrollback(0);
        (grid, cursor)
    }
}

/// The `http(s)://` link that covers column `col` of `row`, without trailing punctuation.
pub fn link_at(row: &[String], col: u16) -> Option<String> {
    let (a, b) = word_at(row, col);
    let word: String = row[usize::from(a)..=usize::from(b)].concat();
    let start = word.find("https://").or_else(|| word.find("http://"))?;
    if usize::from(col - a) < start {
        return None;
    }
    let link = word[start..].trim_end_matches(['.', ',', ';', ':', ')', ']', '\'', '"', '>']);
    (link.len() > "https://".len()).then(|| link.to_string())
}

fn nz(n: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(n).unwrap_or(std::num::NonZeroU16::MIN)
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
    }
}

fn look(cell: &vt100::Cell) -> Look {
    let mut fg = color(cell.fgcolor()).unwrap_or(theme::dark::TEXT);
    let mut bg = color(cell.bgcolor());
    if cell.inverse() {
        let new_bg = Some(fg);
        fg = bg.unwrap_or(theme::dark::BG0);
        bg = new_bg;
    }
    if cell.dim() {
        fg = fg.gamma_multiply(0.55);
    }
    Look {
        fg,
        bg,
        bold: cell.bold(),
        underline: cell.underline(),
    }
}

/// The 16 ANSI colours in the GUI palette, the 256-colour cube and greys, and true colour.
fn color(c: vt100::Color) -> Option<Color32> {
    use vt100::Color::{Default, Idx, Rgb};
    Some(match c {
        Default => return None,
        Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Idx(i) => match i {
            0 => theme::dark::BG2,
            1 | 9 => theme::dark::RED,
            2 | 10 => theme::dark::GREEN,
            3 | 11 => theme::dark::YELLOW,
            4 | 12 => theme::dark::BLUE,
            5 | 13 => theme::dark::VIOLET,
            6 | 14 => theme::dark::ACCENT,
            7 => theme::dark::TEXT2,
            8 => theme::dark::TEXT3,
            15 => theme::dark::TEXT,
            16..=231 => {
                let n = i - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(level(n / 36), level((n / 6) % 6), level(n % 6))
            }
            232..=255 => {
                let v = 8 + (i - 232) * 10;
                Color32::from_rgb(v, v, v)
            }
        },
    })
}

/// The bytes a terminal expects for `key` (text keys come as text events instead).
pub fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let arrow = |c: u8| {
        if app_cursor {
            vec![0x1b, b'O', c]
        } else {
            vec![0x1b, b'[', c]
        }
    };
    let ctrl = m.ctrl || (m.command && !cfg!(target_os = "macos"));
    Some(match key {
        Key::Enter => b"\r".to_vec(),
        Key::Escape => b"\x1b".to_vec(),
        Key::Tab if m.shift => b"\x1b[Z".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Backspace if m.alt => b"\x1b\x7f".to_vec(),
        Key::Backspace => b"\x7f".to_vec(),
        Key::Delete => b"\x1b[3~".to_vec(),
        Key::ArrowUp => arrow(b'A'),
        Key::ArrowDown => arrow(b'B'),
        Key::ArrowRight => arrow(b'C'),
        Key::ArrowLeft => arrow(b'D'),
        Key::Home => b"\x1b[H".to_vec(),
        Key::End => b"\x1b[F".to_vec(),
        Key::PageUp => b"\x1b[5~".to_vec(),
        Key::PageDown => b"\x1b[6~".to_vec(),
        _ if ctrl => {
            let name = key.name();
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    vec![(c.to_ascii_lowercase() as u8) & 0x1f]
                }
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// Answers to the queries a program sends its terminal (shells such as fish wait for the
/// device attributes reply): primary and secondary device attributes, status and cursor
/// position reports, `XTVERSION`, mode queries (`DECRQM`, as unknown) and the foreground and
/// background colours. `pending` keeps a sequence split across reads; `cursor` is
/// (row, col), 0-based, after `chunk`.
pub fn replies(pending: &mut Vec<u8>, chunk: &[u8], cursor: (u16, u16)) -> Vec<u8> {
    let mut data = std::mem::take(pending);
    data.extend_from_slice(chunk);
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        if data[i] != 0x1b {
            i += 1;
            continue;
        }
        match data.get(i + 1) {
            None => {
                *pending = data[i..].to_vec();
                break;
            }
            Some(b'[') => {
                let Some(end) = data[i + 2..].iter().position(|b| (0x40..=0x7e).contains(b)) else {
                    if data.len() - i < 64 {
                        *pending = data[i..].to_vec();
                    }
                    break;
                };
                let params = &data[i + 2..i + 2 + end];
                let fin = data[i + 2 + end];
                csi_reply(params, fin, cursor, &mut out);
                i += 3 + end;
            }
            Some(b']') => {
                let body = &data[i + 2..];
                let bel = body.iter().position(|b| *b == 0x07);
                let st = body.windows(2).position(|w| w == b"\x1b\\");
                let end = match (bel, st) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                let Some(end) = end else {
                    if body.len() < 64 {
                        *pending = data[i..].to_vec();
                    }
                    break;
                };
                osc_reply(&body[..end], &mut out);
                i += 2 + end + 1;
            }
            Some(_) => i += 2,
        }
    }
    out
}

fn csi_reply(params: &[u8], fin: u8, (row, col): (u16, u16), out: &mut Vec<u8>) {
    match (params, fin) {
        (b"" | b"0", b'c') => out.extend_from_slice(b"\x1b[?62;22c"),
        (b">" | b">0", b'c') => out.extend_from_slice(b"\x1b[>1;10;0c"),
        (b"5", b'n') => out.extend_from_slice(b"\x1b[0n"),
        (b"6", b'n') => out.extend_from_slice(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes()),
        (b">" | b">0", b'q') => out.extend_from_slice(b"\x1bP>|vett-gui\x1b\\"),
        (p, b'p') if p.starts_with(b"?") && p.ends_with(b"$") => {
            out.extend_from_slice(b"\x1b[");
            out.extend_from_slice(&p[..p.len() - 1]);
            out.extend_from_slice(b";0$y");
        }
        _ => {}
    }
}

fn osc_reply(body: &[u8], out: &mut Vec<u8>) {
    let colour = |c: egui::Color32| {
        format!(
            "rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}",
            c.r(),
            c.g(),
            c.b()
        )
    };
    let answer = match body {
        b"10;?" => Some(("10", colour(crate::theme::dark::TEXT))),
        b"11;?" => Some(("11", colour(crate::theme::dark::BG0))),
        _ => None,
    };
    if let Some((n, c)) = answer {
        out.extend_from_slice(format!("\x1b]{n};{c}\x1b\\").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_terminal_queries_even_when_split() {
        let mut p = Vec::new();
        assert_eq!(replies(&mut p, b"hi\x1b[c", (0, 0)), b"\x1b[?62;22c");
        assert_eq!(replies(&mut p, b"\x1b[6n", (2, 4)), b"\x1b[3;5R");
        assert_eq!(replies(&mut p, b"x\x1b[", (0, 0)), b"");
        assert_eq!(replies(&mut p, b">0q", (0, 0)), b"\x1bP>|vett-gui\x1b\\");
        assert_eq!(replies(&mut p, b"\x1b[?2026$p", (0, 0)), b"\x1b[?2026;0$y");
        assert!(replies(&mut p, b"\x1b]11;?\x07", (0, 0)).starts_with(b"\x1b]11;rgb:"));
        assert_eq!(replies(&mut p, b"\x1b[31mred\x1b[0m", (0, 0)), b"");
    }

    #[test]
    fn keys_become_terminal_bytes() {
        assert_eq!(
            key_bytes(Key::Enter, Modifiers::NONE, false).unwrap(),
            b"\r"
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, Modifiers::NONE, false).unwrap(),
            b"\x1b[A"
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, Modifiers::NONE, true).unwrap(),
            b"\x1bOA"
        );
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL, false).unwrap(), vec![3]);
        assert_eq!(key_bytes(Key::A, Modifiers::NONE, false), None);
    }

    #[test]
    fn selection_is_a_stream_in_reading_order() {
        let sel = ordered((2, 5), (1, 3));
        assert_eq!(sel, ((1, 3), (2, 5)));
        assert!(selected(sel, (1, 79)));
        assert!(selected(sel, (2, 0)));
        assert!(!selected(sel, (1, 2)));
        assert!(!selected(sel, (2, 6)));
    }

    #[test]
    fn words_are_runs_of_non_blank_cells() {
        let row: Vec<String> = "ab cd-ef  g".chars().map(String::from).collect();
        assert_eq!(word_at(&row, 4), (3, 7));
        assert_eq!(word_at(&row, 0), (0, 1));
        assert_eq!(word_at(&row, 8), (8, 8));
    }

    #[test]
    fn requests_collect_bell_title_and_copy() {
        let mut p = Parser::new_with_callbacks(nz(2), nz(10), 0, Requests::default());
        p.process(b"\x07\x1b]0;claude: vett\x07\x1b]52;c;aGVsbG8=\x07");
        let r = p.callbacks();
        assert!(r.bell);
        assert_eq!(r.title.as_deref(), Some("claude: vett"));
        assert_eq!(r.copy.as_deref(), Some("hello"));
    }

    #[test]
    fn links_are_found_under_a_column() {
        let row: Vec<String> = "see https://x.io/a?b=1, ok"
            .chars()
            .map(String::from)
            .collect();
        assert_eq!(link_at(&row, 8).as_deref(), Some("https://x.io/a?b=1"));
        assert_eq!(link_at(&row, 1), None);
    }

    #[test]
    fn colours_cover_the_cube_and_greys() {
        assert_eq!(color(vt100::Color::Default), None);
        assert_eq!(
            color(vt100::Color::Idx(16)),
            Some(Color32::from_rgb(0, 0, 0))
        );
        assert_eq!(
            color(vt100::Color::Idx(231)),
            Some(Color32::from_rgb(255, 255, 255))
        );
        assert_eq!(
            color(vt100::Color::Idx(232)),
            Some(Color32::from_rgb(8, 8, 8))
        );
    }

    #[test]
    fn a_session_runs_a_command_and_shows_its_output() {
        let e = Embedded {
            title: "t".into(),
            cwd: std::env::temp_dir(),
            argv: vec!["sh".into(), "-c".into(), "printf 'hello vett'".into()],
        };
        let mut s = Session::spawn(&e, (5, 40), egui::Context::default()).unwrap();
        for _ in 0..100 {
            if s.exited() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(s.text().contains("hello vett"), "{:?}", s.text());
        s.select_range((0, 0), (0, 4));
        assert_eq!(s.selected_text().as_deref(), Some("hello"));
        let (prep, _) = s.prepared();
        assert_eq!(prep.rows, 5);
        let before = s.prepares;
        let _ = s.prepared();
        assert_eq!(
            s.prepares, before,
            "an unchanged screen is not prepared again"
        );
    }
}
