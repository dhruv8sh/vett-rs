//! A package for the host's tests: every behaviour the tests need, chosen by function name.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Declaration, Error, ViewContext};
use vett_sdk::{Host, Package, run};

#[derive(Default)]
struct Fixture {
    config: Mutex<Value>,
    name: String,
    events: Mutex<Vec<Value>>,
}

impl Package for Fixture {
    fn declare(&self, config: Value) -> Result<Declaration, Error> {
        if config["fail_init"] == true {
            return Err(Error::failed("told to fail"));
        }
        eprintln!("fixture {} starting", self.name);
        *self.config.lock().unwrap() = config.clone();
        let tab = format!("{}-tab", self.name);
        let mut tabs = serde_json::Map::new();
        let mut spec = json!({ "title": self.name });
        if config["phone"] == true {
            spec["surfaces"] = json!(["tui", "gui", "mobile"]);
        }
        if let Some(more) = config["more"].as_str() {
            tabs.insert(more.into(), spec.clone());
        }
        tabs.insert(tab.clone(), spec);
        Ok(Declaration {
            tabs,
            commands: vec![Command {
                tab,
                name: "go".into(),
                keys: vec!["x".into()],
                short: "go".into(),
                help: "go".into(),
                on_item: false,
                ..Command::default()
            }],
            events: vec!["task.*".into()],
            ..Declaration::default()
        })
    }

    fn source(&self, _host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        Ok(vec![
            json!({ "from": self.name, "pid": std::process::id() }),
        ])
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        Ok(json!({ "type": "text", "value": view.tab }))
    }

    fn command(
        &self,
        host: &Host,
        _command: &str,
        args: Value,
        _view: ViewContext,
    ) -> Result<Value, Error> {
        if let Some(primitive) = args["primitive"].as_str() {
            host.primitive(primitive, args["args"].clone())?;
        }
        Ok(json!({ "ran": true }))
    }

    fn action(
        &self,
        host: &Host,
        _tab: &str,
        action: &str,
        rows: Vec<Value>,
        _args: Value,
        dry_run: bool,
    ) -> Result<Value, Error> {
        host.primitive(action, json!({ "rows": rows, "dry_run": dry_run }))
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        match function {
            "echo" => Ok(json!({ "args": args, "config": *self.config.lock().unwrap() })),
            "pid" => Ok(json!(std::process::id())),
            "events" => Ok(json!(*self.events.lock().unwrap())),
            "sleep" => {
                std::thread::sleep(Duration::from_millis(args.as_u64().unwrap_or(0)));
                Ok(Value::Null)
            }
            "crash" => std::process::exit(3),
            "panic" => panic!("asked to panic"),
            "garbage" => {
                println!("this is not a message");
                std::thread::sleep(Duration::from_secs(60));
                Ok(Value::Null)
            }
            "primitive" => host.primitive(args["name"].as_str().unwrap_or(""), args.clone()),
            "call" => host.call(
                args["function"].as_str().unwrap_or(""),
                args["args"].clone(),
            ),
            // Calls itself through the daemon until the depth limit stops it.
            "recurse" => host.call(&format!("{}.recurse", self.name), Value::Null),
            "open" => host
                .open(args["tab"].as_str().unwrap_or(""), Some("go"), Value::Null)
                .map(|()| Value::Null),
            "invalidate" => host
                .invalidate(args.as_str().unwrap_or(""))
                .map(|()| Value::Null),
            // Uses the host after its request was answered.
            "later" => {
                let host = host.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    let result = host.primitive("late.call", Value::Null);
                    let code = result.map_or_else(|e| e.code, |_| "ok".into());
                    let _ = host.primitive("never", Value::Null);
                    std::fs::write("late", code).ok();
                });
                Ok(Value::Null)
            }
            other => Err(Error::new("unknown_method", other)),
        }
    }

    fn event(&self, host: &Host, kind: &str, payload: Value) -> Result<(), Error> {
        self.events
            .lock()
            .unwrap()
            .push(json!({ "kind": kind, "payload": payload }));
        if payload["primitive"] == true {
            host.primitive("from.event", Value::Null)?;
        }
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    run(Fixture {
        name: std::env::var("VETT_PACKAGE").unwrap_or_default(),
        ..Fixture::default()
    })
}
