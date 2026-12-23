//! Raw mode + alternate screen + mouse capture, always restored: on drop, on panic, and
//! around suspended commands (an `$EDITOR` gets the plain terminal, mouse included).

use std::io::{self, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};
use std::thread::ThreadId;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

pub type Term = Terminal<CrosstermBackend<Stdout>>;

/// Whether the terminal is currently in TUI mode (so restoring twice is harmless).
static ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK: Once = Once::new();
/// The thread that owns the TUI (runs the event loop). A panic elsewhere (a spawned effect
/// task, caught by tokio and reported in the status line) must not restore the terminal
/// while the TUI keeps running.
static OWNER: Mutex<Option<ThreadId>> = Mutex::new(None);

fn is_owner_thread() -> bool {
    let owner = *OWNER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    owner.is_none_or(|id| id == std::thread::current().id())
}

fn enter() -> io::Result<()> {
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    // Focus reports tell when the pointer has likely left the terminal (no mouse event does).
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableFocusChange,
        Hide
    )
}

/// Leaves TUI mode if active. Safe to call any number of times, from any thread.
pub fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(
            io::stdout(),
            DisableFocusChange,
            DisableMouseCapture,
            LeaveAlternateScreen,
            Show
        );
        let _ = disable_raw_mode();
    }
}

/// Adds a crash to the file at `log`.
fn note_crash(log: &std::path::Path, what: &str) -> io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let version = env!("CARGO_PKG_VERSION");
    writeln!(file, "{} vett {version}\n{what}\n", jiff::Timestamp::now())
}

/// On the TUI's own thread: restores the terminal before the previous panic hook prints the
/// message. On other threads while the TUI is up: stays silent (printing would garble the
/// screen); the runtime reports such panics in the status line.
fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !is_owner_thread() && ACTIVE.load(Ordering::SeqCst) {
                return;
            }
            restore();
            previous(info);
            // The message is easily lost with the terminal's screen.
            let trace = std::backtrace::Backtrace::force_capture();
            if let Ok(paths) = vett_paths::Paths::resolve() {
                let log = paths.log_dir().join("tui-crash.log");
                if note_crash(&log, &format!("{info}\n{trace}")).is_ok() {
                    eprintln!("vett: written to {}", log.display());
                }
            }
        }));
    });
}

/// Owns the TUI terminal; dropping it restores the user's terminal.
pub struct TerminalGuard {
    pub terminal: Term,
}

impl TerminalGuard {
    pub fn new() -> io::Result<Self> {
        *OWNER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::thread::current().id());
        install_panic_hook();
        if let Err(e) = enter() {
            restore();
            return Err(e);
        }
        match Terminal::new(CrosstermBackend::new(io::stdout())) {
            Ok(terminal) => Ok(Self { terminal }),
            Err(e) => {
                restore();
                Err(e)
            }
        }
    }

    /// Hands the real terminal back (for an editor or other interactive command).
    pub fn suspend(&mut self) {
        restore();
    }

    /// Takes the terminal again after [`suspend`](Self::suspend) and redraws from scratch.
    pub fn resume(&mut self) -> io::Result<()> {
        enter()?;
        self.terminal.clear()
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore();
        *OWNER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn crashes_add_up_in_their_log() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("logs/tui-crash.log");
        for what in ["first at a.rs:1", "second at b.rs:2"] {
            super::note_crash(&log, what).unwrap();
        }
        let text = std::fs::read_to_string(log).unwrap();
        assert!(text.contains("first at a.rs:1") && text.contains("second at b.rs:2"));
    }
}
