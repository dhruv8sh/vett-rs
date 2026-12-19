//! Newline-delimited JSON framing: one message per line.
//!
//! Lines end with `\n`; a trailing `\r` is tolerated on read. Blank lines are skipped. A
//! line longer than the limit (excluding its terminator) is an error: the encoder refuses
//! it, and the [`LineDecoder`] reports [`FrameError::TooLong`] once, discards the rest of
//! that line, and carries on with the next.

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Default maximum line length: 16 MiB.
pub const DEFAULT_MAX_LINE: usize = 16 * 1024 * 1024;

/// A framing failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FrameError {
    /// A line exceeded the limit.
    #[error("line exceeds {max} bytes")]
    TooLong {
        /// The limit.
        max: usize,
    },
    /// The line was not valid JSON for the type.
    #[error("bad message: {0}")]
    Json(#[from] serde_json::Error),
}

/// Encode `msg` as one line, newline included. Fails if the JSON exceeds `max` bytes.
pub fn encode_line<T: Serialize>(msg: &T, max: usize) -> Result<Vec<u8>, FrameError> {
    let mut buf = serde_json::to_vec(msg)?;
    if buf.len() > max {
        return Err(FrameError::TooLong { max });
    }
    buf.push(b'\n');
    Ok(buf)
}

/// Decode one line (with or without its `\n` / `\r\n` terminator).
pub fn decode_line<T: DeserializeOwned>(line: &[u8], max: usize) -> Result<T, FrameError> {
    let line = trim_eol(line);
    if line.len() > max {
        return Err(FrameError::TooLong { max });
    }
    Ok(serde_json::from_slice(line)?)
}

fn trim_eol(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Incremental decoder: feed bytes as they arrive, take messages as lines complete.
#[derive(Debug)]
pub struct LineDecoder {
    buf: Vec<u8>,
    max: usize,
    /// Inside an over-long line: drop bytes until the next newline.
    skipping: bool,
}

impl Default for LineDecoder {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_LINE)
    }
}

impl LineDecoder {
    /// A decoder with a line limit of `max` bytes (terminator excluded).
    pub fn new(max: usize) -> Self {
        LineDecoder {
            buf: Vec::new(),
            max,
            skipping: false,
        }
    }

    /// Append received bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Bytes held for an incomplete line.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }

    /// The next complete message, `None` if no complete line is buffered. Errors are
    /// per line: after one, call again for the following lines.
    pub fn next_msg<T: DeserializeOwned>(&mut self) -> Option<Result<T, FrameError>> {
        loop {
            let Some(nl) = self.buf.iter().position(|&b| b == b'\n') else {
                // `max + 1` leaves room for a `\r` before the newline.
                if !self.skipping && self.buf.len() > self.max + 1 {
                    self.buf.clear();
                    self.skipping = true;
                    return Some(Err(FrameError::TooLong { max: self.max }));
                }
                if self.skipping {
                    self.buf.clear();
                }
                return None;
            };
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            if std::mem::take(&mut self.skipping) {
                continue;
            }
            let body = trim_eol(&line);
            if body.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            return Some(decode_line(body, self.max));
        }
    }
}
