//! A bounded record of every mutating call and every preview: what ran, for whom, and how
//! it ended. `vett journal` and the UI's activity view read it; dry-run reports are built
//! from it.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::cx::{Initiator, Mode};
use crate::effect::Effect;
use crate::error::ErrKind;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub seq: u64,
    /// When it was recorded, in milliseconds since the Unix epoch (set by [`Journal::record`]).
    pub at_ms: u64,
    /// The call chain it belongs to (one host call, one action): see [`Journal::for_trace`].
    pub trace: u64,
    pub primitive: String,
    pub package: String,
    pub effect: Effect,
    pub mode: Mode,
    pub initiator: Initiator,
    /// The preview for dry-run and confirmation; `null` for live calls without one.
    pub preview: serde_json::Value,
    /// `None` when the call succeeded.
    pub error: Option<ErrKind>,
}

pub struct Journal {
    cap: usize,
    next: AtomicU64,
    next_trace: AtomicU64,
    entries: Mutex<VecDeque<Entry>>,
}

impl Journal {
    /// A journal that keeps the newest `cap` entries.
    pub fn new(cap: usize) -> Self {
        Journal {
            cap: cap.max(1),
            next: AtomicU64::new(1),
            next_trace: AtomicU64::new(1),
            entries: Mutex::new(VecDeque::with_capacity(cap.max(1))),
        }
    }

    /// An id for a new call chain.
    pub fn new_trace(&self) -> u64 {
        self.next_trace.fetch_add(1, Ordering::Relaxed)
    }

    /// Appends an entry, filling in `seq`; returns it.
    pub fn record(&self, mut e: Entry) -> u64 {
        e.seq = self.next.fetch_add(1, Ordering::Relaxed);
        e.at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let seq = e.seq;
        let mut q = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if q.len() == self.cap {
            q.pop_front();
        }
        q.push_back(e);
        seq
    }

    /// Entries with `seq > after`, oldest first.
    pub fn since(&self, after: u64) -> Vec<Entry> {
        let q = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        q.iter().filter(|e| e.seq > after).cloned().collect()
    }

    /// The entries of one call chain, oldest first.
    pub fn for_trace(&self, trace: u64) -> Vec<Entry> {
        let q = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        q.iter().filter(|e| e.trace == trace).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(p: &str) -> Entry {
        Entry {
            seq: 0,
            at_ms: 0,
            trace: 0,
            primitive: p.into(),
            package: "pkg".into(),
            effect: Effect::Write,
            mode: Mode::Live,
            initiator: Initiator::Person,
            preview: serde_json::Value::Null,
            error: None,
        }
    }

    #[test]
    fn keeps_newest_and_numbers_in_order() {
        let j = Journal::new(2);
        assert!(j.is_empty());
        for p in ["a", "b", "c"] {
            j.record(e(p));
        }
        let all = j.since(0);
        assert_eq!(
            all.iter().map(|e| e.primitive.as_str()).collect::<Vec<_>>(),
            ["b", "c"]
        );
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(j.since(2).len(), 1);
    }

    #[test]
    fn for_trace_selects_one_chain() {
        let j = Journal::new(10);
        for (p, t) in [("a", 1), ("b", 2), ("c", 1)] {
            j.record(Entry { trace: t, ..e(p) });
        }
        let one: Vec<_> = j.for_trace(1).into_iter().map(|e| e.primitive).collect();
        assert_eq!(one, ["a", "c"]);
        assert_eq!(j.for_trace(9), Vec::<Entry>::new());
    }

    #[test]
    fn zero_cap_keeps_one() {
        let j = Journal::new(0);
        j.record(e("a"));
        j.record(e("b"));
        assert_eq!(j.len(), 1);
    }

    #[test]
    fn concurrent_records_get_unique_seqs() {
        let j = std::sync::Arc::new(Journal::new(1000));
        let hs: Vec<_> = (0..8)
            .map(|_| {
                let j = j.clone();
                std::thread::spawn(move || (0..100).map(|_| j.record(e("x"))).collect::<Vec<_>>())
            })
            .collect();
        let mut seqs: Vec<u64> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), 800);
    }
}
