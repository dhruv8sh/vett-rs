//! The trains' order, kept in the package's own directory so that it survives a restart.

use std::collections::HashSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};
use vett_sdk::protocol::Error;

/// vett watches only `package.ron`, `config.ron` and the binary in this directory.
const FILE: &str = "train.json";
/// Where a file that could not be read goes before it is written again.
const DAMAGED: &str = "train.json.bad";

/// One pull request of a train, with what the page shows when GitHub does not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
}

impl Entry {
    /// `owner/name#12`.
    pub(crate) fn id(&self) -> String {
        format!("{}#{}", self.repo, self.number)
    }

    /// The entry a row or a saved object stands for.
    pub(crate) fn of(v: &Value) -> Option<Self> {
        Some(Self {
            repo: v["repo"].as_str().filter(|r| !r.is_empty())?.to_owned(),
            number: v["number"].as_u64()?,
            title: v["title"].as_str().unwrap_or_default().to_owned(),
            url: v["url"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

/// Every train as one list: a repository's train is its entries, in this order.
#[derive(Debug, Default)]
pub struct Store {
    /// `None`: outside vett, where nothing can be kept.
    dir: Option<PathBuf>,
    /// Entries GitHub no longer lists as open, by id. Loading rows writes nothing, so they
    /// leave the file with the next change the person makes. Held while the file is changed.
    gone: Mutex<HashSet<String>>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    pub(crate) fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            gone: Mutex::default(),
        }
    }

    /// The saved entries, and whether some of the file could not be understood.
    fn read(&self) -> Result<(Vec<Entry>, bool), Error> {
        let Some(dir) = &self.dir else {
            return Ok((Vec::new(), false));
        };
        let file = dir.join(FILE);
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok((Vec::new(), false)),
            Err(e) => return Err(failed(&file, &e)),
        };
        Ok(parse(&bytes))
    }

    /// The saved entries, those no longer open included.
    pub(crate) fn entries(&self) -> Result<Vec<Entry>, Error> {
        Ok(self.read()?.0)
    }

    /// Whether the saved order could not be read (all of it, or some).
    pub(crate) fn damaged(&self) -> bool {
        self.read().is_ok_and(|(_, damaged)| damaged)
    }

    pub(crate) fn set_gone(&self, gone: HashSet<String>) {
        *lock(&self.gone) = gone;
    }

    /// Changes the entries still open, and saves them unless `dry_run`.
    pub(crate) fn edit<T>(
        &self,
        dry_run: bool,
        change: impl FnOnce(&mut Vec<Entry>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut gone = lock(&self.gone);
        let (mut entries, damaged) = self.read()?;
        entries.retain(|e| !gone.contains(&e.id()));
        let out = change(&mut entries)?;
        if !dry_run {
            self.write(&entries, damaged)?;
            // One that was reopened and added again is open.
            for e in &entries {
                gone.remove(&e.id());
            }
        }
        Ok(out)
    }

    /// Replaces the file in one step: a reader sees the old order or the new one.
    fn write(&self, entries: &[Entry], damaged: bool) -> Result<(), Error> {
        let dir = self.dir.as_deref().ok_or_else(|| {
            Error::failed("the merge train cannot be saved: VETT_PACKAGE_DIR is not set")
        })?;
        let file = dir.join(FILE);
        if damaged {
            fs::copy(&file, dir.join(DAMAGED)).map_err(|e| failed(&file, &e))?;
        }
        let prs: Vec<Value> = entries
            .iter()
            .map(|e| json!({ "repo": e.repo, "number": e.number, "title": e.title, "url": e.url }))
            .collect();
        let text = format!("{:#}\n", json!({ "prs": prs }));
        let tmp = dir.join(format!("{FILE}.{}.tmp", std::process::id()));
        fs::File::create(&tmp)
            .and_then(|mut f| {
                f.write_all(text.as_bytes())?;
                f.sync_all()
            })
            .and_then(|()| fs::rename(&tmp, &file))
            .map_err(|e| {
                let _ = fs::remove_file(&tmp);
                failed(&file, &e)
            })
    }
}

fn failed(file: &Path, e: &std::io::Error) -> Error {
    Error::failed(format!("the merge train's {}: {e}", file.display()))
}

/// What can be read of a saved file, and whether that is not all of it.
fn parse(bytes: &[u8]) -> (Vec<Entry>, bool) {
    let saved: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let Some(prs) = saved["prs"].as_array() else {
        return (Vec::new(), true);
    };
    let mut entries: Vec<Entry> = Vec::new();
    for e in prs.iter().filter_map(Entry::of) {
        if entries.iter().all(|had| had.id() != e.id()) {
            entries.push(e);
        }
    }
    let damaged = entries.len() < prs.len();
    (entries, damaged)
}
