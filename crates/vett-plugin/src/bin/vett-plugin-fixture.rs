//! A plugin for vett-plugin's tests, with misbehaviours chosen by `key=value` arguments.
//! Written against the protocol directly (blocking I/O, a thread per call), independent of
//! the host's codec, so the tests exercise both sides of the wire.
//!
//! Arguments:
//! - `init=<variant>`: how to answer `initialize`: `ok` (default), `bad_name`, `dup`,
//!   `no_doc`, `no_preview`, `bad_cap`, `bad_effect`, `bad_protocol`, `error`, `no_reply`,
//!   `exit`, `malformed`, `garbage`, `extra_method`.
//! - `exit_after_init_ms=<n>`: exit `n` ms after answering `initialize`.
//! - `record=<path>`: append `shutdown`, `exit`, `cancel` and `live:<method>` lines there.
//! - `ignore_shutdown`: never answer `shutdown` and ignore `exit`.
//! - `marker=<path>`, `then=<variant>`: the first process creates `path`; later processes
//!   (restarts) find it and answer `initialize` with `then` instead of `init`.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

#[derive(Default)]
struct Opts {
    init: String,
    exit_after_init_ms: Option<u64>,
    record: Option<String>,
    ignore_shutdown: bool,
    marker: Option<String>,
    then: Option<String>,
}

type Out = Arc<Mutex<io::Stdout>>;

fn main() {
    let mut opts = Opts {
        init: "ok".into(),
        ..Opts::default()
    };
    for a in std::env::args().skip(1) {
        match a.split_once('=') {
            Some(("init", v)) => opts.init = v.into(),
            Some(("exit_after_init_ms", v)) => opts.exit_after_init_ms = v.parse().ok(),
            Some(("record", v)) => opts.record = Some(v.into()),
            Some(("marker", v)) => opts.marker = Some(v.into()),
            Some(("then", v)) => opts.then = Some(v.into()),
            None if a == "ignore_shutdown" => opts.ignore_shutdown = true,
            _ => panic!("unknown argument {a}"),
        }
    }
    if let (Some(marker), Some(then)) = (&opts.marker, &opts.then) {
        if std::path::Path::new(marker).exists() {
            opts.init.clone_from(then);
        } else {
            std::fs::write(marker, b"").unwrap();
        }
    }
    let opts = Arc::new(opts);
    let out: Out = Arc::new(Mutex::new(io::stdout()));
    let asks: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
    let mut input = BufReader::new(io::stdin().lock());
    while let Some(msg) = read_msg(&mut input) {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        match msg.get("method").and_then(Value::as_str) {
            Some("initialize") => initialize(&opts, &out, &id),
            Some("call") => {
                let (opts, out, asks) = (Arc::clone(&opts), Arc::clone(&out), Arc::clone(&asks));
                std::thread::spawn(move || call(&opts, &out, &asks, &id, &msg["params"]));
            }
            Some("shutdown") => {
                record(&opts, "shutdown");
                if !opts.ignore_shutdown {
                    send(&out, &json!({"jsonrpc":"2.0","id":id,"result":null}));
                }
            }
            Some("exit") => {
                record(&opts, "exit");
                if !opts.ignore_shutdown {
                    std::process::exit(0);
                }
            }
            Some("cancel") => record(&opts, "cancel"),
            Some(_) => {}
            None => {
                // A response to one of our `ask` requests: answer the waiting call with it.
                let key = id.as_str().unwrap_or_default().to_owned();
                let call_id = asks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
                if let Some(call_id) = call_id {
                    send(
                        &out,
                        &json!({"jsonrpc":"2.0","id":call_id,"result":{"host_error":msg["error"]}}),
                    );
                }
            }
        }
    }
    if opts.ignore_shutdown {
        // Simulate a plugin that hangs even after its input closes.
        std::thread::sleep(Duration::from_secs(600));
    }
}

fn read_msg(r: &mut impl BufRead) -> Option<Value> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; len?];
    r.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn send_raw(out: &Out, bytes: &[u8]) {
    let mut o = out.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = o.write_all(bytes);
    let _ = o.flush();
}

fn send(out: &Out, v: &Value) {
    let body = serde_json::to_vec(v).unwrap();
    let mut msg = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    msg.extend(body);
    send_raw(out, &msg);
}

fn record(opts: &Opts, line: &str) {
    if let Some(path) = &opts.record {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }
}

fn m(name: &str, effect: &str, caps: &[&str], preview: bool) -> Value {
    json!({
        "name": name, "doc": format!("The {name} method."), "effect": effect, "caps": caps,
        "args_type": "any", "ret_type": "any", "preview": preview,
    })
}

fn methods() -> Vec<Value> {
    let mut v = vec![m("put", "write", &["fs_write"], true)];
    v.push(m("wipe", "destructive", &["fs_write"], true));
    for read in [
        "echo",
        "sleep",
        "fail",
        "env",
        "die",
        "log",
        "garbage",
        "huge",
        "ask",
        "spawn_child",
    ] {
        v.push(m(read, "read", &[], false));
    }
    v
}

fn initialize(opts: &Opts, out: &Out, id: &Value) {
    let mut ms = methods();
    let mut result = json!({"name": "fixture", "version": "1.0.0", "protocol": 1});
    match opts.init.as_str() {
        "ok" => {}
        "bad_name" => ms.push(m("Bad-Name", "read", &[], false)),
        "dup" => ms.push(m("echo", "read", &[], false)),
        "no_doc" => ms[0]["doc"] = json!(""),
        "no_preview" => ms[0]["preview"] = json!(false),
        "bad_cap" => ms[0]["caps"] = json!(["teleport"]),
        "bad_effect" => ms[0]["effect"] = json!("explode"),
        "bad_protocol" => result["protocol"] = json!(2),
        "extra_method" => ms.push(m("extra", "read", &[], false)),
        "error" => {
            send(
                out,
                &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"not today"}}),
            );
            return;
        }
        "no_reply" => return,
        "exit" => {
            eprintln!("boom on init");
            std::process::exit(3);
        }
        "malformed" => {
            send(
                out,
                &json!({"jsonrpc":"2.0","id":id,"result":"not an object"}),
            );
            return;
        }
        "garbage" => {
            send_raw(out, b"hello there\r\n\r\n");
            return;
        }
        other => panic!("unknown init variant {other}"),
    }
    result["methods"] = Value::Array(ms);
    send(out, &json!({"jsonrpc":"2.0","id":id,"result":result}));
    if let Some(ms) = opts.exit_after_init_ms {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            eprintln!("exiting after init");
            std::process::exit(9);
        });
    }
}

fn call(opts: &Opts, out: &Out, asks: &Mutex<HashMap<String, Value>>, id: &Value, params: &Value) {
    let method = params["method"].as_str().unwrap_or_default();
    let args = &params["args"];
    let preview = params["preview"].as_bool().unwrap_or(false);
    let ok = |result: Value| send(out, &json!({"jsonrpc":"2.0","id":id,"result":result}));
    match method {
        "echo" => ok(json!({
            "args": args, "preview": preview, "dry_run": params["dry_run"],
            "caller": params["caller"], "trace": params["trace"],
        })),
        "sleep" => {
            let ms = args["ms"].as_u64().unwrap_or(0);
            std::thread::sleep(Duration::from_millis(ms));
            ok(json!(ms));
        }
        "put" | "wipe" => {
            if !preview {
                record(opts, &format!("live:{method}"));
            }
            ok(json!({"preview": preview, "dry_run": params["dry_run"], "args": args}));
        }
        "fail" => {
            let mut err = json!({
                "code": args.get("code").cloned().unwrap_or(json!(-32000)),
                "message": args.get("message").cloned().unwrap_or(json!("it failed")),
            });
            if let Some(d) = args.get("data") {
                err["data"] = d.clone();
            }
            send(out, &json!({"jsonrpc":"2.0","id":id,"error":err}));
        }
        "env" => ok(Value::Object(
            std::env::vars()
                .map(|(k, v)| (k, Value::String(v)))
                .collect(),
        )),
        "die" => {
            eprintln!("dying on request");
            std::process::exit(7);
        }
        "log" => {
            send(
                out,
                &json!({"jsonrpc":"2.0","method":"log","params":{"level":"warn","message":"hello from the fixture"}}),
            );
            ok(json!(true));
        }
        "garbage" => send_raw(out, b"this is not a header\r\n\r\n"),
        "huge" => send_raw(out, b"Content-Length: 999999999999\r\n\r\n"),
        "spawn_child" => {
            // A helper the plugin forks: must die with the plugin's process group.
            let mut child = std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .unwrap();
            ok(json!(child.id()));
            let _ = child.wait();
        }
        "ask" => {
            let key = format!("ask-{id}");
            asks.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key.clone(), id.clone());
            send(
                out,
                &json!({"jsonrpc":"2.0","id":key,"method":"vett.secret"}),
            );
        }
        other => send(
            out,
            &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("no method {other}")}}),
        ),
    }
}
