//! Running tab models: refreshes, snapshots and deltas, actions and confirmation.
//!
//! Safety rules this module enforces, whatever a package writes:
//!
//! - `source` and `map` run in dry-run mode: reads are live, every mutating call only
//!   previews. Loading a tab can never change anything.
//! - An action first runs as a dry run under a fresh trace. If that run would make a
//!   destructive call (or the action says `confirm = "always"`), the person gets the dry
//!   run's effects and a one-shot token; only confirming it runs the action live. Tokens
//!   expire, and are refused when the selected rows changed or vanished meanwhile.
//! - Refreshes of one tab never overlap; each produces exactly one revision.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};
use tokio::sync::broadcast;
use vett_engine::{Effect, ErrKind, Initiator, Journal, Mode, PrimError};
use vett_lua::{CallOpts, ExportKind, Host};
use vett_protocol::{
    ActionOutcome, ActionRequest, ActionResponse, Catalogue, Confirm, ConfirmToken, Diagnostic,
    ModelDelta, ModelError, ModelSnapshot, Row, RowId, Severity, TabId,
};

use crate::rows;
use crate::spec::{Arity, ConfirmPolicy, Tab, TabSpec};

/// How long a confirmation token stays valid.
pub const CONFIRM_TTL: Duration = Duration::from_secs(300);
/// Pending confirmations kept at most; the oldest is dropped past this.
pub const MAX_PENDING: usize = 64;
/// Deltas a slow subscriber may lag before it must resync.
const CHANNEL: usize = 64;

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Slot {
    tab: Tab,
    refreshing: tokio::sync::Mutex<()>,
    snap: RwLock<ModelSnapshot>,
    tx: broadcast::Sender<ModelDelta>,
    /// Cleared when the tab turns out to have no `map` function.
    has_map: AtomicBool,
    /// Cleared when the tab turns out to have no `summary` function.
    has_summary: AtomicBool,
}

struct Pending {
    tab: TabId,
    action: String,
    rows: Vec<Row>,
    args: Json,
    expires: Instant,
}

/// The tab models of one host.
pub struct Models {
    host: Arc<Host>,
    journal: Arc<Journal>,
    slots: BTreeMap<TabId, Arc<Slot>>,
    diagnostics: Vec<Diagnostic>,
    pending: Mutex<HashMap<String, Pending>>,
    rev: AtomicU64,
    ttl: Duration,
}

fn diag(package: &str, message: String, severity: Severity) -> Diagnostic {
    Diagnostic {
        source: "model".into(),
        package: Some(package.to_owned()),
        file: None,
        line: None,
        message,
        severity,
    }
}

fn dry(trace: Option<u64>) -> CallOpts {
    CallOpts {
        initiator: Initiator::Unattended,
        mode: Mode::DryRun,
        trace,
    }
}

fn not_found(what: String) -> PrimError {
    PrimError::new(ErrKind::NotFound, what)
}

impl Models {
    /// Reads and validates every tab the host's packages export. A tab with problems is left
    /// out and its problems are in [`Models::diagnostics`]; the others load.
    pub fn load(host: Arc<Host>, journal: Arc<Journal>, now: jiff::Timestamp) -> Models {
        let mut slots = BTreeMap::new();
        let mut diagnostics = Vec::new();
        // The root file's `tabs`: only these show, in this order.
        let shown: Option<Vec<String>> = host.root_tabs().map(<[String]>::to_vec);
        if let Some(shown) = &shown {
            let exports = host.exports(ExportKind::Tab);
            for name in shown {
                if !exports.iter().any(|e| &e.name == name) {
                    diagnostics.push(diag(
                        vett_lua::ROOT_DIAG,
                        format!("`tabs` lists `{name}`, but no loaded package provides it"),
                        Severity::Warning,
                    ));
                }
            }
        }
        // Each tab's parent, for sub-tabs, which show when their parent does.
        let parents: BTreeMap<String, String> = host
            .exports(ExportKind::Tab)
            .iter()
            .filter_map(|e| {
                let v = host.export_json(ExportKind::Tab, &e.name).ok()?;
                Some((e.name.clone(), v.get("parent")?.as_str()?.to_owned()))
            })
            .collect();
        for export in host.exports(ExportKind::Tab) {
            let position = match &shown {
                None => None,
                Some(list) => {
                    let slot = parents.get(&export.name).unwrap_or(&export.name);
                    match list.iter().position(|t| t == slot) {
                        Some(i) => Some(i32::try_from(i).unwrap_or(i32::MAX)),
                        None => continue,
                    }
                }
            };
            let compiled = host
                .export_json(ExportKind::Tab, &export.name)
                .map_err(|e| vec![e.message.to_string()])
                .and_then(|v| serde_json::from_value::<TabSpec>(v).map_err(|e| vec![e.to_string()]))
                .and_then(|spec| Tab::compile(&export.name, &export.package, spec, now));
            match compiled {
                Ok(mut tab) => {
                    if let Some(p) = position {
                        tab.spec.position = p;
                    }
                    let (tx, _) = broadcast::channel(CHANNEL);
                    let snap = ModelSnapshot {
                        columns: tab.columns.clone(),
                        ..ModelSnapshot::empty(tab.id.clone())
                    };
                    slots.insert(
                        tab.id.clone(),
                        Arc::new(Slot {
                            tab,
                            refreshing: tokio::sync::Mutex::new(()),
                            snap: RwLock::new(snap),
                            tx,
                            has_map: AtomicBool::new(true),
                            has_summary: AtomicBool::new(true),
                        }),
                    );
                }
                Err(errs) => diagnostics.extend(errs.into_iter().map(|m| {
                    diag(
                        &export.package,
                        format!("tab `{}`: {m}", export.name),
                        Severity::Error,
                    )
                })),
            }
        }
        // A sub-tab of a tab that did not load (or of a sub-tab) shows on its own.
        let ids: Vec<TabId> = slots.keys().cloned().collect();
        for id in ids {
            let parent = slots[&id].tab.spec.parent.clone();
            if let Some(p) = parent {
                let ok = slots
                    .get(&TabId::from(p.as_str()))
                    .is_some_and(|s| s.tab.spec.parent.is_none());
                if !ok {
                    diagnostics.push(diag(
                        &slots[&id].tab.package,
                        format!("tab `{id}`: parent `{p}` is not a loaded top-level tab; showing it on its own"),
                        Severity::Warning,
                    ));
                    if let Some(slot) = slots.get_mut(&id).and_then(Arc::get_mut) {
                        slot.tab.spec.parent = None;
                    }
                }
            }
        }
        Models {
            host,
            journal,
            slots,
            diagnostics,
            pending: Mutex::new(HashMap::new()),
            rev: AtomicU64::new(1),
            ttl: CONFIRM_TTL,
        }
    }

    /// Changes how long confirmation tokens last (tests).
    #[must_use]
    pub fn with_confirm_ttl(mut self, ttl: Duration) -> Models {
        self.ttl = ttl;
        self
    }

    /// Problems found loading tabs.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn catalogue(&self) -> Catalogue {
        Catalogue {
            tabs: self.slots.values().map(|s| s.tab.info()).collect(),
            rev: self.rev.load(Ordering::Relaxed),
        }
    }

    pub fn tab(&self, id: &TabId) -> Option<&Tab> {
        self.slots.get(id).map(|s| &s.tab)
    }

    fn slot(&self, id: &TabId) -> Result<&Arc<Slot>, PrimError> {
        self.slots.get(id).ok_or_else(|| {
            not_found(format!(
                "no tab `{id}`{}",
                vett_engine::suggest::hint(vett_engine::suggest::suggest(
                    &id.0,
                    self.slots.keys().map(|k| k.0.as_str())
                ))
            ))
        })
    }

    /// The tab's current snapshot.
    pub fn snapshot(&self, id: &TabId) -> Result<ModelSnapshot, PrimError> {
        Ok(read(&self.slot(id)?.snap).clone())
    }

    /// The current snapshot and a receiver for every delta after it. Taken under one lock,
    /// so no delta falls between them.
    pub fn subscribe(
        &self,
        id: &TabId,
    ) -> Result<(ModelSnapshot, broadcast::Receiver<ModelDelta>), PrimError> {
        let slot = self.slot(id)?;
        let snap = read(&slot.snap);
        Ok((snap.clone(), slot.tx.subscribe()))
    }

    /// Whether anyone receives the tab's deltas. Tabs nobody watches are not refreshed:
    /// their sources may call GitHub, and the next subscriber refreshes them anyway.
    pub fn is_watched(&self, id: &TabId) -> bool {
        self.slots
            .get(id)
            .is_some_and(|s| s.tx.receiver_count() > 0)
    }

    /// Tabs an event of `kind` refreshes.
    pub fn tabs_for_event(&self, kind: &str) -> Vec<TabId> {
        self.slots
            .values()
            .filter(|s| s.tab.refreshes_on(kind))
            .map(|s| s.tab.id.clone())
            .collect()
    }

    /// Tabs with `refresh_every`, and their period.
    pub fn timers(&self) -> Vec<(TabId, Duration)> {
        self.slots
            .values()
            .filter_map(|s| Some((s.tab.id.clone(), s.tab.refresh_every?)))
            .collect()
    }

    /// The tab's optional `summary(rows)`: data beside the rows (totals, queues), run like
    /// `source` (dry run). `null` without one.
    async fn summarize(&self, slot: &Slot, rows: &[Row]) -> Result<Json, PrimError> {
        if !slot.has_summary.load(Ordering::Relaxed) {
            return Ok(Json::Null);
        }
        let input = Json::Array(rows.iter().map(rows::row_json).collect());
        match self
            .host
            .call_export(ExportKind::Tab, &slot.tab.id.0, "summary", input, dry(None))
            .await
        {
            Ok(v) => Ok(v),
            Err(e) if e.kind == ErrKind::NotFound && e.message.contains("is nil") => {
                slot.has_summary.store(false, Ordering::Relaxed);
                Ok(Json::Null)
            }
            Err(e) => Err(e),
        }
    }

    async fn fetch(&self, slot: &Slot) -> Result<rows::Built, PrimError> {
        let tab = &slot.tab;
        let data = self
            .host
            .call_export(
                ExportKind::Tab,
                &tab.id.0,
                "source",
                json!({ "tab": tab.id.0 }),
                dry(None),
            )
            .await?;
        let mut built =
            rows::build(&data, &tab.spec.key, &tab.schema).map_err(PrimError::invalid_args)?;
        if slot.has_map.load(Ordering::Relaxed) {
            let input = Json::Array(built.rows.iter().map(rows::row_json).collect());
            match self
                .host
                .call_export(ExportKind::Tab, &tab.id.0, "map", input, dry(None))
                .await
            {
                Ok(mapped) => {
                    let again = rows::build(&mapped, &tab.spec.key, &tab.schema)
                        .map_err(|e| PrimError::invalid_args(e.replace("`source`", "`map`")))?;
                    built.rows = again.rows;
                    built.warnings.extend(
                        again
                            .warnings
                            .into_iter()
                            .map(|w| format!("after `map`: {w}")),
                    );
                }
                Err(e) if e.kind == ErrKind::NotFound && e.message.contains("is nil") => {
                    slot.has_map.store(false, Ordering::Relaxed);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(built)
    }

    /// Reruns the tab's source and publishes the result as one new revision (or keeps the
    /// rows and sets the error when the source fails). Returns the delta it published.
    pub async fn refresh(&self, id: &TabId) -> Result<ModelDelta, PrimError> {
        let slot = self.slot(id)?.clone();
        let _one_at_a_time = slot.refreshing.lock().await;
        let fetched = self.fetch(&slot).await;
        let old = read(&slot.snap).clone();
        let mut next = ModelSnapshot {
            rev: old.rev + 1,
            ..old.clone()
        };
        match fetched {
            Ok(built) => {
                let tab = &slot.tab;
                let mut counts: BTreeMap<String, u64> =
                    tab.rules.iter().map(|r| (r.name.clone(), 0)).collect();
                let mut kept: Vec<Row> = built
                    .rows
                    .into_iter()
                    .filter(|r| tab.base.matches(r))
                    .collect();
                for row in &mut kept {
                    if let Some(rule) = tab.rules.iter().find(|r| r.plan.matches(row)) {
                        *counts.entry(rule.name.clone()).or_default() += 1;
                        row.tag = Some(vett_protocol::RuleTag {
                            rule: rule.name.clone(),
                            label: rule.label.clone(),
                            tone: rule.tone,
                        });
                        row.prompt.clone_from(&rule.prompt);
                    }
                    tab.style_cells(row);
                }
                next.total = kept.len() as u64;
                next.rows = kept;
                next.rule_counts = counts;
                next.error = (!built.warnings.is_empty()).then(|| ModelError {
                    message: built.warnings.join("; "),
                    kind: Some(ErrKind::InvalidArgs),
                });
                match self.summarize(&slot, &next.rows).await {
                    Ok(extras) => next.extras = extras,
                    // The rows stand; the summary's failure is the tab's error.
                    Err(e) => {
                        next.error = Some(ModelError {
                            message: format!("`summary`: {}", e.message),
                            kind: Some(e.kind),
                        });
                    }
                }
            }
            Err(e) => {
                next.error = Some(ModelError {
                    message: e.message.to_string(),
                    kind: Some(e.kind),
                });
            }
        }
        let delta =
            vett_protocol::diff(&old, &next).map_err(|e| PrimError::internal(e.to_string()))?;
        *write(&slot.snap) = next;
        // No subscribers is fine.
        let _ = slot.tx.send(delta.clone());
        Ok(delta)
    }

    fn selection(slot: &Slot, spec_rows: Arity, ids: &[RowId]) -> Result<Vec<Row>, PrimError> {
        let n = ids.len();
        let ok = match spec_rows {
            Arity::None => n == 0,
            Arity::One => n == 1,
            Arity::Many => n >= 1,
            Arity::Any => true,
        };
        if !ok {
            return Err(PrimError::invalid_args(format!(
                "this action takes {} row(s), {n} selected",
                match spec_rows {
                    Arity::None => "no",
                    Arity::One => "exactly one",
                    Arity::Many => "one or more",
                    Arity::Any => "any number of",
                }
            )));
        }
        let snap = read(&slot.snap);
        ids.iter()
            .map(|id| {
                snap.row(id)
                    .cloned()
                    .ok_or_else(|| not_found(format!("row `{id}` is not in tab `{}`", slot.tab.id)))
            })
            .collect()
    }

    async fn run(
        &self,
        slot: &Slot,
        action: &str,
        rows: &[Row],
        args: &Json,
        opts: CallOpts,
    ) -> Result<Json, PrimError> {
        let ctx = json!({
            "tab": slot.tab.id.0,
            "rows": rows.iter().map(rows::row_json).collect::<Vec<_>>(),
            "args": args,
            "dry_run": opts.mode == Mode::DryRun,
        });
        self.host
            .call_export(
                ExportKind::Tab,
                &slot.tab.id.0,
                &format!("actions.{action}.run"),
                ctx,
                opts,
            )
            .await
    }

    /// Runs an action a person asked for: a preview when `dry_run`, a confirmation request
    /// when its dry run is destructive, else the live run.
    pub async fn action(&self, req: ActionRequest) -> ActionResponse {
        let outcome = self
            .action_outcome(&req)
            .await
            .unwrap_or_else(|error| ActionOutcome::Failed { error });
        ActionResponse {
            id: req.id,
            outcome,
        }
    }

    async fn action_outcome(&self, req: &ActionRequest) -> Result<ActionOutcome, PrimError> {
        let slot = self.slot(&req.tab)?.clone();
        let spec = slot.tab.spec.actions.get(&req.action).ok_or_else(|| {
            not_found(format!(
                "tab `{}` has no action `{}`{}",
                req.tab,
                req.action,
                vett_engine::suggest::hint(vett_engine::suggest::suggest(
                    &req.action,
                    slot.tab.spec.actions.keys().map(String::as_str)
                ))
            ))
        })?;
        let rows = Self::selection(&slot, spec.rows, &req.rows)?;
        let trace = self.host.new_trace();
        let opts = CallOpts {
            initiator: Initiator::Person,
            mode: Mode::DryRun,
            trace: Some(trace),
        };
        let result = self.run(&slot, &req.action, &rows, &req.args, opts).await?;
        let effects = self.journal.for_trace(trace);
        let preview = json!({
            "result": result,
            "effects": effects.iter().map(|e| json!({
                "primitive": e.primitive, "effect": e.effect, "preview": e.preview,
            })).collect::<Vec<_>>(),
        });
        if req.dry_run {
            return Ok(ActionOutcome::Preview { preview });
        }
        let destructive = effects.iter().any(|e| e.effect == Effect::Destructive);
        if destructive || spec.confirm == ConfirmPolicy::Always {
            let token = uuid::Uuid::new_v4().to_string();
            let mut pending = lock(&self.pending);
            let now = Instant::now();
            pending.retain(|_, p| p.expires > now);
            if pending.len() >= MAX_PENDING
                && let Some(oldest) = pending
                    .iter()
                    .min_by_key(|(_, p)| p.expires)
                    .map(|(k, _)| k.clone())
            {
                pending.remove(&oldest);
            }
            pending.insert(
                token.clone(),
                Pending {
                    tab: req.tab.clone(),
                    action: req.action.clone(),
                    rows,
                    args: req.args.clone(),
                    expires: now + self.ttl,
                },
            );
            return Ok(ActionOutcome::NeedsConfirmation {
                preview,
                token: ConfirmToken(token),
            });
        }
        self.live(&slot, &req.action, &rows, &req.args).await
    }

    async fn live(
        &self,
        slot: &Slot,
        action: &str,
        rows: &[Row],
        args: &Json,
    ) -> Result<ActionOutcome, PrimError> {
        let opts = CallOpts {
            initiator: Initiator::Person,
            mode: Mode::Live,
            trace: None,
        };
        let result = self.run(slot, action, rows, args, opts).await?;
        // The action likely changed what the tab shows. Its result stands even if this fails.
        if let Err(e) = self.refresh(&slot.tab.id).await {
            tracing::warn!(tab = %slot.tab.id, error = %e.message, "refresh after action failed");
        }
        Ok(ActionOutcome::Done { result })
    }

    /// Runs a confirmed action live. The token is used up whatever happens.
    pub async fn confirm(&self, c: Confirm) -> ActionResponse {
        let outcome = self
            .confirm_outcome(&c)
            .await
            .unwrap_or_else(|error| ActionOutcome::Failed { error });
        ActionResponse { id: c.id, outcome }
    }

    async fn confirm_outcome(&self, c: &Confirm) -> Result<ActionOutcome, PrimError> {
        let p = lock(&self.pending)
            .remove(&c.token.0)
            .ok_or_else(|| not_found("unknown or already used confirmation".to_owned()))?;
        if p.expires <= Instant::now() {
            return Err(PrimError::new(
                ErrKind::Conflict,
                "the confirmation expired; run the action again",
            ));
        }
        let slot = self.slot(&p.tab)?.clone();
        {
            let snap = read(&slot.snap);
            if p.rows.iter().any(|r| snap.row(&r.id) != Some(r)) {
                return Err(PrimError::new(
                    ErrKind::Conflict,
                    "the selected rows changed since the preview; run the action again to see the new preview",
                ));
            }
        }
        self.live(&slot, &p.action, &p.rows, &p.args).await
    }
}
