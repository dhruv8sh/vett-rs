//! Bug-report replay and minimization: turns a bundle's steps into a script, replays it
//! headlessly against synthetic fixture data, and shrinks it (ddmin) while an oracle still fires.
//!
//! Bundles hold no real data, so a replay can only reproduce bugs that depend on the *shape* of
//! the interaction (tab, filter, key sequence), not on specific rows.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use vett_api::flow::{ScriptSpec, ScriptStep, TabBaseView, TabSpec};
use vett_api::trace::CaptureBundle;
use vett_api::trace::steps::{ReproStep, repro_steps};

use crate::app::{App, step};
use crate::capture::render_screen_text;
use crate::capture_input::replay_text;
use crate::msg::{Loaded, Msg};
use crate::script::{execute_step, parse_key, primary_pane};
use crate::tabs::{current_view_count, from_view};
use crate::views;

/// Which check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Oracle {
    /// The app panicked.
    Panic,
    /// A step could not run (tab missing, bad key).
    ScriptError,
    /// A built-in invariant broke; the name says which.
    Invariant(&'static str),
    /// `--expect` text was not on the final screen.
    ExpectMissing,
}

impl Oracle {
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Panic => "panic".into(),
            Self::ScriptError => "script-error".into(),
            Self::Invariant(n) => format!("invariant:{n}"),
            Self::ExpectMissing => "expect-text-missing".into(),
        }
    }
}

/// A fired oracle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub oracle: Oracle,
    pub detail: String,
    /// Index of the step after which it fired (`None`: after the last step).
    pub at_step: Option<usize>,
}

/// What a bundle can be replayed as.
#[derive(Debug, Clone)]
pub struct Plan {
    pub steps: Vec<ReproStep>,
    /// Custom tabs the steps open (synthesized: bundles do not carry tab definitions).
    pub tabs: Vec<TabSpec>,
    /// Steps dropped because they cannot be replayed, with why.
    pub skipped: Vec<String>,
}

/// Builds a [`Plan`] from a bundle's events.
#[must_use]
pub fn plan_from_bundle(b: &CaptureBundle) -> Plan {
    let mut skipped = Vec::new();
    let mut tabs: Vec<TabSpec> = Vec::new();
    let mut steps = Vec::new();
    for s in repro_steps(&b.events) {
        match s {
            ReproStep::Unreplayable(why) => skipped.push(why),
            ReproStep::OpenTab { id, view } => {
                let builtin = id.parse::<TabBaseView>().is_ok();
                if !builtin && !tabs.iter().any(|t| t.id == id) {
                    let base = view
                        .as_deref()
                        .or_else(|| {
                            (b.active_tab.as_deref() == Some(&id))
                                .then_some(())
                                .and(b.active_view.as_deref())
                        })
                        .and_then(|v| v.parse::<TabBaseView>().ok());
                    let Some(base_view) = base else {
                        skipped.push(format!("open tab \"{id}\" (base view unknown)"));
                        continue;
                    };
                    tabs.push(TabSpec {
                        id: id.clone(),
                        title: id.clone(),
                        position: None,
                        base_view,
                        projects: Vec::new(),
                        query: if b.active_tab.as_deref() == Some(&id) {
                            b.query.clone().unwrap_or_default()
                        } else {
                            String::new()
                        },
                        rules: Vec::new(),
                        shortcut: None,
                        hidden: false,
                    });
                }
                steps.push(ReproStep::OpenTab { id, view });
            }
            other => steps.push(other),
        }
    }
    Plan {
        steps,
        tabs,
        skipped,
    }
}

fn key_script_name(k: &str) -> String {
    k.to_string()
}

/// The script a list of steps replays as (what `vett capture repro` prints).
#[must_use]
pub fn to_script(steps: &[ReproStep], expect: Option<&str>) -> ScriptSpec {
    let mut out = Vec::new();
    for s in steps {
        match s {
            ReproStep::OpenTab { id, .. } => out.push(ScriptStep::OpenTab { target: id.clone() }),
            ReproStep::Key(k) => out.push(ScriptStep::PressKey {
                key: key_script_name(k),
            }),
            ReproStep::Text { shape, .. } => {
                for c in replay_text(shape).chars() {
                    out.push(ScriptStep::PressKey {
                        key: if c == ' ' {
                            "space".into()
                        } else {
                            c.to_string()
                        },
                    });
                }
            }
            ReproStep::Unreplayable(_) => {}
        }
    }
    if let Some(e) = expect {
        out.push(ScriptStep::AssertText {
            contains: e.to_string(),
        });
    }
    ScriptSpec {
        version: 1,
        name: Some("repro".into()),
        timeout_ms: vett_api::flow::DEFAULT_SCRIPT_TIMEOUT_MS,
        steps: out,
    }
}

/// An app with synthetic data loaded (no network, no real files).
fn fixture_app(tabs: &[TabSpec]) -> App {
    let mut app = crate::testutil::app();
    for loaded in [
        Loaded::MyPrs(crate::testutil::my_prs()),
        Loaded::ReviewRequests(crate::testutil::requests()),
        Loaded::Worktrees(crate::testutil::worktree_map()),
        Loaded::Milestones(crate::testutil::milestones()),
    ] {
        crate::app::update(&mut app, Msg::Loaded(loaded));
    }
    for t in tabs {
        // A tab the validator refuses is reported by the replay as a missing tab.
        let _ = app.tab_config.upsert(t.clone());
    }
    app
}

/// State carried between steps for the invariants.
#[derive(Default)]
struct Watch {
    prev_tab: Option<String>,
    prev_base: std::collections::BTreeMap<String, Vec<String>>,
}

impl Watch {
    fn check(&mut self, app: &mut App) -> Result<(), (&'static str, String)> {
        let tab = app.active_tab_label();
        // 1. The cursor stays inside the rows shown.
        let rows = current_view_count(app);
        let pane = match (app.view, app.reviews.focus) {
            (crate::app::ViewId::Reviews, views::reviews::Pane::Requests) => {
                crate::widgets::PaneId::Requests
            }
            _ => primary_pane(app.view),
        };
        if let Some(c) = views::pane_cursor(app, pane)
            && rows > 0
            && c >= rows
        {
            return Err((
                "cursor-in-rows",
                format!("cursor {c} is past the last of {rows} rows in {tab}"),
            ));
        }
        // 2. Active tab and view agree.
        if let Some(id) = app.active_tab.clone()
            && let Some(t) = app.tabs().into_iter().find(|t| t.id == id)
            && t.base_view != app.view
        {
            return Err((
                "tab-view-consistent",
                format!(
                    "active tab {id} is based on {:?} but the view is {:?}",
                    t.base_view, app.view
                ),
            ));
        }
        // 3. Working in a custom tab does not change its base tab's saved state.
        let base: std::collections::BTreeMap<String, Vec<String>> = app
            .tab_view_state
            .iter()
            .filter(|(k, _)| k.starts_with("builtin:"))
            .map(|(k, v)| (k.clone(), v.filter_texts()))
            .collect();
        if app.active_tab.is_some()
            && self.prev_tab.as_deref() == Some(tab.as_str())
            && base != self.prev_base
        {
            return Err((
                "custom-tab-isolated",
                format!("acting in custom tab {tab} changed a built-in tab's saved state"),
            ));
        }
        self.prev_tab = Some(tab);
        self.prev_base = base;
        Ok(())
    }
}

fn to_script_steps(s: &ReproStep) -> Vec<ScriptStep> {
    to_script(std::slice::from_ref(s), None).steps
}

/// Runs `steps` on fixture data; `Some` when an oracle fired.
#[must_use]
pub fn replay(tabs: &[TabSpec], steps: &[ReproStep], expect: Option<&str>) -> Option<Verdict> {
    let result = catch_unwind(AssertUnwindSafe(|| run(tabs, steps, expect)));
    match result {
        Ok(v) => v,
        Err(p) => {
            let detail = p
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".into());
            Some(Verdict {
                oracle: Oracle::Panic,
                detail,
                at_step: None,
            })
        }
    }
}

fn run(tabs: &[TabSpec], steps: &[ReproStep], expect: Option<&str>) -> Option<Verdict> {
    let mut app = fixture_app(tabs);
    let mut watch = Watch::default();
    let _ = watch.check(&mut app);
    let dir = crate::testutil::test_captures_dir();
    for (i, s) in steps.iter().enumerate() {
        for ss in to_script_steps(s) {
            if let ScriptStep::PressKey { key } = &ss
                && let Ok(ev) = parse_key(key)
            {
                let _ = step(&mut app, Msg::Key(ev));
                continue;
            }
            if let Err(e) = execute_step(&mut app, &ss, "repro", Some(&dir), 0) {
                return Some(Verdict {
                    oracle: Oracle::ScriptError,
                    detail: e,
                    at_step: Some(i),
                });
            }
        }
        if app.quit {
            break;
        }
        if let Err((name, detail)) = watch.check(&mut app) {
            return Some(Verdict {
                oracle: Oracle::Invariant(name),
                detail,
                at_step: Some(i),
            });
        }
    }
    let want = expect?;
    let screen = render_screen_text(&app, 120, 38);
    (!screen.contains(want)).then(|| Verdict {
        oracle: Oracle::ExpectMissing,
        detail: format!("`{want}` is not on the final screen"),
        at_step: None,
    })
}

/// Delta debugging (Zeller's ddmin): a 1-minimal subsequence of `items` for which `fails`
/// still holds. `fails(items)` must hold on entry.
pub fn ddmin<T: Clone>(items: &[T], fails: &mut impl FnMut(&[T]) -> bool) -> Vec<T> {
    let mut cur: Vec<T> = items.to_vec();
    let mut n = 2usize;
    while cur.len() >= 2 {
        let chunk = cur.len().div_ceil(n);
        let mut reduced = false;
        // Try each chunk alone, then each complement.
        let parts: Vec<Vec<T>> = cur.chunks(chunk).map(<[T]>::to_vec).collect();
        for p in &parts {
            if fails(p) {
                cur.clone_from(p);
                n = 2;
                reduced = true;
                break;
            }
        }
        if !reduced {
            for i in 0..parts.len() {
                let comp: Vec<T> = parts
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .flat_map(|(_, p)| p.iter().cloned())
                    .collect();
                if !comp.is_empty() && fails(&comp) {
                    cur = comp;
                    n = (n - 1).max(2);
                    reduced = true;
                    break;
                }
            }
        }
        if !reduced {
            if n >= cur.len() {
                break;
            }
            n = (n * 2).min(cur.len());
        }
    }
    // A single step may also be removable (ddmin above needs two).
    if cur.len() == 1 && fails(&[]) {
        return Vec::new();
    }
    cur
}

/// Shrinks `steps` while the same oracle keeps firing.
#[must_use]
pub fn minimize(
    tabs: &[TabSpec],
    steps: &[ReproStep],
    expect: Option<&str>,
    target: &Oracle,
) -> Vec<ReproStep> {
    ddmin(steps, &mut |sub: &[ReproStep]| {
        replay(tabs, sub, expect).is_some_and(|v| v.oracle == *target)
    })
}

/// Loads a bundle from disk.
pub fn load_bundle(path: &Path) -> Result<CaptureBundle, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| format!("{} is not a capture bundle: {e}", path.display()))
}

/// The base view a tab id resolves to, for display.
#[must_use]
pub fn base_label(tabs: &[TabSpec], id: &str) -> String {
    tabs.iter()
        .find(|t| t.id == id)
        .map(|t| t.base_view)
        .or_else(|| id.parse().ok())
        .map_or_else(String::new, |b: TabBaseView| {
            from_view(crate::tabs::to_view(b)).as_str().to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddmin_finds_the_two_steps_that_matter() {
        let items: Vec<u32> = (0..20).collect();
        let mut calls = 0;
        let min = ddmin(&items, &mut |s: &[u32]| {
            calls += 1;
            s.contains(&3) && s.contains(&14)
        });
        assert_eq!(min, vec![3, 14]);
        assert!(calls < 200);
    }

    #[test]
    fn ddmin_keeps_a_single_culprit_and_drops_everything_when_nothing_is_needed() {
        let items: Vec<u32> = (0..9).collect();
        assert_eq!(ddmin(&items, &mut |s: &[u32]| s.contains(&7)), vec![7]);
        assert_eq!(ddmin(&items, &mut |_: &[u32]| true).len(), 0);
    }

    fn key(k: &str) -> ReproStep {
        ReproStep::Key(k.into())
    }

    #[test]
    fn a_clean_replay_fires_nothing_and_expect_is_an_oracle() {
        let steps = vec![key("2"), key("j"), key("j"), key("k")];
        assert_eq!(replay(&[], &steps, None), None);
        let v = replay(&[], &steps, Some("definitely not on screen")).unwrap();
        assert_eq!(v.oracle, Oracle::ExpectMissing);
    }

    #[test]
    fn a_missing_tab_is_a_script_error_and_minimizes_to_that_step() {
        let steps = vec![
            key("j"),
            key("2"),
            ReproStep::OpenTab {
                id: "ghost".into(),
                view: None,
            },
            key("k"),
        ];
        let v = replay(&[], &steps, None).unwrap();
        assert_eq!(v.oracle, Oracle::ScriptError);
        let min = minimize(&[], &steps, None, &Oracle::ScriptError);
        assert_eq!(min.len(), 1);
    }

    #[test]
    fn a_custom_tab_touching_its_base_tab_state_fires_the_isolation_invariant() {
        let mut app = fixture_app(&[]);
        let mut watch = Watch::default();
        app.active_tab = Some("x".into());
        watch.check(&mut app).ok();
        app.tab_view_state.insert(
            "builtin:Dashboard".into(),
            crate::tabs::SavedViewState::default(),
        );
        let err = watch.check(&mut app).unwrap_err();
        assert_eq!(err.0, "custom-tab-isolated");
    }

    #[test]
    fn typing_a_query_into_a_custom_tab_keeps_every_invariant() {
        let b: CaptureBundle = serde_json::from_value(serde_json::json!({
            "version": 2, "created_at_ms": 1, "surface": "tui",
            "active_tab": "mine", "active_view": "prs", "query": "is:draft",
            "events": [
                {"seq":1,"at_ms":1,"source":"tui","kind":"navigation","from":"dashboard","to":"mine","to_view":"prs"},
                {"seq":2,"at_ms":2,"source":"tui","kind":"action","key":"/","action":"open_filter","view":"prs","tab":"mine"},
                {"seq":3,"at_ms":3,"source":"tui","kind":"text","field":"filter:prs","len":3,"shape":"is:draft <text>"},
                {"seq":4,"at_ms":4,"source":"tui","kind":"input","surface":"tui","input":"Enter"},
                {"seq":5,"at_ms":5,"source":"tui","kind":"input","surface":"tui","input":"Mouse Down(Left)@1,2"}
            ]
        }))
        .unwrap();
        let plan = plan_from_bundle(&b);
        assert_eq!(plan.tabs.len(), 1);
        assert_eq!(plan.skipped.len(), 1, "{:?}", plan.skipped);
        assert_eq!(replay(&plan.tabs, &plan.steps, None), None);
        let script = to_script(&plan.steps, Some("x"));
        assert!(matches!(script.steps[0], ScriptStep::OpenTab { .. }));
    }
}
