//! Thread-safe bounded ring-buffer trace tap and capture bundle persistence.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use vett_api::trace::{CAPTURE_VERSION, CaptureBundle, TraceEvent, TraceKind, TraceSource};

pub const DEFAULT_TRACE_CAPACITY: usize = 1024;

/// Recording to the JSONL stream stops (with a final "truncated" record) past this size.
pub const MAX_JSONL_BYTES: u64 = 32 * 1024 * 1024;
const JSONL_FLUSH_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug)]
struct TraceInner {
    capacity: usize,
    seq: u64,
    events: VecDeque<TraceEvent>,
    jsonl: Option<JsonlSink>,
}

#[derive(Debug)]
struct JsonlSink {
    out: BufWriter<File>,
    bytes: u64,
    last_flush: Instant,
}

impl JsonlSink {
    fn write_event(&mut self, ev: &TraceEvent) {
        if let Ok(line) = serde_json::to_string(ev) {
            if writeln!(self.out, "{line}").is_ok() {
                self.bytes += line.len() as u64 + 1;
            }
            if self.last_flush.elapsed() >= JSONL_FLUSH_EVERY {
                let _ = self.out.flush();
                self.last_flush = Instant::now();
            }
        }
    }
}

/// Shared, cloneable event tap for recording network, SSE, UI, and script activity.
#[derive(Debug, Clone)]
pub struct TraceTap {
    inner: Arc<Mutex<TraceInner>>,
}

impl Default for TraceTap {
    fn default() -> Self {
        Self::new(DEFAULT_TRACE_CAPACITY)
    }
}

impl TraceTap {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(TraceInner {
                capacity: capacity.max(1),
                seq: 0,
                events: VecDeque::with_capacity(capacity.min(1024)),
                jsonl: None,
            })),
        }
    }

    /// Streams every recorded event as one JSON line to `path` (created/appended).
    pub fn enable_jsonl(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path)?;
        let bytes = file.metadata().map_or(0, |m| m.len());
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.jsonl = Some(JsonlSink {
            out: BufWriter::new(file),
            bytes,
            last_flush: Instant::now(),
        });
        Ok(())
    }

    pub fn disable_jsonl(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut sink) = inner.jsonl.take() {
            let _ = sink.out.flush();
        }
    }

    /// Appends an event to the ring buffer (and optional JSONL stream), returning its sequence.
    pub fn record(&self, source: TraceSource, kind: TraceKind) -> u64 {
        let at_ms = now_ms();
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.seq += 1;
        let seq = inner.seq;
        let ev = TraceEvent {
            seq,
            at_ms,
            source,
            kind,
        };
        if let Some(sink) = inner.jsonl.as_mut() {
            if sink.bytes >= MAX_JSONL_BYTES {
                let note = TraceEvent {
                    seq,
                    at_ms,
                    source: TraceSource::Client,
                    kind: TraceKind::Error {
                        area: "trace".into(),
                        message: format!("truncated: {MAX_JSONL_BYTES} byte limit reached"),
                    },
                };
                sink.write_event(&note);
                let _ = sink.out.flush();
                inner.jsonl = None;
            } else {
                sink.write_event(&ev);
            }
        }
        if inner.events.len() >= inner.capacity {
            inner.events.pop_front();
        }
        inner.events.push_back(ev);
        seq
    }

    #[must_use]
    pub fn snapshot(&self) -> Vec<TraceEvent> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.events.iter().cloned().collect()
    }

    pub fn clear(&self) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.events.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.events.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Builds a [`CaptureBundle`] containing the current buffered trace and UI context.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn capture_bundle(
        &self,
        surface: impl Into<String>,
        note: Option<String>,
        active_tab: Option<String>,
        active_view: Option<String>,
        query: Option<String>,
        focused_projects: Vec<String>,
        screen_text: Option<String>,
        screenshot_path: Option<String>,
        state_summary: Value,
    ) -> CaptureBundle {
        CaptureBundle {
            version: CAPTURE_VERSION,
            created_at_ms: now_ms(),
            surface: surface.into(),
            note,
            active_tab,
            active_view,
            query,
            focused_projects,
            events: self.snapshot(),
            screen_text,
            screenshot_path,
            state_summary,
        }
    }
}

/// Persists `bundle` into `dir/capture-<timestamp>.json` (or `exact_path` when provided).
pub fn save_bundle(
    dir: &Path,
    exact_path: Option<&Path>,
    bundle: &CaptureBundle,
) -> std::io::Result<PathBuf> {
    let target = match exact_path {
        Some(p) => p.to_path_buf(),
        None => dir.join(format!("capture-{}.json", bundle.created_at_ms)),
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(bundle)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // Temp file in the same directory (created 0600), then an atomic rename.
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&json)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&target).map_err(|e| e.error)?;
    Ok(target)
}

#[must_use]
pub fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_oldest_and_saves_bundle() {
        let tap = TraceTap::new(2);
        tap.record(
            TraceSource::Client,
            TraceKind::Http {
                method: "GET".into(),
                path: "/v1/status".into(),
                status: Some(200),
                duration_ms: 4,
                error: None,
            },
        );
        tap.record(
            TraceSource::Tui,
            TraceKind::Input {
                surface: "tui".into(),
                input: "j".into(),
            },
        );
        tap.record(
            TraceSource::Tui,
            TraceKind::Error {
                area: "worktrees".into(),
                message: "boom".into(),
            },
        );
        let snap = tap.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].seq, 2);
        assert_eq!(snap[1].seq, 3);

        let dir = tempfile::tempdir().unwrap();
        let bundle = tap.capture_bundle(
            "tui",
            Some("test bug".into()),
            Some("pr-prep".into()),
            Some("prs".into()),
            None,
            vec![],
            Some("screen".into()),
            None,
            serde_json::json!({"ok": true}),
        );
        let saved = save_bundle(dir.path(), None, &bundle).unwrap();
        assert!(saved.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&saved).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    fn http(path: &str) -> TraceKind {
        TraceKind::Http {
            method: "GET".into(),
            path: path.into(),
            status: Some(200),
            duration_ms: 1,
            error: None,
        }
    }

    #[test]
    fn jsonl_is_private_buffered_and_flushed_on_disable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let tap = TraceTap::new(8);
        tap.enable_jsonl(&path).unwrap();
        tap.record(TraceSource::Client, http("/v1/a"));
        tap.disable_jsonl();
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn jsonl_stops_with_a_truncated_record_at_the_size_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let tap = TraceTap::new(8);
        tap.enable_jsonl(&path).unwrap();
        tap.inner.lock().unwrap().jsonl.as_mut().unwrap().bytes = MAX_JSONL_BYTES;
        tap.record(TraceSource::Client, http("/v1/a"));
        tap.record(TraceSource::Client, http("/v1/b"));
        tap.disable_jsonl();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("truncated"));
        assert_eq!(tap.len(), 2, "ring buffer keeps recording");
    }
}
