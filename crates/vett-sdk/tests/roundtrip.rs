//! A package over real pipes: init, a primitive round trip, a panic, shutdown.

use std::io::{BufReader, pipe};
use std::thread;

use serde_json::{Value, json};
use vett_sdk::protocol::{
    Call, Declaration, Error, Message, Outcome, PROTOCOL_VERSION, read_message, write_message,
};
use vett_sdk::{Host, Package, serve};

struct Echo;

impl Package for Echo {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration::default())
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        assert!(function != "boom", "boom");
        host.primitive("x.y", args)
    }
}

#[test]
fn a_package_serves_requests_and_calls_back() {
    let (to_pkg, mut host_out) = pipe().unwrap();
    let (host_in, pkg_out) = pipe().unwrap();
    let package = thread::spawn(move || serve(Echo, BufReader::new(to_pkg), pkg_out));
    let mut input = BufReader::new(host_in);
    let mut send = |m: Message| write_message(&mut host_out, &m).unwrap();
    let request = |id, call| Message::Request {
        id,
        parent: None,
        call,
    };
    let mut next = || read_message(&mut input).unwrap().unwrap();

    send(request(
        1,
        Call::Init {
            protocol: PROTOCOL_VERSION,
            config: Value::Null,
        },
    ));
    let Message::Response {
        id: 1,
        result: Outcome::Ok(d),
    } = next()
    else {
        panic!("no declaration");
    };
    assert_eq!(d["protocol"], json!(PROTOCOL_VERSION));

    let invoke = |function: &str| Call::Invoke {
        function: function.into(),
        args: json!({ "n": 1 }),
    };
    send(request(2, invoke("go")));
    let Message::Request { id, parent, call } = next() else {
        panic!("no callback");
    };
    assert_eq!(parent, Some(2));
    assert_eq!(
        call,
        Call::Primitive {
            name: "x.y".into(),
            args: json!({ "n": 1 })
        }
    );
    send(Message::Response {
        id,
        result: Outcome::Ok(json!("done")),
    });
    assert_eq!(
        next(),
        Message::Response {
            id: 2,
            result: Outcome::Ok(json!("done"))
        }
    );

    send(request(3, invoke("boom")));
    assert!(matches!(
        next(),
        Message::Response { id: 3, result: Outcome::Err(e) } if e.code == "panic"
    ));

    send(request(4, Call::Shutdown));
    assert!(matches!(next(), Message::Response { id: 4, .. }));
    package.join().unwrap().unwrap();
}
