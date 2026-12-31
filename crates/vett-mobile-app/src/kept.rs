//! What the phone keeps for when it cannot reach the computer: the catalogue, each page's
//! rows and its last drawing, in one private file beside the pairing.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use vett_engine::{ErrKind, PrimError};
use vett_gui::scripted::session::Keeper;
use vett_protocol::{Catalogue, Diagnostic, ModelSnapshot, Surface, TabId, TabInfo};
use vett_view::{KeyText, View, ViewFuture, ViewInput, ViewSource};

use crate::paired::write_private;

/// Past this the oldest-looking choice is to keep nothing: a phone's storage is small.
const MAX_BYTES: usize = 32 << 20;

#[derive(Debug, Serialize, Deserialize)]
struct Pages {
    /// The computer they are from: the fingerprint it was paired with.
    from: String,
    /// When, in seconds since 1970.
    at: i64,
    catalogue: Catalogue,
    rows: Vec<ModelSnapshot>,
    drawings: BTreeMap<String, Json>,
}

#[derive(Debug)]
pub struct Kept {
    file: PathBuf,
    from: String,
    last: Mutex<Option<Pages>>,
    drawings: Mutex<BTreeMap<String, Json>>,
    /// The revisions and drawings last written.
    written: Mutex<Option<u64>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Kept {
    /// What `dir` holds of the computer `from`; another computer's is ignored.
    pub fn open(dir: &std::path::Path, from: String) -> Arc<Self> {
        let file = dir.join("last.json");
        let last = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Pages>(&b).ok())
            .filter(|p| p.from == from);
        let drawings = last.as_ref().map(|p| p.drawings.clone());
        Arc::new(Self {
            file,
            from,
            last: Mutex::new(last),
            drawings: Mutex::new(drawings.unwrap_or_default()),
            written: Mutex::default(),
        })
    }

    /// When the rows of the last run are from.
    pub fn at(&self) -> Option<jiff::Timestamp> {
        let at = lock(&self.last).as_ref()?.at;
        jiff::Timestamp::from_second(at).ok()
    }

    /// `inner`'s views, each showing its kept drawing while the computer gives none.
    pub fn views(self: &Arc<Self>, inner: Arc<dyn ViewSource>) -> Arc<dyn ViewSource> {
        Arc::new(KeptViews {
            kept: self.clone(),
            inner,
        })
    }

    fn save(&self, catalogue: &Catalogue, pages: &[&ModelSnapshot]) -> std::io::Result<()> {
        let mark = {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            // Now and then for the time alone: it says how old the pages are.
            (catalogue.rev, jiff::Timestamp::now().as_second() / 300).hash(&mut h);
            for p in pages {
                (&p.tab.0, p.rev, p.rows.len()).hash(&mut h);
            }
            for (tab, tree) in lock(&self.drawings).iter() {
                (tab, tree.to_string()).hash(&mut h);
            }
            h.finish()
        };
        if lock(&self.written).replace(mark) == Some(mark) {
            return Ok(());
        }
        let pages = Pages {
            from: self.from.clone(),
            at: jiff::Timestamp::now().as_second(),
            catalogue: catalogue.clone(),
            rows: pages.iter().map(|p| (*p).clone()).collect(),
            drawings: lock(&self.drawings).clone(),
        };
        let bytes = serde_json::to_vec(&pages).map_err(std::io::Error::other)?;
        if bytes.len() > MAX_BYTES {
            return Ok(());
        }
        let tmp = self.file.with_extension("tmp");
        write_private(&tmp, &bytes)?;
        std::fs::rename(tmp, &self.file)
    }
}

/// Forgets every page, with the pairing.
pub fn forget(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join("last.json"));
}

impl Keeper for Kept {
    fn last(&self) -> Option<(Catalogue, Vec<ModelSnapshot>)> {
        let last = lock(&self.last);
        let p = last.as_ref()?;
        Some((p.catalogue.clone(), p.rows.clone()))
    }

    fn keep(&self, catalogue: &Catalogue, pages: &[&ModelSnapshot]) {
        if let Err(e) = self.save(catalogue, pages) {
            eprintln!("vett: the pages could not be kept: {e}");
        }
    }
}

#[derive(Debug)]
struct KeptViews {
    kept: Arc<Kept>,
    inner: Arc<dyn ViewSource>,
}

impl ViewSource for KeptViews {
    fn view(&self, tab: &TabId, surface: &Surface) -> Option<Arc<dyn View>> {
        let inner = self.inner.view(tab, surface);
        if inner.is_none() && !lock(&self.kept.drawings).contains_key(&tab.0) {
            return None;
        }
        Some(Arc::new(KeptView {
            kept: self.kept.clone(),
            tab: tab.0.clone(),
            keys: inner.as_ref().map(|v| v.keys().clone()).unwrap_or_default(),
            inner,
        }))
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        self.inner.diagnostics()
    }
}

#[derive(Debug)]
struct KeptView {
    kept: Arc<Kept>,
    tab: String,
    keys: BTreeMap<String, KeyText>,
    /// `None`: the computer has not been reached yet.
    inner: Option<Arc<dyn View>>,
}

impl KeptView {
    /// The page's drawing for want of a new one.
    fn instead(&self, out: Result<Json, PrimError>) -> Result<Json, PrimError> {
        let missing = match &out {
            Ok(tree) => tree["type"] == "empty" && tree["text"] == vett_view::remote::LOADING,
            Err(e) => e.kind == ErrKind::Unavailable || e.message.contains(vett_api::NOT_PAIRED),
        };
        let kept = missing.then(|| lock(&self.kept.drawings).get(&self.tab).cloned());
        kept.flatten().map_or(out, Ok)
    }
}

fn offline<'a>() -> ViewFuture<'a> {
    let why = "not connected to the computer";
    Box::pin(std::future::ready(Err(PrimError::new(
        ErrKind::Unavailable,
        why,
    ))))
}

impl View for KeptView {
    fn name(&self) -> &str {
        self.inner.as_ref().map_or(&self.tab, |v| v.name())
    }

    fn keys(&self) -> &BTreeMap<String, KeyText> {
        &self.keys
    }

    fn init<'a>(&'a self, info: &'a TabInfo) -> ViewFuture<'a> {
        match &self.inner {
            Some(v) => v.init(info),
            None => Box::pin(std::future::ready(Ok(Json::Null))),
        }
    }

    fn render<'a>(&'a self, input: ViewInput<'a>) -> ViewFuture<'a> {
        // Only the page itself is kept: an open detail or form (with what was typed) is not.
        let plain = !input.state["mode"].is_string() && input.state["detail"] != Json::Bool(true);
        Box::pin(async move {
            let out = match &self.inner {
                Some(v) => v.render(input).await,
                None => offline().await,
            };
            if !plain {
                return out;
            }
            let out = self.instead(out);
            if let Ok(tree) = &out
                && tree["type"] != "empty"
            {
                let mut all = lock(&self.kept.drawings);
                if all.get(&self.tab) != Some(tree) {
                    all.insert(self.tab.clone(), tree.clone());
                }
            }
            out
        })
    }

    fn key<'a>(&'a self, key: &'a str, input: ViewInput<'a>) -> ViewFuture<'a> {
        self.inner
            .as_ref()
            .map_or_else(offline, |v| v.key(key, input))
    }

    fn command<'a>(&'a self, name: &'a str, args: Json, input: ViewInput<'a>) -> ViewFuture<'a> {
        match &self.inner {
            Some(v) => v.command(name, args, input),
            None => offline(),
        }
    }

    fn on_result<'a>(&'a self, input: ViewInput<'a>, result: &'a Json) -> ViewFuture<'a> {
        match &self.inner {
            Some(v) => v.on_result(input, result),
            None => offline(),
        }
    }
}
