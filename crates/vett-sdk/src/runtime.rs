use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use serde_json::{Value, json};

use crate::frames::Frames;
use crate::protocol::{
    Call, Declaration, Error, Input, Message, Outcome, PROTOCOL_VERSION, ViewContext, read_message,
    write_message,
};

/// What a package implements. Only [`declare`](Package::declare) is required.
pub trait Package: Send + Sync + 'static {
    fn declare(&self, config: Value) -> Result<Declaration, Error>;

    fn source(&self, _host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        Err(unknown(format!("tab `{tab}` has no source")))
    }

    /// See [`Call::Summary`].
    fn summary(&self, _host: &Host, _tab: &str, _rows: Vec<Value>) -> Result<Value, Error> {
        Ok(Value::Null)
    }

    fn action(
        &self,
        _host: &Host,
        _tab: &str,
        action: &str,
        _rows: Vec<Value>,
        _args: Value,
        _dry_run: bool,
    ) -> Result<Value, Error> {
        Err(unknown(format!("no action `{action}`")))
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        Err(unknown(format!("tab `{}` has no view", view.tab)))
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        _args: Value,
        _view: ViewContext,
    ) -> Result<Value, Error> {
        Err(unknown(format!("no command `{command}`")))
    }

    /// See [`Call::ActionResult`].
    fn action_result(
        &self,
        _host: &Host,
        _view: ViewContext,
        _result: Value,
    ) -> Result<Value, Error> {
        Ok(json!({}))
    }

    fn input(&self, _host: &Host, _view: ViewContext, _input: Input) -> Result<Value, Error> {
        Ok(json!({}))
    }

    /// Draws component `id` of the page `view` on the desktop, and answers with effects as a
    /// command does (`null` for none). It is called for every frame, also of pointer moves,
    /// so it must not wait for anything: read `view`, and leave the rest to commands.
    ///
    /// egui keeps scroll positions, open menus and text cursors for as long as the
    /// component shows. What must outlast the package belongs in `view.state`.
    #[cfg(feature = "egui")]
    fn component(
        &self,
        _host: &Host,
        id: &str,
        _view: &ViewContext,
        _ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        Err(crate::frames::nothing(id, "the desktop"))
    }

    /// Draws component `id` of the page `view` in the terminal: see
    /// [`tui::Cells`](crate::tui::Cells), and `component` for what holds for both.
    #[cfg(feature = "ratatui")]
    fn cells(
        &self,
        _host: &Host,
        id: &str,
        _view: &ViewContext,
        _cells: &mut crate::tui::Cells<'_>,
    ) -> Result<Value, Error> {
        Err(crate::frames::nothing(id, "the terminal"))
    }

    fn invoke(&self, _host: &Host, function: &str, _args: Value) -> Result<Value, Error> {
        Err(unknown(format!("no function `{function}`")))
    }

    fn event(&self, _host: &Host, _kind: &str, _payload: Value) -> Result<(), Error> {
        Ok(())
    }
}

fn unknown(message: String) -> Error {
    Error::new("unknown_method", message)
}

pub(crate) type Writer = Arc<Mutex<Box<dyn Write + Send>>>;
pub(crate) type Pending = Arc<Mutex<Option<HashMap<u64, Sender<Outcome>>>>>;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The way back to vett, scoped to the request being served.
#[derive(Clone)]
pub struct Host {
    out: Writer,
    pending: Pending,
    next: Arc<AtomicU64>,
    parent: u64,
}

impl Host {
    pub(crate) fn new(out: Writer, pending: Pending, next: Arc<AtomicU64>, parent: u64) -> Self {
        Self {
            out,
            pending,
            next,
            parent,
        }
    }

    fn request(&self, call: Call) -> Result<Value, Error> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        match lock(&self.pending).as_mut() {
            Some(p) => p.insert(id, tx),
            None => return Err(closed()),
        };
        let message = Message::Request {
            id,
            parent: Some(self.parent),
            call,
        };
        if let Err(e) = write_message(&mut *lock(&self.out), &message) {
            if let Some(p) = lock(&self.pending).as_mut() {
                p.remove(&id);
            }
            return Err(Error::new("io", e.to_string()));
        }
        match rx.recv() {
            Ok(Outcome::Ok(v)) => Ok(v),
            Ok(Outcome::Err(e)) => Err(e),
            Err(_) => Err(closed()),
        }
    }

    /// Runs a vett primitive, e.g. `review.post`.
    pub fn primitive(&self, name: &str, args: Value) -> Result<Value, Error> {
        self.request(Call::Primitive {
            name: name.into(),
            args,
        })
    }

    /// Calls another package's exported function, `package.function`.
    pub fn call(&self, function: &str, args: Value) -> Result<Value, Error> {
        self.request(Call::Call {
            function: function.into(),
            args,
        })
    }

    /// Shows `tab` and runs its `command` there.
    pub fn open(&self, tab: &str, command: Option<&str>, args: Value) -> Result<(), Error> {
        self.request(Call::Open {
            tab: tab.into(),
            command: command.map(Into::into),
            args,
        })
        .map(drop)
    }

    pub fn invalidate(&self, tab: &str) -> Result<(), Error> {
        self.request(Call::Invalidate { tab: tab.into() }).map(drop)
    }
}

fn closed() -> Error {
    Error::new("closed", "vett closed the connection")
}

/// Serves `package` on stdin and stdout until vett shuts it down.
pub fn run(package: impl Package) -> io::Result<()> {
    serve(package, BufReader::new(io::stdin()), io::stdout())
}

/// [`run`] on any pair of streams.
pub fn serve(
    package: impl Package,
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
) -> io::Result<()> {
    let package = Arc::new(package);
    let frames = Arc::new(Frames::default());
    let out: Writer = Arc::new(Mutex::new(Box::new(output)));
    let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
    let next = Arc::new(AtomicU64::new(1));
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();

    let result = loop {
        match read_message(&mut input) {
            Ok(Some(Message::Response { id, result })) => {
                let waiter = lock(&pending).as_mut().and_then(|p| p.remove(&id));
                if let Some(tx) = waiter {
                    // The waiter only goes away if its thread panicked.
                    drop(tx.send(result));
                }
            }
            Ok(Some(Message::Request { id, call, .. })) => {
                if call == Call::Shutdown {
                    let reply = Message::Response {
                        id,
                        result: Outcome::Ok(Value::Null),
                    };
                    break write_message(&mut *lock(&out), &reply);
                }
                let package = Arc::clone(&package);
                let frames = Arc::clone(&frames);
                let host = Host::new(
                    Arc::clone(&out),
                    Arc::clone(&pending),
                    Arc::clone(&next),
                    id,
                );
                workers.retain(|w| !w.is_finished());
                workers.push(thread::spawn(move || {
                    answer(&*package, &frames, &host, id, call);
                }));
            }
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };

    // Wakes every thread still waiting on the host, so the joins below return.
    lock(&pending).take();
    for w in workers {
        drop(w.join());
    }
    result
}

fn answer(package: &impl Package, frames: &Frames, host: &Host, id: u64, call: Call) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        dispatch(package, frames, host, call)
    }))
    .unwrap_or_else(|_| Err(Error::new("panic", "the package panicked; see its log")));
    let reply = Message::Response {
        id,
        result: match result {
            Ok(v) => Outcome::Ok(v),
            Err(e) => Outcome::Err(e),
        },
    };
    if let Err(e) = write_message(&mut *lock(&host.out), &reply) {
        eprintln!("cannot answer request {id}: {e}");
    }
}

fn dispatch(
    package: &impl Package,
    frames: &Frames,
    host: &Host,
    call: Call,
) -> Result<Value, Error> {
    match call {
        Call::Init { protocol, config } => {
            if protocol != PROTOCOL_VERSION {
                return Err(Error::new(
                    "protocol",
                    format!("vett speaks protocol {protocol}, this package {PROTOCOL_VERSION}"),
                ));
            }
            let mut d = package.declare(config)?;
            d.protocol = PROTOCOL_VERSION;
            serde_json::to_value(d).map_err(|e| Error::failed(e.to_string()))
        }
        Call::Source { tab } => package.source(host, &tab).map(Value::Array),
        Call::Summary { tab, rows } => package.summary(host, &tab, rows),
        Call::ActionResult { view, result } => package.action_result(host, view, result),
        Call::Action {
            tab,
            action,
            rows,
            args,
            dry_run,
        } => package.action(host, &tab, &action, rows, args, dry_run),
        Call::Render(view) => package.render(host, view),
        Call::Frame(req) => {
            let reply = frames.draw(package, host, *req)?;
            serde_json::to_value(reply).map_err(|e| Error::failed(e.to_string()))
        }
        Call::Command {
            command,
            args,
            view,
        } => package.command(host, &command, args, view),
        Call::Input { view, input } => package.input(host, view, input),
        Call::Invoke { function, args } => package.invoke(host, &function, args),
        Call::Event { kind, payload } => package.event(host, &kind, payload).map(|()| Value::Null),
        Call::Shutdown
        | Call::Primitive { .. }
        | Call::Call { .. }
        | Call::Open { .. }
        | Call::Invalidate { .. } => Err(Error::new("bad_request", "not a request to a package")),
    }
}
