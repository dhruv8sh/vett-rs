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

    /// Replaces the newest event's kind with `kind` when `matches` accepts the current one
    /// (coalescing keystrokes into one text event); otherwise records `kind` as new.
    pub fn record_or_update_last(
        &self,
        source: TraceSource,
        kind: TraceKind,
        matches: impl Fn(&TraceKind) -> bool,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(last) = inner.events.back_mut()
                && matches(&last.kind)
            {
                last.kind = kind;
                return;
            }
        }
        self.record(source, kind);
    }

    /// The newest event's kind.
    #[must_use]
    pub fn last_kind(&self) -> Option<TraceKind> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.events.back().map(|e| e.kind.clone())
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
        let events = self.snapshot();
        let steps = vett_api::trace::steps::derive_steps(&events);
        CaptureBundle {
            version: CAPTURE_VERSION,
            created_at_ms: now_ms(),
            surface: surface.into(),
            note,
            active_tab,
            active_view,
            query,
            focused_projects,
            events,
            steps,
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

// ---- browsing saved bundles ----

/// What a bundle listing needs; the (large) event bodies are skipped while reading.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CaptureSummary {
    pub name: String,
    pub path: PathBuf,
    pub created_at_ms: u64,
    pub created: String,
    pub surface: String,
    pub note: Option<String>,
    pub active_tab: Option<String>,
    pub events: usize,
    /// Reproduction steps the bundle holds (0 for bundles saved before they existed).
    pub steps: usize,
    pub size_bytes: u64,
}

#[derive(serde::Deserialize)]
struct CaptureHeader {
    created_at_ms: u64,
    #[serde(default)]
    surface: String,
    note: Option<String>,
    active_tab: Option<String>,
    #[serde(default)]
    events: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    steps: Vec<serde::de::IgnoredAny>,
}

/// A bundle read in full: its summary, its text and the event kinds it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedCapture {
    pub summary: CaptureSummary,
    /// The file's pretty JSON, as saved.
    pub json: String,
    /// Count of events per `kind`.
    pub event_counts: std::collections::BTreeMap<String, usize>,
    /// The bundle's reproduction steps (empty for bundles saved before they existed).
    pub steps: Vec<String>,
}

/// Local `YYYY-MM-DD HH:MM:SS` of `ms` since the epoch (`?` when out of range).
#[must_use]
pub fn human_time(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map_or_else(
            || "?".to_string(),
            |ts| {
                ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M:%S")
                    .to_string()
            },
        )
}

/// `1.5 KB` style size.
#[must_use]
pub fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{}.{} MB", bytes >> 20, ((bytes % (1 << 20)) * 10) >> 20)
    } else if bytes >= 1024 {
        format!("{}.{} KB", bytes >> 10, ((bytes % 1024) * 10) >> 10)
    } else {
        format!("{bytes} B")
    }
}

fn summarize(path: &Path, bytes: &[u8]) -> Result<CaptureSummary, String> {
    let h: CaptureHeader = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Ok(CaptureSummary {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path: path.to_path_buf(),
        created_at_ms: h.created_at_ms,
        created: human_time(h.created_at_ms),
        surface: h.surface,
        note: h.note,
        active_tab: h.active_tab,
        events: h.events.len(),
        steps: h.steps.len(),
        size_bytes: bytes.len() as u64,
    })
}

/// All bundles in `dir`, newest first, and the files skipped (path, why) because they could
/// not be read or parsed.
#[must_use]
pub fn scan_captures(dir: &Path) -> (Vec<CaptureSummary>, Vec<(PathBuf, String)>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return (Vec::new(), Vec::new());
    };
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    for item in rd.flatten() {
        let path = item.path();
        let is_bundle = path.extension().is_some_and(|e| e == "json")
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("capture-"));
        if !is_bundle {
            continue;
        }
        match fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|b| summarize(&path, &b))
        {
            Ok(s) => ok.push(s),
            Err(e) => bad.push((path, e)),
        }
    }
    ok.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.name.cmp(&a.name))
    });
    (ok, bad)
}

/// The readable bundles in `dir`, newest first (invalid files are skipped).
#[must_use]
pub fn list_captures(dir: &Path) -> Vec<CaptureSummary> {
    scan_captures(dir).0
}

/// Reads and validates one bundle.
pub fn load_capture(path: &Path) -> Result<LoadedCapture, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let summary = summarize(path, &bytes)
        .map_err(|e| format!("{} is not a valid capture: {e}", path.display()))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let mut event_counts = std::collections::BTreeMap::new();
    for ev in value["events"].as_array().into_iter().flatten() {
        let kind = ev["kind"].as_str().unwrap_or("unknown");
        *event_counts.entry(kind.to_string()).or_default() += 1;
    }
    let json = String::from_utf8_lossy(&bytes).into_owned();
    let steps = serde_json::from_value(value["steps"].clone()).unwrap_or_default();
    Ok(LoadedCapture {
        summary,
        json,
        event_counts,
        steps,
    })
}

/// Deletes one bundle file (only `capture-*.json` names).
pub fn delete_capture(path: &Path) -> std::io::Result<()> {
    let ok = path.extension().is_some_and(|e| e == "json")
        && path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("capture-"));
    if !ok {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a capture bundle",
        ));
    }
    fs::remove_file(path)
}

/// Most JSON bytes a model prompt carries.
pub const MODEL_PROMPT_MAX_JSON: usize = 200 * 1024;

/// "\nSteps to reproduce:\n1. ..." from the bundle's `steps` (empty when it has none).
fn steps_block(json: &str) -> String {
    let steps: Vec<String> = serde_json::from_str::<Value>(json)
        .ok()
        .and_then(|v| serde_json::from_value(v["steps"].clone()).ok())
        .unwrap_or_default();
    if steps.is_empty() {
        return String::new();
    }
    let list: Vec<String> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}. {s}", i + 1))
        .collect();
    format!(
        "\nSteps to reproduce (derived from the trace; try `vett capture repro` to minimize):\n{}\n",
        list.join("\n")
    )
}

/// A ready-to-paste prompt for a model: note, path and the bundle's JSON (cut at
/// [`MODEL_PROMPT_MAX_JSON`] with a marker).
#[must_use]
pub fn model_prompt(note: Option<&str>, path: &Path, json: &str) -> String {
    let mut body = json;
    let mut marker = "";
    if body.len() > MODEL_PROMPT_MAX_JSON {
        let mut end = MODEL_PROMPT_MAX_JSON;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body = &body[..end];
        marker = "\n... [truncated: open the path above for the full bundle]";
    }
    let steps = steps_block(json);
    format!(
        "Here is a vett bug report captured with `!`. Note: {}. Path: {}.{steps} Contents:\n```json\n{body}{marker}\n```",
        note.filter(|n| !n.is_empty()).unwrap_or("(none)"),
        path.display()
    )
}

/// The command that opens `path` with the default app, or (`reveal`) shows it in the file
/// manager (macOS `open -R`; elsewhere the parent directory).
#[must_use]
pub fn open_argv(path: &Path, reveal: bool) -> Vec<String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut argv = vec![opener.to_string()];
    if reveal && cfg!(target_os = "macos") {
        argv.push("-R".into());
        argv.push(path.to_string_lossy().into_owned());
    } else if reveal {
        let parent = path.parent().unwrap_or(path);
        argv.push(parent.to_string_lossy().into_owned());
    } else {
        argv.push(path.to_string_lossy().into_owned());
    }
    argv
}

/// Runs [`open_argv`], waiting for the opener (it returns at once).
pub fn open_path(path: &Path, reveal: bool) -> Result<(), String> {
    let argv = open_argv(path, reveal);
    let status = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .map_err(|e| format!("cannot run `{}`: {e}", argv[0]))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{}` exited with {status}", argv[0]))
    }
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

    fn write_capture(dir: &Path, ms: u64, note: &str) -> PathBuf {
        let mut b = TraceTap::new(4).capture_bundle(
            "tui",
            Some(note.into()),
            None,
            None,
            None,
            Vec::new(),
            None,
            None,
            Value::Null,
        );
        b.created_at_ms = ms;
        save_bundle(dir, None, &b).unwrap()
    }

    #[test]
    fn list_captures_is_newest_first_and_skips_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        write_capture(dir.path(), 100, "old");
        write_capture(dir.path(), 300, "new");
        fs::write(dir.path().join("capture-5.json"), "not json").unwrap();
        fs::write(dir.path().join("other.json"), "{}").unwrap();
        let list = list_captures(dir.path());
        let notes: Vec<_> = list.iter().map(|c| c.note.clone().unwrap()).collect();
        assert_eq!(notes, ["new", "old"]);
        assert_eq!(scan_captures(dir.path()).1.len(), 1);
        assert_eq!(list_captures(&dir.path().join("missing")).len(), 0);
    }

    #[test]
    fn load_delete_and_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let p = write_capture(dir.path(), 7, "boom");
        let loaded = load_capture(&p).unwrap();
        assert_eq!(loaded.summary.note.as_deref(), Some("boom"));
        let prompt = model_prompt(Some("boom"), &p, &loaded.json);
        assert!(prompt.starts_with("Here is a vett bug report captured with `!`. Note: boom."));
        let with_steps = model_prompt(None, &p, r#"{"steps":["Open tab x","Press Enter"]}"#);
        assert!(with_steps.contains("1. Open tab x\n2. Press Enter"));
        assert!(
            with_steps.find("Steps to reproduce").unwrap() < with_steps.find("```json").unwrap()
        );
        assert!(prompt.contains(&p.display().to_string()));
        let big = "x".repeat(MODEL_PROMPT_MAX_JSON + 10);
        assert!(model_prompt(None, &p, &big).contains("[truncated"));
        assert!(delete_capture(&dir.path().join("x.txt")).is_err());
        delete_capture(&p).unwrap();
        assert!(load_capture(&p).is_err());
    }

    #[test]
    fn reveal_argv_targets_file_or_parent() {
        let argv = open_argv(Path::new("/a/b/capture-1.json"), true);
        assert!(argv.iter().any(|a| a == "-R" || a == "/a/b"));
        assert_eq!(open_argv(Path::new("/a/c.json"), false).len(), 2);
    }
}
