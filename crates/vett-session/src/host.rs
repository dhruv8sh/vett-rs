//! The daemon's side: runs the sessions and serves the socket's connections, each on threads
//! of its own.
//!
//! A session's screen is kept here, so a terminal that attaches starts from what it shows. Of
//! several terminals the one used last, the *front*, sizes the session and answers what its
//! program asks a terminal; without one the host answers.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::num::NonZeroU16;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rustix::process::{Pid, Signal, kill_process_group};

use crate::{Frame, Info, Reply, Request, Size, Start, State, replies};

const SCROLLBACK: usize = 2000;
/// How long a program waits for the terminal that will show it.
const FIRST_TERMINAL: Duration = Duration::from_secs(5);
/// Output a slow terminal may be behind before it gets the screen as it is instead.
const BEHIND: usize = 1 << 20;
/// How long a session has to end by itself when told to.
const GRACE: Duration = Duration::from_secs(3);
/// How long the end of a session nobody saw is kept.
const UNSEEN: Duration = Duration::from_secs(3600);
/// What is still to be read when the program is gone but something it started is not.
const LAST_WORDS: Duration = Duration::from_millis(300);
/// A watcher hears at least this often, which finds out the ones that left.
const HEARTBEAT: Duration = Duration::from_secs(30);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait<'a, T>(c: &Condvar, g: MutexGuard<'a, T>, limit: Duration) -> MutexGuard<'a, T> {
    let (g, _) = c
        .wait_timeout(g, limit)
        .unwrap_or_else(PoisonError::into_inner);
    g
}

fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let thread = std::thread::Builder::new().name(name.into());
    thread.spawn(run).map(drop)
}

#[derive(Default)]
struct All {
    sessions: Vec<Arc<Session>>,
    /// Rises at every change.
    changes: u64,
    /// The daemon is ending: nothing starts any more.
    closing: bool,
    ids: u64,
}

/// All sessions.
pub struct Host {
    all: Mutex<All>,
    changed: Condvar,
    vett: Option<PathBuf>,
}

type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

/// The program's end of a running session.
struct Pty {
    master: Box<dyn MasterPty + Send>,
    writer: Writer,
}

/// An attached terminal.
struct Viewer {
    id: u64,
    size: Option<Size>,
    /// Output it has not been sent.
    queue: Vec<u8>,
    /// It fell behind, or has seen nothing yet: it gets the screen.
    stale: bool,
}

struct Live {
    state: State,
    parser: vt100::Parser,
    pty: Option<Pty>,
    size: Size,
    viewers: Vec<Viewer>,
    front: Option<u64>,
    next_viewer: u64,
    /// A question split across two reads.
    question: Vec<u8>,
    /// Still to be pasted.
    paste: Option<String>,
    /// All output was read.
    drained: bool,
    ended_at: Option<Instant>,
    /// Someone was told that it ended.
    seen: bool,
}

struct Session {
    id: String,
    start: Start,
    started_at: u64,
    live: Mutex<Live>,
    news: Condvar,
    host: Weak<Host>,
}

fn size_of((rows, cols): Size) -> (NonZeroU16, NonZeroU16) {
    let at_least = |n: u16| NonZeroU16::new(n.clamp(2, 1000)).unwrap_or(NonZeroU16::MIN);
    (at_least(rows), at_least(cols))
}

impl Host {
    /// `vett` is the program whose `session attach` speaks to this host.
    pub fn new(vett: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            all: Mutex::default(),
            changed: Condvar::new(),
            vett,
        })
    }

    fn change(&self) {
        lock(&self.all).changes += 1;
        self.changed.notify_all();
    }

    pub fn list(&self) -> Vec<Info> {
        let sessions = {
            let mut all = lock(&self.all);
            all.sessions.retain(|s| !lock(&s.live).over());
            all.sessions.clone()
        };
        sessions.iter().map(|s| s.info()).collect()
    }

    /// The sessions whose program has not ended.
    pub fn at_work(&self) -> Vec<Info> {
        let mut list = self.list();
        list.retain(|s| !s.ended());
        list
    }

    fn find(&self, id: &str) -> Result<Arc<Session>, String> {
        let all = lock(&self.all);
        if let Some(s) = all.sessions.iter().find(|s| s.id == id) {
            return Ok(s.clone());
        }
        let mut named = all.sessions.iter().filter(|s| s.start.title == id);
        match (named.next(), named.next()) {
            (Some(s), None) => Ok(s.clone()),
            (Some(_), Some(_)) => Err(format!("several sessions are called `{id}`: use the id")),
            _ => Err(format!("no session `{id}`; `vett session list` names them")),
        }
    }

    pub fn start(self: &Arc<Self>, mut start: Start) -> Result<Info, String> {
        if start.command.is_empty() {
            return Err("the command is empty".into());
        }
        if !start.cwd.is_dir() {
            return Err(format!("{} does not exist", start.cwd.display()));
        }
        let size = (24, 80);
        let (rows, cols) = size_of(size);
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default();
        let mut all = lock(&self.all);
        if all.closing {
            return Err("the daemon is stopping".into());
        }
        all.ids += 1;
        // Not one of an earlier daemon's: a window left over from it must not show this one.
        let id = format!("{:x}-{}", now.as_secs() & 0xff_ffff, all.ids);
        let paste = start.paste.take();
        let session = Arc::new(Session {
            id,
            start,
            started_at: now.as_secs(),
            live: Mutex::new(Live {
                state: State::Waiting,
                parser: vt100::Parser::new(rows, cols, SCROLLBACK),
                pty: None,
                size,
                viewers: Vec::new(),
                front: None,
                next_viewer: 0,
                question: Vec::new(),
                paste,
                drained: false,
                ended_at: None,
                seen: false,
            }),
            news: Condvar::new(),
            host: Arc::downgrade(self),
        });
        all.sessions.push(session.clone());
        drop(all);
        self.change();
        if session.start.at_once {
            session.run(&mut lock(&session.live), &[]);
            self.change();
            return Ok(session.info());
        }
        let info = session.info();
        let waiting = Arc::downgrade(&session);
        thread("vett-session-first", move || {
            std::thread::sleep(FIRST_TERMINAL);
            if let Some(s) = waiting.upgrade() {
                s.run(&mut lock(&s.live), &[]);
                s.change();
            }
        })
        .map_err(|e| e.to_string())?;
        Ok(info)
    }

    /// Waits until the program of a session ended, and returns its exit code; `None` when there
    /// is no such session.
    pub fn wait(&self, id: &str) -> Option<i32> {
        let session = self.find(id).ok()?;
        let mut live = lock(&session.live);
        loop {
            if let State::Ended { code } = live.state {
                return Some(code);
            }
            live = wait(&session.news, live, HEARTBEAT);
        }
    }

    /// The last line a session shows.
    pub fn latest(&self, id: &str) -> Option<String> {
        let session = self.find(id).ok()?;
        let text = lock(&session.live).parser.screen().contents();
        let mut lines = text.lines().rev().map(str::trim);
        let last = lines.find(|l| !l.is_empty())?;
        Some(last.chars().take(300).collect())
    }

    /// Ends a session: as when its terminal closed, and by force when it does not listen.
    pub fn stop(&self, id: &str) -> Result<Info, String> {
        let session = self.find(id)?;
        session.end();
        let waiting = session.clone();
        thread("vett-session-stop", move || waiting.ended_within(GRACE))
            .map_err(|e| e.to_string())?;
        Ok(session.info())
    }

    /// Ends every session, and returns when they have.
    pub fn stop_all(&self) {
        let sessions = {
            let mut all = lock(&self.all);
            all.closing = true;
            all.sessions.clone()
        };
        for s in &sessions {
            s.end();
        }
        let deadline = Instant::now() + GRACE;
        for s in &sessions {
            s.ended_within(deadline.saturating_duration_since(Instant::now()));
        }
    }

    /// Serves one connection, until it ends. Whether its peer may connect is the caller's
    /// to check.
    pub fn serve(self: &Arc<Self>, mut stream: UnixStream) {
        // What went wrong is between the two of them: the other side sees it too.
        let _ = self.answer(&mut stream);
    }

    fn answer(self: &Arc<Self>, stream: &mut UnixStream) -> io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let Some(Frame::Message(m)) = Frame::read(stream)? else {
            return Ok(());
        };
        stream.set_read_timeout(None)?;
        let failed = |message| Reply::Failed { message };
        let reply = match serde_json::from_slice(&m) {
            Err(e) => failed(format!("the daemon does not understand this: {e}")),
            Ok(Request::List) => Reply::Sessions {
                sessions: self.list(),
            },
            Ok(Request::Watch) => return self.watch(stream),
            Ok(Request::Start(start)) => self.start(start).map_or_else(failed, |session| {
                let vett = self.vett.clone();
                Reply::Started { session, vett }
            }),
            Ok(Request::Stop { id }) => self
                .stop(&id)
                .map_or_else(failed, |session| Reply::Stopped { session }),
            Ok(Request::Attach { id, size, term }) => match self.find(&id) {
                Ok(session) => return session.attach(stream, size, &term),
                Err(why) => failed(why),
            },
        };
        Frame::message(&reply)?.write(stream)
    }

    fn watch(&self, stream: &mut UnixStream) -> io::Result<()> {
        loop {
            let before = lock(&self.all).changes;
            let sessions = self.list();
            Frame::message(&Reply::Sessions { sessions })?.write(stream)?;
            let all = lock(&self.all);
            if all.changes == before {
                drop(wait(&self.changed, all, HEARTBEAT));
            }
        }
    }
}

impl Live {
    /// It ended, and there is no one left to show that to.
    fn over(&self) -> bool {
        self.seen || self.ended_at.is_some_and(|t| t.elapsed() > UNSEEN)
    }

    fn resize(&mut self, size: Size) {
        let (rows, cols) = size_of(size);
        let size = (rows.get(), cols.get());
        if self.size == size {
            return;
        }
        self.size = size;
        self.parser.screen_mut().set_size(rows, cols);
        if let Some(pty) = &self.pty {
            let _ = pty.master.resize(pty_size(size));
        }
    }

    /// `viewer` was used: the session is its size now.
    fn bring_front(&mut self, viewer: u64) {
        let size = self.viewers.iter().find(|v| v.id == viewer);
        if let Some(size) = size.and_then(|v| v.size) {
            self.front = Some(viewer);
            self.resize(size);
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
        for v in self.viewers.iter_mut().filter(|v| !v.stale) {
            if v.queue.len() + bytes.len() > BEHIND {
                v.queue = Vec::new();
                v.stale = true;
            } else {
                v.queue.extend_from_slice(bytes);
            }
        }
    }

    /// What to paste now. A program asks for pastes before it is ready, and then shows its
    /// cursor where text goes; a dialog in between (codex asking to trust a directory) hides
    /// it, and would swallow the text.
    fn take_paste(&mut self) -> Option<Vec<u8>> {
        let screen = self.parser.screen();
        if !screen.bracketed_paste() || screen.hide_cursor() {
            return None;
        }
        self.paste.take().map(|text| pasted(&text))
    }

    fn end(&mut self, code: i32) {
        self.state = State::Ended { code };
        self.ended_at = Some(Instant::now());
        // Closing it hangs up on whatever the program left behind.
        self.pty = None;
    }
}

fn pty_size((rows, cols): Size) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// The bytes that show `screen` on a terminal of its size, the lines above it included.
fn redraw(screen: &mut vt100::Screen) -> Vec<u8> {
    let (rows, cols) = screen.size();
    let rows = usize::from(rows.get());
    let mut out = String::from("\x1b[m\x1b[H\x1b[2J");
    let was = screen.scrollback();
    let mut above = screen.scrollback_len();
    if above > 0 {
        while above > 0 {
            screen.set_scrollback(above);
            let n = above.min(rows);
            // Asked for more than its width, lines are not joined to the one before.
            for line in screen.rows_formatted(0, cols.get() + 1).take(n) {
                out.push_str(&line);
                out.push_str("\x1b[m\r\n");
            }
            above -= n;
        }
        // The last of them leave the screen too.
        out.push_str(&"\r\n".repeat(rows - 1));
    }
    screen.set_scrollback(was);
    if screen.alternate_screen() {
        out.push_str("\x1b[?1049h");
    }
    out.push_str(&screen.state_formatted());
    out.into_bytes()
}

/// An answer to a program's question, or that the terminal lost the focus: nothing a person
/// did in it.
fn automatic(input: &[u8]) -> bool {
    let Some(rest) = input.strip_prefix(b"\x1b") else {
        return false;
    };
    match rest.split_first() {
        Some((b'P' | b']', rest)) => !rest.is_empty(),
        Some((b'[', rest)) => {
            let Some(end) = rest.iter().position(|b| (0x40..=0x7e).contains(b)) else {
                return false;
            };
            match rest[end] {
                b'c' | b'n' | b'y' | b'R' => end > 0,
                b'u' => rest[0] == b'?',
                b'O' => end == 0,
                _ => false,
            }
        }
        _ => false,
    }
}

impl Session {
    fn change(&self) {
        self.news.notify_all();
        if let Some(host) = self.host.upgrade() {
            host.change();
        }
    }

    fn info(&self) -> Info {
        let live = lock(&self.live);
        let text = |a: &std::ffi::OsString| a.to_string_lossy().into_owned();
        Info {
            id: self.id.clone(),
            title: self.start.title.clone(),
            task: self.start.task.clone(),
            project: self.start.project.clone(),
            cwd: self.start.cwd.clone(),
            command: self.start.command.iter().map(text).collect(),
            state: live.state,
            started_at: self.started_at,
            size: live.size,
            attached: live.viewers.len(),
        }
    }

    /// Starts the program, unless it was.
    fn run(self: &Arc<Self>, live: &mut Live, term: &[(String, String)]) {
        if live.state != State::Waiting {
            return;
        }
        if let Err(why) = self.spawn(live, term) {
            let program = self.start.command[0].display();
            live.feed(format!("cannot start {program}: {why}\r\n").as_bytes());
            live.end(127);
        }
    }

    fn spawn(self: &Arc<Self>, live: &mut Live, term: &[(String, String)]) -> Result<(), String> {
        let said = |e: &dyn std::fmt::Display| e.to_string();
        let pair = native_pty_system()
            .openpty(pty_size(live.size))
            .map_err(|e| said(&e))?;
        let mut cmd = CommandBuilder::new(&self.start.command[0]);
        cmd.args(&self.start.command[1..]);
        cmd.cwd(&self.start.cwd);
        cmd.env_clear();
        for (k, v) in &self.start.env {
            cmd.env(k, v);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in term {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd).map_err(|e| said(&e))?;
        // Else reading would not end with the program.
        drop(pair.slave);
        let from = pair.master.try_clone_reader().map_err(|e| said(&e))?;
        let writer = pair.master.take_writer().map_err(|e| said(&e))?;
        let writer = Arc::new(Mutex::new(writer));
        live.state = State::Running {
            pid: child.process_id().unwrap_or_default(),
        };
        live.pty = Some(Pty {
            master: pair.master,
            writer: writer.clone(),
        });
        let session = self.clone();
        thread("vett-session-output", move || session.read(from, &writer)).map_err(|e| said(&e))?;
        let session = self.clone();
        thread("vett-session-end", move || session.reap(child)).map_err(|e| said(&e))
    }

    /// Takes the program's output, until it ends.
    fn read(self: &Arc<Self>, mut from: Box<dyn Read + Send>, writer: &Writer) {
        let mut buf = [0u8; 16 << 10];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            let (answer, paste) = {
                let mut live = lock(&self.live);
                live.feed(&buf[..n]);
                let cursor = live.parser.screen().cursor_position();
                let colors = ([220; 3], [24; 3]);
                let answer = replies(&mut live.question, &buf[..n], cursor, colors);
                (live.front.is_none().then_some(answer), live.take_paste())
            };
            self.news.notify_all();
            if let Some(answer) = answer.filter(|a| !a.is_empty()) {
                put(writer, &answer);
            }
            if let Some(paste) = paste {
                // Not here: the program may read it only once its output is taken.
                let writer = writer.clone();
                let _ = thread("vett-session-paste", move || put(&writer, &paste));
            }
        }
        lock(&self.live).drained = true;
        self.news.notify_all();
    }

    /// Waits for the program's end.
    fn reap(&self, mut child: Box<dyn Child + Send + Sync>) {
        let code = child.wait().map_or(1, |s| s.exit_code());
        let deadline = Instant::now() + LAST_WORDS;
        let mut live = lock(&self.live);
        while !live.drained && Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            live = wait(&self.news, live, left);
        }
        live.end(i32::try_from(code).unwrap_or(1));
        drop(live);
        self.change();
    }

    fn signal(&self, signal: Signal) {
        if let State::Running { pid } = lock(&self.live).state
            && let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw)
        {
            let _ = kill_process_group(pid, signal);
        }
    }

    fn end(&self) {
        let mut live = lock(&self.live);
        if live.state == State::Waiting {
            live.end(130);
            drop(live);
            self.change();
        } else {
            drop(live);
            self.signal(Signal::HUP);
        }
    }

    /// Waits for its end up to `limit`, then forces it.
    fn ended_within(&self, limit: Duration) {
        for (limit, force) in [(limit, false), (GRACE, true)] {
            if force {
                self.signal(Signal::KILL);
            }
            let deadline = Instant::now() + limit;
            let mut live = lock(&self.live);
            while live.ended_at.is_none() && Instant::now() < deadline {
                let left = deadline.saturating_duration_since(Instant::now());
                live = wait(&self.news, live, left);
            }
            if live.ended_at.is_some() {
                return;
            }
        }
    }

    /// Shows the session to the terminal behind `stream`, until either leaves.
    fn attach(
        self: &Arc<Self>,
        stream: &mut UnixStream,
        size: Option<Size>,
        term: &[(String, String)],
    ) -> io::Result<()> {
        let viewer = {
            let mut live = lock(&self.live);
            live.next_viewer += 1;
            let id = live.next_viewer;
            live.viewers.push(Viewer {
                id,
                size,
                queue: Vec::new(),
                stale: true,
            });
            live.bring_front(id);
            if size.is_some() {
                self.run(&mut live, term);
            }
            id
        };
        self.change();
        let served = self.converse(stream, viewer);
        {
            let mut live = lock(&self.live);
            live.viewers.retain(|v| v.id != viewer);
            if live.front == Some(viewer) {
                live.front = None;
                let next = live.viewers.iter().rev().find(|v| v.size.is_some());
                if let Some(next) = next.map(|v| v.id) {
                    live.bring_front(next);
                }
            }
        }
        self.change();
        served
    }

    fn converse(self: &Arc<Self>, stream: &mut UnixStream, viewer: u64) -> io::Result<()> {
        let session = self.info();
        Frame::message(&Reply::Attached { session })?.write(stream)?;
        let (session, to) = (self.clone(), stream.try_clone()?);
        thread("vett-session-view", move || {
            let _ = session.send(&to, viewer);
            // Not both ways: closed with input unread, the other side may lose the end.
            let _ = to.shutdown(Shutdown::Write);
        })?;
        while let Some(frame) = Frame::read(stream)? {
            match frame {
                Frame::Input(bytes) => self.input(viewer, &bytes),
                Frame::Resize(size) => {
                    let mut live = lock(&self.live);
                    if let Some(v) = live.viewers.iter_mut().find(|v| v.id == viewer) {
                        v.size = Some(size);
                    }
                    live.bring_front(viewer);
                    self.run(&mut live, &[]);
                    drop(live);
                    self.change();
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn input(&self, viewer: u64, bytes: &[u8]) {
        let writer = {
            let mut live = lock(&self.live);
            if live.front != Some(viewer) {
                if automatic(bytes) {
                    return;
                }
                live.bring_front(viewer);
            }
            live.pty.as_ref().map(|p| p.writer.clone())
        };
        if let Some(writer) = writer {
            put(&writer, bytes);
        }
    }

    /// Sends a viewer the screen, then what follows, and at last how it ended.
    fn send(&self, mut to: &UnixStream, viewer: u64) -> io::Result<()> {
        loop {
            let mut live = lock(&self.live);
            let (bytes, ended) = loop {
                let state = live.state;
                let Live {
                    viewers, parser, ..
                } = &mut *live;
                let Some(v) = viewers.iter_mut().find(|v| v.id == viewer) else {
                    return Ok(());
                };
                let bytes = if std::mem::take(&mut v.stale) {
                    redraw(parser.screen_mut())
                } else {
                    std::mem::take(&mut v.queue)
                };
                let ended = match state {
                    State::Ended { code } => Some(code),
                    _ => None,
                };
                if !bytes.is_empty() || ended.is_some() {
                    break (bytes, ended);
                }
                live = self.news.wait(live).unwrap_or_else(PoisonError::into_inner);
            };
            drop(live);
            if !bytes.is_empty() {
                Frame::Output(bytes).write(&mut to)?;
            }
            if let Some(code) = ended {
                Frame::Exit(code).write(&mut to)?;
                lock(&self.live).seen = true;
                self.change();
                return Ok(());
            }
        }
    }
}

/// `text` as a terminal pastes it. An issue's text is anyone's: no control character in it may
/// end the paste, and so send it or press other keys.
fn pasted(text: &str) -> Vec<u8> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let plain = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
    let text: String = text.chars().filter(plain).collect();
    format!("\x1b[200~{text}\x1b[201~").into_bytes()
}

/// A program that ended takes nothing any more: that is no error.
fn put(to: &Writer, bytes: &[u8]) {
    let mut w = lock(to);
    let _ = w.write_all(bytes).and_then(|()| w.flush());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Attachment, Client};

    struct Daemon {
        host: Arc<Host>,
        client: Client,
        _dir: tempfile::TempDir,
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            self.host.stop_all();
        }
    }

    fn daemon() -> Daemon {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let host = Host::new(Some("/bin/vett".into()));
        let serving = host.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let host = serving.clone();
                std::thread::spawn(move || host.serve(stream));
            }
        });
        Daemon {
            host,
            client: Client::new(socket),
            _dir: dir,
        }
    }

    fn sh(script: &str) -> Start {
        Start {
            title: "fix-login".into(),
            cwd: std::env::temp_dir(),
            command: ["sh", "-c", script].map(Into::into).to_vec(),
            env: crate::environment(),
            ..Start::default()
        }
    }

    impl Daemon {
        fn start(&self, script: &str) -> String {
            self.client.start(sh(script)).unwrap().0.id
        }

        fn attach(&self, id: &str, size: Size) -> Attachment {
            self.client.attach(id, Some(size), Vec::new()).unwrap()
        }
    }

    /// Reads until the output has `what`.
    fn until(a: &mut Attachment, what: &str) -> String {
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let text = String::from_utf8_lossy(&seen).into_owned();
            if text.contains(what) {
                return text;
            }
            let n = a.output.read(&mut buf).unwrap();
            assert!(n > 0, "no {what} in {text:?}");
            seen.extend_from_slice(&buf[..n]);
        }
    }

    fn rest(a: &mut Attachment) -> (String, Option<i32>) {
        let mut seen = Vec::new();
        a.output.read_to_end(&mut seen).unwrap();
        let status = *a.status.lock().unwrap();
        (String::from_utf8_lossy(&seen).into_owned(), status)
    }

    fn wait_for(what: &str, is: impl Fn() -> bool) {
        let start = Instant::now();
        while !is() {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_session_outlives_its_terminals_and_shows_them_its_screen() {
        let d = daemon();
        let id = d.start("echo one; read a; echo \"<$a>\"; read b; exit 3");
        let mut first = d.attach(&id, (10, 40));
        until(&mut first, "one");
        drop(first);
        wait_for("detach", || d.host.list()[0].attached == 0);
        assert!(matches!(d.host.list()[0].state, State::Running { .. }));

        let mut again = d.client.attach("fix-login", Some((10, 40)), Vec::new());
        let again = again.as_mut().unwrap();
        until(again, "one");
        again.control.write_all(b"two\r").unwrap();
        until(again, "<two>");
        again.control.write_all(b"\r").unwrap();
        assert_eq!(rest(again).1, Some(3));
        wait_for("its end to be dropped", || d.host.list().is_empty());
    }

    #[test]
    fn the_program_starts_with_its_first_terminal_and_the_callers_environment() {
        let d = daemon();
        let mut start = sh("stty size; echo $TERM $FROM_CALLER; read a");
        start.env.push(("FROM_CALLER".into(), "yes".into()));
        let (info, vett) = d.client.start(start).unwrap();
        assert_eq!(info.state, State::Waiting);
        assert_eq!(vett, Some("/bin/vett".into()));
        // One that only looks on does not start it.
        let looking = d.client.attach(&info.id, None, Vec::new()).unwrap();
        assert_eq!(looking.session.state, State::Waiting);
        let term = vec![("TERM".to_owned(), "xterm-kitty".to_owned())];
        let mut a = d.client.attach(&info.id, Some((33, 90)), term).unwrap();
        let seen = until(&mut a, "yes");
        assert!(seen.contains("33 90"), "{seen}");
        assert!(seen.contains("xterm-kitty yes"), "{seen}");
    }

    #[test]
    fn the_terminal_used_last_sizes_the_session() {
        let d = daemon();
        let id = d.start("while read a; do stty size; done");
        let mut one = d.attach(&id, (10, 40));
        let mut two = d.attach(&id, (20, 80));
        assert_eq!(d.host.list()[0].size, (20, 80));
        one.control.write_all(b"\r").unwrap();
        until(&mut one, "10 40");
        // An answer of the other terminal reaches nobody.
        two.control.write_all(b"\x1b[?62c").unwrap();
        two.control.resize((21, 81)).unwrap();
        two.control.write_all(b"\r").unwrap();
        let seen = until(&mut two, "21 81");
        assert!(!seen.contains("62c"), "{seen:?}");
        drop(two);
        wait_for("the size of who is left", || {
            d.host.list()[0].size == (10, 40)
        });
    }

    #[test]
    fn stopping_ends_a_session_even_one_that_does_not_listen() {
        let d = daemon();
        let id = d.start("trap '' HUP; echo ready; while :; do sleep 1; done");
        let mut a = d.attach(&id, (10, 40));
        until(&mut a, "ready");
        d.client.stop(&id).unwrap();
        assert!(rest(&mut a).1.is_some_and(|code| code != 0));

        // One that never started, too.
        let id = d.start("exit 0");
        d.client.stop(&id).unwrap();
        assert_eq!(d.host.at_work(), []);
        let gone = d.client.stop("nothing").unwrap_err().to_string();
        assert!(gone.contains("no session `nothing`"), "{gone}");
    }

    #[test]
    fn a_prompt_is_pasted_once_where_text_goes_and_never_sent() {
        let d = daemon();
        // A dialog first: asks for pastes, hides the cursor, and takes a key.
        let mut start = sh("stty raw -echo; printf '\\033[?2004h\\033[?25ldialog'; \
             head -c 1 | od -An -c; printf '\\033[?25hinput'; \
             head -c 22 | od -An -tx1 -v | tr -d ' \\n'; \
             printf '\\033[?25l\\033[?25hmore'; head -c 1 | od -An -c; echo over; sleep 9");
        start.paste = Some("a\r\n\x1b[201~\rb\u{9b}c".into());
        let (info, _) = d.client.start(start).unwrap();
        let mut a = d.attach(&info.id, (10, 80));
        until(&mut a, "dialog");
        a.control.write_all(b"k").unwrap();
        let hex: String = b"\x1b[200~a\n[201~\nbc\x1b[201~"
            .iter()
            .fold(String::new(), |all, b| all + &format!("{b:02x}"));
        assert_eq!(hex.len(), 44);
        let seen = until(&mut a, "more");
        assert!(seen.contains('k') && seen.contains(&hex), "{seen:?}");
        a.control.write_all(b"z").unwrap();
        let seen = until(&mut a, "over");
        assert!(seen.contains('z'), "pasted again: {seen:?}");
    }

    #[test]
    fn what_cannot_start_says_why() {
        let d = daemon();
        let mut start = sh("");
        start.command = vec!["/no/such/agent".into()];
        let id = d.client.start(start.clone()).unwrap().0.id;
        let (said, code) = rest(&mut d.attach(&id, (10, 80)));
        assert!(said.contains("cannot start /no/such/agent"), "{said}");
        assert_eq!(code, Some(127));
        start.cwd = "/no/such/dir".into();
        let e = d.client.start(start).unwrap_err().to_string();
        assert_eq!(e, "/no/such/dir does not exist");
    }

    #[test]
    fn watching_tells_of_every_change() {
        let d = daemon();
        let (tx, rx) = std::sync::mpsc::channel();
        let client = d.client.clone();
        std::thread::spawn(move || client.watch(|list| tx.send(list).is_ok()));
        let next = || rx.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(next(), []);
        let id = d.start("read a");
        while next().is_empty() {}
        let _a = d.attach(&id, (10, 40));
        while !matches!(next()[0].state, State::Running { .. }) {}
        d.client.stop(&id).unwrap();
        while !next().is_empty() {}
    }

    #[test]
    fn a_screen_is_redrawn_with_its_lines_above_and_modes() {
        let (rows, cols) = size_of((5, 20));
        let mut was = vt100::Parser::new(rows, cols, 100);
        for i in 1..=30 {
            was.process(format!("\x1b[3{}m   line {i}\x1b[m\r\n", i % 8).as_bytes());
        }
        was.process("exactly twenty cells\r\n\x1b[1mwide 漢字\x1b[?2004h\x1b[2;3H".as_bytes());
        let mut again = vt100::Parser::new(rows, cols, 100);
        again.process(&redraw(was.screen_mut()));
        let (a, b) = (was.screen(), again.screen());
        assert_eq!(a.state_formatted(), b.state_formatted());
        assert_eq!(a.scrollback_len(), b.scrollback_len());
        for back in [1, 7, a.scrollback_len()] {
            was.screen_mut().set_scrollback(back);
            again.screen_mut().set_scrollback(back);
            assert_eq!(was.screen().contents(), again.screen().contents());
        }
        was.process(b"\x1b[?1049hfull");
        again.process(&redraw(was.screen_mut()));
        assert!(again.screen().alternate_screen());
        assert_eq!(again.screen().contents().trim(), "full");
    }

    #[test]
    fn answers_are_told_from_what_a_person_types() {
        for answer in [
            "[?62;22c",
            "[3;5R",
            "[0n",
            "[?2026;0$y",
            "[?1u",
            "]11;rgb:0/0/0",
            "P>|x",
            "[O",
        ] {
            assert!(automatic(format!("\x1b{answer}").as_bytes()), "{answer}");
        }
        for typed in [
            "a",
            "\x1b",
            "\x1b[A",
            "\x1bOA",
            "\x1b[13;2u",
            "\x1b[200~c",
            "\x1b[I",
            "\x1b]",
        ] {
            assert!(!automatic(typed.as_bytes()), "{typed:?}");
        }
    }

    #[test]
    fn a_step_starts_without_a_terminal_and_is_waited_for() {
        let d = daemon();
        let start = Start {
            at_once: true,
            ..sh("exit 3")
        };
        let info = d.host.start(start).unwrap();
        assert_eq!(d.host.wait(&info.id), Some(3));
        let start = Start {
            at_once: true,
            ..sh("echo one; echo 'two  '; echo; sleep 60")
        };
        let info = d.host.start(start).unwrap();
        assert!(matches!(info.state, State::Running { .. }));
        wait_for("its last line", || {
            d.host.latest(&info.id).as_deref() == Some("two")
        });
        assert_eq!(d.host.latest("nothing"), None);
        d.host.stop(&info.id).unwrap();
        assert!(d.host.wait(&info.id).is_some());
        assert_eq!(d.host.wait("nothing"), None);
    }
}
