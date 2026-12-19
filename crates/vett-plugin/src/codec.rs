//! LSP-style message framing: `Content-Length: N\r\n\r\n` followed by `N` bytes of JSON.
//!
//! The reader is strict: every header line ends in `\r\n`, `Content-Length` appears exactly
//! once and is plain decimal digits, the only other header accepted is `Content-Type`, and
//! a message larger than the configured limit is rejected before any body byte is read.
//! A clean end of stream between messages is `Ok(None)`; anywhere else it is an error.

use std::io;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// The default largest message, in bytes, either direction.
pub const DEFAULT_MAX_MESSAGE: usize = 8 * 1024 * 1024;

/// The longest header line accepted, `\r\n` included.
const MAX_HEADER_LINE: usize = 1024;

/// The most header lines accepted in one message.
const MAX_HEADERS: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    #[error("message of {len} bytes exceeds the {max}-byte limit")]
    TooLarge { len: usize, max: usize },
    #[error("message has no Content-Length header")]
    MissingLength,
    #[error("message has more than one Content-Length header")]
    DuplicateLength,
    #[error("Content-Length `{0}` is not a decimal byte count")]
    BadLength(String),
    #[error("malformed header: {0}")]
    BadHeader(String),
    #[error("header section is too long")]
    HeaderTooLong,
    #[error("stream ended inside a message")]
    UnexpectedEof,
}

/// Reads framed messages from a byte stream.
#[derive(Debug)]
pub struct FrameReader<R> {
    inner: BufReader<R>,
    max: usize,
    line: Vec<u8>,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    /// A reader that rejects messages larger than `max` bytes.
    pub fn new(inner: R, max: usize) -> Self {
        FrameReader {
            inner: BufReader::new(inner),
            max,
            line: Vec::with_capacity(64),
        }
    }

    /// The next message body, or `None` at a clean end of stream.
    ///
    /// Not cancel-safe: drive it from one task that does nothing else.
    pub async fn read_frame(&mut self) -> Result<Option<Vec<u8>>, CodecError> {
        let mut length = None;
        let mut headers = 0;
        loop {
            self.line.clear();
            let n = (&mut self.inner)
                .take(MAX_HEADER_LINE as u64)
                .read_until(b'\n', &mut self.line)
                .await?;
            if n == 0 {
                return if headers == 0 && length.is_none() {
                    Ok(None)
                } else {
                    Err(CodecError::UnexpectedEof)
                };
            }
            if !self.line.ends_with(b"\n") {
                return Err(if n >= MAX_HEADER_LINE {
                    CodecError::HeaderTooLong
                } else {
                    CodecError::UnexpectedEof
                });
            }
            let Some(line) = self.line.strip_suffix(b"\r\n") else {
                return Err(CodecError::BadHeader(
                    "header line does not end in CRLF".into(),
                ));
            };
            if line.is_empty() {
                break;
            }
            headers += 1;
            if headers > MAX_HEADERS {
                return Err(CodecError::HeaderTooLong);
            }
            let text = std::str::from_utf8(line)
                .map_err(|_| CodecError::BadHeader("header is not UTF-8".into()))?;
            let (name, value) = text
                .split_once(':')
                .ok_or_else(|| CodecError::BadHeader(format!("`{text}` has no `:`")))?;
            let value = value.trim_matches([' ', '\t']);
            if name.eq_ignore_ascii_case("content-length") {
                if length.is_some() {
                    return Err(CodecError::DuplicateLength);
                }
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(CodecError::BadLength(value.to_owned()));
                }
                let n: usize = value
                    .parse()
                    .map_err(|_| CodecError::BadLength(value.to_owned()))?;
                length = Some(n);
            } else if !name.eq_ignore_ascii_case("content-type") {
                return Err(CodecError::BadHeader(format!("unknown header `{name}`")));
            }
        }
        let len = length.ok_or(CodecError::MissingLength)?;
        if len > self.max {
            return Err(CodecError::TooLarge { len, max: self.max });
        }
        let mut body = vec![0; len];
        self.inner.read_exact(&mut body).await.map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                CodecError::UnexpectedEof
            } else {
                CodecError::Io(e)
            }
        })?;
        Ok(Some(body))
    }
}

/// Writes framed messages to a byte stream.
#[derive(Debug)]
pub struct FrameWriter<W> {
    inner: W,
    max: usize,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    /// A writer that refuses to send messages larger than `max` bytes.
    pub fn new(inner: W, max: usize) -> Self {
        FrameWriter { inner, max }
    }

    /// Writes one message and flushes.
    pub async fn write_frame(&mut self, body: &[u8]) -> Result<(), CodecError> {
        if body.len() > self.max {
            return Err(CodecError::TooLarge {
                len: body.len(),
                max: self.max,
            });
        }
        let header = format!("Content-Length: {}\r\n\r\n", body.len());
        self.inner.write_all(header.as_bytes()).await?;
        self.inner.write_all(body).await?;
        self.inner.flush().await?;
        Ok(())
    }

    /// Flushes and closes the stream (the peer sees end of input).
    pub async fn shutdown(&mut self) -> Result<(), CodecError> {
        self.inner.shutdown().await?;
        Ok(())
    }
}

/// One framed message as bytes.
pub fn encode(body: &[u8]) -> Vec<u8> {
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use proptest::prelude::*;
    use serde_json::Value;
    use tokio::io::ReadBuf;

    use super::*;

    /// Hands out its bytes in the given chunks, one chunk per read.
    struct Chunked {
        chunks: std::collections::VecDeque<Vec<u8>>,
    }

    impl Chunked {
        fn new(data: &[u8], cuts: &[usize]) -> Self {
            let mut chunks = std::collections::VecDeque::new();
            let mut start = 0;
            let mut cuts: Vec<usize> = cuts.iter().map(|c| (*c).min(data.len())).collect();
            cuts.sort_unstable();
            for c in cuts {
                if c > start {
                    chunks.push_back(data[start..c].to_vec());
                    start = c;
                }
            }
            if start < data.len() {
                chunks.push_back(data[start..].to_vec());
            }
            Chunked { chunks }
        }
    }

    impl AsyncRead for Chunked {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if let Some(mut c) = self.chunks.pop_front() {
                let n = c.len().min(buf.remaining());
                buf.put_slice(&c[..n]);
                if n < c.len() {
                    self.chunks.push_front(c.split_off(n));
                }
            }
            Poll::Ready(Ok(()))
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
    }

    async fn read_all(data: &[u8], cuts: &[usize], max: usize) -> Result<Vec<Vec<u8>>, CodecError> {
        let mut r = FrameReader::new(Chunked::new(data, cuts), max);
        let mut out = Vec::new();
        while let Some(m) = r.read_frame().await? {
            out.push(m);
        }
        Ok(out)
    }

    fn read_err(data: &[u8]) -> CodecError {
        rt().block_on(read_all(data, &[], 64)).unwrap_err()
    }

    #[test]
    fn reads_messages_back_to_back() {
        let mut data = encode(b"{}");
        data.extend(encode(b"[1,2]"));
        let got = rt().block_on(read_all(&data, &[], 64)).unwrap();
        assert_eq!(got, [b"{}".to_vec(), b"[1,2]".to_vec()]);
    }

    #[test]
    fn accepts_content_type_and_any_case() {
        let data = b"content-length:2\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}";
        let got = rt().block_on(read_all(data, &[], 64)).unwrap();
        assert_eq!(got, [b"{}".to_vec()]);
    }

    #[test]
    fn empty_stream_is_a_clean_end() {
        assert_eq!(
            rt().block_on(read_all(b"", &[], 64)).unwrap(),
            Vec::<Vec<u8>>::new()
        );
    }

    #[test]
    fn rejects_bad_framing() {
        assert!(matches!(read_err(b"\r\n{}"), CodecError::MissingLength));
        assert!(matches!(
            read_err(b"Content-Type: x\r\n\r\n{}"),
            CodecError::MissingLength
        ));
        assert!(matches!(
            read_err(b"Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}"),
            CodecError::DuplicateLength
        ));
        for bad in ["-1", "+2", "0x2", "", "2 2", "99999999999999999999999"] {
            let data = format!("Content-Length: {bad}\r\n\r\n{{}}");
            assert!(
                matches!(read_err(data.as_bytes()), CodecError::BadLength(_)),
                "{bad}"
            );
        }
        assert!(matches!(
            read_err(b"Content-Length: 2\n\n{}"),
            CodecError::BadHeader(_)
        ));
        assert!(matches!(
            read_err(b"hello world\r\n\r\n"),
            CodecError::BadHeader(_)
        ));
        assert!(matches!(
            read_err(b"X-Thing: 1\r\nContent-Length: 2\r\n\r\n{}"),
            CodecError::BadHeader(_)
        ));
        assert!(matches!(
            read_err(b"Content-Length: \xff\r\n\r\n"),
            CodecError::BadHeader(_)
        ));
        let long = format!("Content-Type: {}\r\n\r\n", "x".repeat(2000));
        assert!(matches!(
            read_err(long.as_bytes()),
            CodecError::HeaderTooLong
        ));
        let many = "Content-Type: x\r\n".repeat(20);
        assert!(matches!(
            read_err(many.as_bytes()),
            CodecError::HeaderTooLong
        ));
    }

    #[test]
    fn truncation_is_an_error() {
        assert!(matches!(
            read_err(b"Content-Len"),
            CodecError::UnexpectedEof
        ));
        assert!(matches!(
            read_err(b"Content-Length: 2\r\n"),
            CodecError::UnexpectedEof
        ));
        assert!(matches!(
            read_err(b"Content-Length: 5\r\n\r\n{}"),
            CodecError::UnexpectedEof
        ));
    }

    #[test]
    fn oversize_is_rejected_before_the_body() {
        // The body is absent: the limit must trip on the header alone.
        let e = read_err(b"Content-Length: 1000000000\r\n\r\n");
        assert!(matches!(
            e,
            CodecError::TooLarge {
                len: 1_000_000_000,
                max: 64
            }
        ));
    }

    #[test]
    fn writer_frames_and_enforces_the_limit() {
        rt().block_on(async {
            let mut buf = Vec::new();
            let mut w = FrameWriter::new(&mut buf, 4);
            w.write_frame(b"1234").await.unwrap();
            assert!(matches!(
                w.write_frame(b"12345").await,
                Err(CodecError::TooLarge { len: 5, max: 4 })
            ));
            assert_eq!(buf, b"Content-Length: 4\r\n\r\n1234");
        });
    }

    fn json() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(Value::from),
            any::<f64>()
                .prop_filter("finite", |f| f.is_finite())
                .prop_map(Value::from),
            ".*".prop_map(Value::String),
        ];
        leaf.prop_recursive(4, 64, 8, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
                prop::collection::btree_map(".*", inner, 0..8)
                    .prop_map(|m| Value::Object(m.into_iter().collect())),
            ]
        })
    }

    proptest! {
        #[test]
        fn round_trips_json_split_anywhere(
            bodies_of in prop::collection::vec(json(), 1..4),
            cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..12),
        ) {
            let bodies: Vec<Vec<u8>> = bodies_of.iter().map(|v| serde_json::to_vec(v).unwrap()).collect();
            let mut data = Vec::new();
            rt().block_on(async {
                let mut w = FrameWriter::new(&mut data, DEFAULT_MAX_MESSAGE);
                for b in &bodies {
                    w.write_frame(b).await.unwrap();
                }
            });
            let cuts: Vec<usize> = cuts.iter().map(|i| i.index(data.len() + 1)).collect();
            let got = rt().block_on(read_all(&data, &cuts, DEFAULT_MAX_MESSAGE)).unwrap();
            prop_assert_eq!(&got, &bodies);
            for b in &got {
                serde_json::from_slice::<Value>(b).unwrap();
            }
        }

        #[test]
        fn every_single_split_point_reads_the_same(value in json()) {
            let body = serde_json::to_vec(&value).unwrap();
            let data = encode(&body);
            let rt = rt();
            for cut in 0..=data.len() {
                let got = rt.block_on(read_all(&data, &[cut], DEFAULT_MAX_MESSAGE)).unwrap();
                prop_assert_eq!(&got, std::slice::from_ref(&body));
            }
            // One byte at a time as well.
            let all: Vec<usize> = (1..data.len()).collect();
            let got = rt.block_on(read_all(&data, &all, DEFAULT_MAX_MESSAGE)).unwrap();
            prop_assert_eq!(got, vec![body]);
        }

        #[test]
        fn arbitrary_bytes_never_panic(data in prop::collection::vec(any::<u8>(), 0..256)) {
            let _ = rt().block_on(read_all(&data, &[], 1024));
        }
    }
}
