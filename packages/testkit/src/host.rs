use std::io::{BufReader, PipeReader, PipeWriter, pipe};
use std::thread::JoinHandle;

use serde_json::{Value, json};
use vett_sdk::protocol::{
    Call, Declaration, Error, Message, Outcome, PROTOCOL_VERSION, ViewContext, read_message,
    write_message,
};
use vett_sdk::{Package, serve};

/// Answers the package's primitive calls.
pub type Primitives = Box<dyn FnMut(&str, &Value) -> Result<Value, Error> + Send>;

/// The host side of one running package.
pub struct FakeHost {
    out: Option<PipeWriter>,
    input: BufReader<PipeReader>,
    next: u64,
    primitives: Primitives,
    calls: Vec<(String, Value)>,
    declaration: Declaration,
    package: Option<JoinHandle<std::io::Result<()>>>,
    frames: u32,
}

impl FakeHost {
    /// Starts `package` and sends `init`.
    pub fn start(
        package: impl Package,
        primitives: impl FnMut(&str, &Value) -> Result<Value, Error> + Send + 'static,
    ) -> Self {
        let (to_package, out) = pipe().expect("pipe");
        let (input, from_package) = pipe().expect("pipe");
        let package =
            std::thread::spawn(move || serve(package, BufReader::new(to_package), from_package));
        let mut host = Self {
            out: Some(out),
            input: BufReader::new(input),
            next: 1,
            primitives: Box::new(primitives),
            calls: Vec::new(),
            declaration: Declaration::default(),
            package: Some(package),
            frames: 0,
        };
        let declared = host
            .request(Call::Init {
                protocol: PROTOCOL_VERSION,
                config: Value::Null,
            })
            .expect("init");
        host.declaration = serde_json::from_value(declared).expect("a declaration");
        host
    }

    /// A later time for each frame of a component.
    pub(crate) fn time(&mut self) -> f64 {
        self.frames += 1;
        f64::from(self.frames) * 0.05
    }

    pub fn declaration(&self) -> &Declaration {
        &self.declaration
    }

    /// Replaces what answers primitive calls.
    pub fn set_primitives(
        &mut self,
        primitives: impl FnMut(&str, &Value) -> Result<Value, Error> + Send + 'static,
    ) {
        self.primitives = Box::new(primitives);
    }

    /// The primitive calls made since the last take, in order.
    pub fn take_calls(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.calls)
    }

    fn send(&mut self, m: &Message) {
        write_message(self.out.as_mut().expect("running"), m).expect("write to the package");
    }

    /// Sends a request and serves the package's own requests until it is answered.
    pub fn request(&mut self, call: Call) -> Result<Value, Error> {
        let id = self.next;
        self.next += 1;
        self.send(&Message::Request {
            id,
            parent: None,
            call,
        });
        loop {
            let m = read_message(&mut self.input)
                .expect("read from the package")
                .expect("the package is running");
            match m {
                Message::Response { id: got, result } => {
                    assert_eq!(got, id, "an answer to another request");
                    return match result {
                        Outcome::Ok(v) => Ok(v),
                        Outcome::Err(e) => Err(e),
                    };
                }
                Message::Request {
                    id: theirs,
                    parent,
                    call,
                } => {
                    assert_eq!(parent, Some(id), "a callback names the request it serves");
                    let result = match call {
                        Call::Primitive { name, args } => {
                            let out = (self.primitives)(&name, &args);
                            self.calls.push((name, args));
                            out
                        }
                        other => {
                            self.calls
                                .push(("host".into(), serde_json::to_value(&other).expect("json")));
                            Ok(Value::Null)
                        }
                    };
                    let result = match result {
                        Ok(v) => Outcome::Ok(v),
                        Err(e) => Outcome::Err(e),
                    };
                    self.send(&Message::Response { id: theirs, result });
                }
            }
        }
    }

    /// The tab's rows.
    pub fn source(&mut self, tab: &str) -> Vec<Value> {
        let rows = self
            .request(Call::Source { tab: tab.into() })
            .unwrap_or_else(|e| panic!("source of {tab}: {e}"));
        serde_json::from_value(rows).expect("a list of rows")
    }

    pub fn summary(&mut self, tab: &str, rows: &[Value]) -> Value {
        self.request(Call::Summary {
            tab: tab.into(),
            rows: rows.to_vec(),
        })
        .unwrap_or_else(|e| panic!("summary of {tab}: {e}"))
    }

    pub fn action(
        &mut self,
        tab: &str,
        action: &str,
        rows: Vec<Value>,
        args: Value,
    ) -> Result<Value, Error> {
        self.request(Call::Action {
            tab: tab.into(),
            action: action.into(),
            rows,
            args,
            dry_run: false,
        })
    }

    pub fn render(&mut self, view: ViewContext) -> Value {
        self.request(Call::Render(view))
            .unwrap_or_else(|e| panic!("render: {e}"))
    }

    pub fn command(&mut self, command: &str, args: Value, view: ViewContext) -> Value {
        self.request(Call::Command {
            command: command.into(),
            args,
            view,
        })
        .unwrap_or_else(|e| panic!("command {command}: {e}"))
    }

    pub fn action_result(&mut self, view: ViewContext, result: Value) -> Value {
        self.request(Call::ActionResult { view, result })
            .unwrap_or_else(|e| panic!("action result: {e}"))
    }

    pub fn invoke(&mut self, function: &str, args: Value) -> Result<Value, Error> {
        self.request(Call::Invoke {
            function: function.into(),
            args,
        })
    }
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        // A failed test must not hang on a package that is waiting for an answer.
        if std::thread::panicking() {
            return;
        }
        let reply = self.request(Call::Shutdown);
        assert_eq!(reply, Ok(json!(null)));
        drop(self.out.take());
        if let Some(p) = self.package.take() {
            p.join().expect("the package thread").expect("serve");
        }
    }
}
