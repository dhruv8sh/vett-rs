//! NDJSON framing.

use vett_protocol::framing::{FrameError, LineDecoder, decode_line, encode_line};
use vett_protocol::{ClientMsg, ServerMsg};

fn ping(n: u64) -> Vec<u8> {
    encode_line(&ClientMsg::Ping { nonce: n }, 1024).unwrap()
}

#[test]
fn encode_is_one_terminated_line() {
    let l = ping(1);
    assert_eq!(l, b"{\"type\":\"ping\",\"nonce\":1}\n");
}

#[test]
fn encode_enforces_max() {
    let m = ServerMsg::Event {
        kind: "x".repeat(100),
        payload: serde_json::Value::Null,
    };
    assert!(matches!(
        encode_line(&m, 50),
        Err(FrameError::TooLong { max: 50 })
    ));
    let exact = serde_json::to_vec(&m).unwrap().len();
    assert!(encode_line(&m, exact).is_ok());
}

#[test]
fn decode_line_tolerates_crlf_and_bare() {
    for raw in [
        &b"{\"type\":\"ping\",\"nonce\":2}\r\n"[..],
        b"{\"type\":\"ping\",\"nonce\":2}\n",
        b"{\"type\":\"ping\",\"nonce\":2}",
    ] {
        assert_eq!(
            decode_line::<ClientMsg>(raw, 1024).unwrap(),
            ClientMsg::Ping { nonce: 2 }
        );
    }
    assert!(matches!(
        decode_line::<ClientMsg>(b"{oops}\n", 1024),
        Err(FrameError::Json(_))
    ));
    assert!(matches!(
        decode_line::<ClientMsg>(&ping(3), 5),
        Err(FrameError::TooLong { .. })
    ));
}

#[test]
fn decoder_handles_split_and_batched_lines() {
    let mut all = ping(1);
    all.extend(ping(2));
    all.extend(b"\r\n\n  \n");
    all.extend(ping(3).iter().copied().take_while(|&b| b != b'\n'));
    all.extend(b"\r\n");
    // Feed one byte at a time.
    let mut d = LineDecoder::new(1024);
    let mut got = Vec::new();
    for b in &all {
        d.push(std::slice::from_ref(b));
        while let Some(m) = d.next_msg::<ClientMsg>() {
            got.push(m.unwrap());
        }
    }
    assert_eq!(
        got,
        (1..=3)
            .map(|n| ClientMsg::Ping { nonce: n })
            .collect::<Vec<_>>()
    );
    assert_eq!(d.pending(), 0);

    // All at once.
    let mut d = LineDecoder::new(1024);
    d.push(&all);
    let got: Vec<_> = std::iter::from_fn(|| d.next_msg::<ClientMsg>())
        .map(Result::unwrap)
        .collect();
    assert_eq!(got.len(), 3);
}

#[test]
fn decoder_partial_line_waits() {
    let l = ping(9);
    let mut d = LineDecoder::default();
    d.push(&l[..5]);
    assert!(d.next_msg::<ClientMsg>().is_none());
    d.push(&l[5..]);
    assert_eq!(
        d.next_msg::<ClientMsg>().unwrap().unwrap(),
        ClientMsg::Ping { nonce: 9 }
    );
}

#[test]
fn decoder_skips_overlong_line_and_recovers() {
    let max = 40;
    let mut d = LineDecoder::new(max);
    let long = format!("{{\"type\":\"event\",\"kind\":\"{}\"}}\n", "x".repeat(200));
    // In pieces, so the overflow is detected before the newline arrives.
    for chunk in long.as_bytes().chunks(30) {
        d.push(chunk);
        if let Some(r) = d.next_msg::<ClientMsg>() {
            assert!(matches!(r, Err(FrameError::TooLong { max: 40 })));
        }
    }
    assert!(d.pending() <= max + 1);
    d.push(&ping(5));
    assert_eq!(
        d.next_msg::<ClientMsg>().unwrap().unwrap(),
        ClientMsg::Ping { nonce: 5 }
    );
    assert!(d.next_msg::<ClientMsg>().is_none());

    // Overlong line arriving whole: reported once, next line fine.
    let mut d = LineDecoder::new(max);
    d.push(long.as_bytes());
    d.push(&ping(6));
    assert!(matches!(
        d.next_msg::<ClientMsg>(),
        Some(Err(FrameError::TooLong { .. }))
    ));
    assert_eq!(
        d.next_msg::<ClientMsg>().unwrap().unwrap(),
        ClientMsg::Ping { nonce: 6 }
    );
}

#[test]
fn decoder_bad_json_is_per_line() {
    let mut d = LineDecoder::new(1024);
    d.push(b"not json\n");
    d.push(&ping(1));
    assert!(matches!(
        d.next_msg::<ClientMsg>(),
        Some(Err(FrameError::Json(_)))
    ));
    assert_eq!(
        d.next_msg::<ClientMsg>().unwrap().unwrap(),
        ClientMsg::Ping { nonce: 1 }
    );
}

#[test]
fn crlf_line_at_exact_max_is_accepted() {
    let body = serde_json::to_vec(&ClientMsg::Ping { nonce: 1 }).unwrap();
    let mut d = LineDecoder::new(body.len());
    let mut line = body.clone();
    line.extend(b"\r\n");
    for b in &line {
        d.push(std::slice::from_ref(b));
        if let Some(r) = d.next_msg::<ClientMsg>() {
            assert_eq!(r.unwrap(), ClientMsg::Ping { nonce: 1 });
        }
    }
}
