//! Incremental model updates: [`ModelDelta`], applying one, and computing one.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::model::{ModelError, ModelSnapshot, Row, RowId, TabId};
use crate::value::Column;

/// One change to a snapshot. Applied in order.
///
/// Strict enum: an unknown `op` fails to decode, because skipping it would leave the
/// client's copy silently wrong. Adding an op needs a protocol version bump.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RowOp {
    /// Replace the row with this id in place, or append it if absent.
    Upsert {
        /// The new row.
        row: Row,
    },
    /// Remove a row. The row must exist.
    Remove {
        /// The row.
        id: RowId,
    },
    /// Take a row out and reinsert it so it sits at `index` (`index < rows.len()`).
    Move {
        /// The row.
        id: RowId,
        /// Its new position.
        index: usize,
    },
    /// Replace the column list.
    Columns {
        /// The new columns.
        columns: Vec<Column>,
    },
    /// Replace the rule counts and total.
    Counts {
        /// New [`ModelSnapshot::rule_counts`].
        rule_counts: BTreeMap<String, u64>,
        /// New [`ModelSnapshot::total`].
        total: u64,
    },
    /// Replace the extras.
    Extras {
        /// New [`ModelSnapshot::extras`].
        #[serde(default)]
        extras: serde_json::Value,
    },
    /// Set or clear the model error.
    Error {
        /// New [`ModelSnapshot::error`].
        #[serde(default)]
        error: Option<ModelError>,
    },
}

/// The changes that take a tab's snapshot from `base_rev` to `rev`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelDelta {
    /// The tab.
    pub tab: TabId,
    /// The revision this delta applies to.
    pub base_rev: u64,
    /// The revision after applying it; `> base_rev`.
    pub rev: u64,
    /// The changes, in order.
    pub ops: Vec<RowOp>,
}

/// Why a delta could not be applied (or computed). Apply is atomic: on error the
/// snapshot is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DeltaError {
    /// The client missed a revision. Recover by sending
    /// [`ClientMsg::Resync`](crate::ClientMsg::Resync) and waiting for a snapshot.
    #[error("revision gap: have rev {have}, delta is based on rev {base}")]
    Gap {
        /// The snapshot's revision.
        have: u64,
        /// The delta's `base_rev`.
        base: u64,
    },
    /// The delta is for another tab.
    #[error("delta for tab {got} applied to tab {expected}")]
    WrongTab {
        /// The snapshot's tab.
        expected: TabId,
        /// The delta's tab.
        got: TabId,
    },
    /// `rev` does not advance past `base_rev`.
    #[error("delta rev {rev} does not advance past base rev {base}")]
    NotAdvancing {
        /// The base revision.
        base: u64,
        /// The target revision.
        rev: u64,
    },
    /// An op names a row the snapshot does not have.
    #[error("no row {0}")]
    UnknownRow(RowId),
    /// A move targets a position past the end.
    #[error("cannot move row {id} to index {index}: {len} rows")]
    IndexOutOfRange {
        /// The row.
        id: RowId,
        /// The requested index.
        index: usize,
        /// The row count.
        len: usize,
    },
    /// A snapshot given to [`diff`] has two rows with the same id.
    #[error("duplicate row id {0}")]
    DuplicateRow(RowId),
}

impl ModelSnapshot {
    /// Apply `delta`. Requires `delta.tab == self.tab`, `delta.base_rev == self.rev`
    /// (else [`DeltaError::Gap`]: resync) and `delta.rev > delta.base_rev`. Atomic: on
    /// any error `self` is left unchanged.
    pub fn apply(&mut self, delta: &ModelDelta) -> Result<(), DeltaError> {
        if delta.tab != self.tab {
            return Err(DeltaError::WrongTab {
                expected: self.tab.clone(),
                got: delta.tab.clone(),
            });
        }
        if delta.base_rev != self.rev {
            return Err(DeltaError::Gap {
                have: self.rev,
                base: delta.base_rev,
            });
        }
        if delta.rev <= delta.base_rev {
            return Err(DeltaError::NotAdvancing {
                base: delta.base_rev,
                rev: delta.rev,
            });
        }
        let mut next = self.clone();
        for op in &delta.ops {
            next.apply_op(op)?;
        }
        next.rev = delta.rev;
        *self = next;
        Ok(())
    }

    fn position(&self, id: &RowId) -> Result<usize, DeltaError> {
        self.rows
            .iter()
            .position(|r| &r.id == id)
            .ok_or_else(|| DeltaError::UnknownRow(id.clone()))
    }

    fn apply_op(&mut self, op: &RowOp) -> Result<(), DeltaError> {
        match op {
            RowOp::Upsert { row } => match self.rows.iter_mut().find(|r| r.id == row.id) {
                Some(slot) => slot.clone_from(row),
                None => self.rows.push(row.clone()),
            },
            RowOp::Remove { id } => {
                let at = self.position(id)?;
                self.rows.remove(at);
            }
            RowOp::Move { id, index } => {
                let at = self.position(id)?;
                if *index >= self.rows.len() {
                    return Err(DeltaError::IndexOutOfRange {
                        id: id.clone(),
                        index: *index,
                        len: self.rows.len(),
                    });
                }
                let row = self.rows.remove(at);
                self.rows.insert(*index, row);
            }
            RowOp::Columns { columns } => self.columns.clone_from(columns),
            RowOp::Counts { rule_counts, total } => {
                self.rule_counts.clone_from(rule_counts);
                self.total = *total;
            }
            RowOp::Error { error } => self.error.clone_from(error),
            RowOp::Extras { extras } => self.extras.clone_from(extras),
        }
        Ok(())
    }
}

/// Compute a delta with `old.apply(&diff(old, new)?) == Ok(())` leaving `old == new`.
///
/// Unchanged rows produce no op; changed rows one in-place upsert; new rows an upsert
/// (append) plus at most a move; reordering costs moves only for rows outside a longest
/// increasing subsequence of the surviving order (or the plain left-to-right repair, if
/// that is shorter). Requires same tab, `new.rev > old.rev`, and unique row ids.
pub fn diff(old: &ModelSnapshot, new: &ModelSnapshot) -> Result<ModelDelta, DeltaError> {
    if old.tab != new.tab {
        return Err(DeltaError::WrongTab {
            expected: old.tab.clone(),
            got: new.tab.clone(),
        });
    }
    if new.rev <= old.rev {
        return Err(DeltaError::NotAdvancing {
            base: old.rev,
            rev: new.rev,
        });
    }
    let old_rows = index_rows(&old.rows)?;
    let new_ids: HashSet<&RowId> = index_rows(&new.rows)?.into_keys().collect();

    let mut ops = Vec::new();
    if old.columns != new.columns {
        ops.push(RowOp::Columns {
            columns: new.columns.clone(),
        });
    }
    let mut current: Vec<&RowId> = Vec::with_capacity(new.rows.len());
    for row in &old.rows {
        if new_ids.contains(&row.id) {
            current.push(&row.id);
        } else {
            ops.push(RowOp::Remove { id: row.id.clone() });
        }
    }
    for row in &new.rows {
        match old_rows.get(&row.id) {
            Some(prev) if *prev == row => {}
            Some(_) => ops.push(RowOp::Upsert { row: row.clone() }),
            None => {
                ops.push(RowOp::Upsert { row: row.clone() });
                current.push(&row.id);
            }
        }
    }
    let target: Vec<&RowId> = new.rows.iter().map(|r| &r.id).collect();
    ops.extend(reorder(current, &target));
    if old.rule_counts != new.rule_counts || old.total != new.total {
        ops.push(RowOp::Counts {
            rule_counts: new.rule_counts.clone(),
            total: new.total,
        });
    }
    if old.extras != new.extras {
        ops.push(RowOp::Extras {
            extras: new.extras.clone(),
        });
    }
    if old.error != new.error {
        ops.push(RowOp::Error {
            error: new.error.clone(),
        });
    }
    Ok(ModelDelta {
        tab: new.tab.clone(),
        base_rev: old.rev,
        rev: new.rev,
        ops,
    })
}

fn index_rows(rows: &[Row]) -> Result<HashMap<&RowId, &Row>, DeltaError> {
    let mut map = HashMap::with_capacity(rows.len());
    for r in rows {
        if map.insert(&r.id, r).is_some() {
            return Err(DeltaError::DuplicateRow(r.id.clone()));
        }
    }
    Ok(map)
}

/// Moves turning `current` into `target` (same id set). The shorter of two plans.
fn reorder(current: Vec<&RowId>, target: &[&RowId]) -> Vec<RowOp> {
    let plain = repair(current.clone(), target);
    if plain.len() <= 1 {
        return plain;
    }
    // Keep a longest run already in order; send the rest to the back, then repair.
    let pos: HashMap<&RowId, usize> = current.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let seq: Vec<usize> = target.iter().map(|id| pos[id]).collect();
    let keep: HashSet<usize> = longest_increasing(&seq).into_iter().collect();
    let last = current.len() - 1;
    let mut ops = Vec::new();
    let mut cur = current;
    for (i, id) in target.iter().enumerate() {
        if !keep.contains(&i) {
            let at = cur.iter().position(|c| c == id).expect("same id set");
            let moved = cur.remove(at);
            cur.push(moved);
            ops.push(RowOp::Move {
                id: (*id).clone(),
                index: last,
            });
        }
    }
    ops.extend(repair(cur, target));
    if ops.len() < plain.len() { ops } else { plain }
}

/// Left-to-right repair: put `target[i]` at `i` wherever it is not already.
fn repair(mut cur: Vec<&RowId>, target: &[&RowId]) -> Vec<RowOp> {
    let mut ops = Vec::new();
    for (i, id) in target.iter().enumerate() {
        if cur[i] != *id {
            let at = i + cur[i..].iter().position(|c| c == id).expect("same id set");
            let moved = cur.remove(at);
            cur.insert(i, moved);
            ops.push(RowOp::Move {
                id: (*id).clone(),
                index: i,
            });
        }
    }
    ops
}

/// Indices (into `seq`) of one longest strictly increasing subsequence. O(n log n).
fn longest_increasing(seq: &[usize]) -> Vec<usize> {
    let mut tails: Vec<usize> = Vec::new(); // index into seq of the tail of each length
    let mut prev: Vec<Option<usize>> = vec![None; seq.len()];
    for (i, &v) in seq.iter().enumerate() {
        let k = tails.partition_point(|&t| seq[t] < v);
        if k > 0 {
            prev[i] = Some(tails[k - 1]);
        }
        if k == tails.len() {
            tails.push(i);
        } else {
            tails[k] = i;
        }
    }
    let mut out = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(i) = at {
        out.push(i);
        at = prev[i];
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lis_basic() {
        let seq = [3, 0, 1, 4, 2];
        let l = longest_increasing(&seq);
        assert_eq!(l.len(), 3);
        assert!(l.windows(2).all(|w| seq[w[0]] < seq[w[1]]));
    }

    #[test]
    fn rotation_costs_one_move() {
        let ids: Vec<RowId> = ["a", "b", "c", "d"].map(RowId::from).to_vec();
        let cur: Vec<&RowId> = ids.iter().collect();
        let target = vec![&ids[1], &ids[2], &ids[3], &ids[0]];
        assert_eq!(reorder(cur.clone(), &target).len(), 1);
        let target = vec![&ids[3], &ids[0], &ids[1], &ids[2]];
        assert_eq!(reorder(cur, &target).len(), 1);
    }
}
