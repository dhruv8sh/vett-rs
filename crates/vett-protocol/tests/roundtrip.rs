//! Serde round-trips for every wire type, through JSON text and NDJSON framing.

mod common;

use common::*;
use proptest::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use vett_protocol::framing::{DEFAULT_MAX_LINE, decode_line, encode_line};

fn rt<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(v: &T) {
    let s = serde_json::to_string(v).unwrap();
    let back: T = serde_json::from_str(&s).unwrap_or_else(|e| panic!("{e}: {s}"));
    assert_eq!(&back, v, "json: {s}");
    let line = encode_line(v, DEFAULT_MAX_LINE).unwrap();
    assert_eq!(line.split(|&b| b == b'\n').count() - 1, 1, "one line");
    assert_eq!(&decode_line::<T>(&line, DEFAULT_MAX_LINE).unwrap(), v);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test] fn rt_value(v in value()) { rt(&v); }
    #[test] fn rt_column(v in column()) { rt(&v); }
    #[test] fn rt_row(v in row()) { rt(&v); }
    #[test] fn rt_snapshot(v in snapshot()) { rt(&v); }
    #[test] fn rt_row_op(v in row_op()) { rt(&v); }
    #[test] fn rt_delta(v in delta()) { rt(&v); }
    #[test] fn rt_hello(v in hello()) { rt(&v); }
    #[test] fn rt_welcome(v in welcome()) { rt(&v); }
    #[test] fn rt_surface(v in surface()) { rt(&v); }
    #[test] fn rt_outcome(v in outcome()) { rt(&v); }
    #[test] fn rt_action_request(v in action_request()) { rt(&v); }
    #[test] fn rt_tab_info(v in tab_info()) { rt(&v); }
    #[test] fn rt_diagnostic(v in diagnostic()) { rt(&v); }
    #[test] fn rt_error_code(v in error_code()) { rt(&v); }
    #[test] fn rt_client_msg(v in client_msg()) { rt(&v); }
    #[test] fn rt_server_msg(v in server_msg()) { rt(&v); }
}
