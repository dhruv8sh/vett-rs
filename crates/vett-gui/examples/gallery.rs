//! Draws every first-party tab from made-up rows, without a daemon, and saves each as an
//! image of the window: `gallery <out-dir> [scene-filter]` writes `<out-dir>/<scene>.ppm`.

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui;
use serde_json::{Value as Json, json};
use vett_gui::scripted::app::ScriptedApp;
use vett_gui::scripted::launch::Launcher;
use vett_gui::scripted::session::{Bridge, ToUi};
use vett_gui::scripted::shell::{
    Body, Command, Confirmation, Frame, HostFactory, Level, Shell, Status, Toast,
};
use vett_protocol::{
    Catalogue, Column, ModelSnapshot, Row, Schema, ServerMsg, Surface, TabInfo, Value, ValueKind,
};
use vett_view::{Launch, ViewHost};

/// Time for a scene's animations to finish before its picture.
const SETTLE: Duration = Duration::from_millis(500);

struct NoLaunch;

impl Launcher for NoLaunch {
    fn launch(
        &self,
        _: Launch,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        Box::pin(async { Ok("launched".to_owned()) })
    }
}

struct Tab {
    id: &'static str,
    title: &'static str,
    package: &'static str,
    parent: Option<&'static str>,
    columns: &'static [(&'static str, &'static str)],
    rows: Json,
}

fn ago(hours: i64) -> String {
    (jiff::Timestamp::now() - jiff::SignedDuration::from_hours(hours)).to_string()
}

fn value(v: &Json) -> Value {
    match v {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n
            .as_i64()
            .map_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0)), Value::Int),
        Json::String(s) => s
            .parse()
            .map_or_else(|_| Value::String(s.clone()), Value::Timestamp),
        Json::Array(a) => Value::List(a.iter().map(value).collect()),
        Json::Object(o) => Value::Map(
            o.iter()
                .map(|(k, v)| (k.clone(), value(v)))
                .collect::<BTreeMap<_, _>>(),
        ),
    }
}

#[allow(clippy::too_many_lines, reason = "fixture rows")]
fn tabs() -> Vec<Tab> {
    let pr = |n: i64, title: &str, by: &str, ci: &str, review: &str, needs: &str, h: i64| {
        json!({
            "id": format!("acme/api#{n}"), "pr": format!("acme/api#{n}"), "project": "api",
            "repo": "acme/api", "number": n, "title": title, "author": by, "mine": by == "ann",
            "state": "open", "stage": if n == 182 { "draft" } else { "ready" },
            "branch": format!("feat/{n}"), "base": "main", "milestone": "1.4", "labels": ["api", "perf"],
            "ci": ci, "ci_total": 12, "ci_pending": 0, "conflict": false,
            "checks": ci, "review": review, "review_status": review, "unresolved": 2, "needs": needs,
            "updated": ago(h), "url": format!("https://github.com/acme/api/pull/{n}"),
        })
    };
    let prs = json!([
        pr(
            188,
            "Stream large exports instead of buffering them",
            "ann",
            "success",
            "approved",
            "ready to merge",
            1
        ),
        pr(
            185,
            "Retry webhooks with jittered backoff",
            "ann",
            "failure",
            "",
            "fix CI: integration",
            4
        ),
        pr(
            182,
            "Move session storage behind a trait",
            "ann",
            "pending",
            "",
            "waiting for CI",
            9
        ),
        pr(
            179,
            "Document the pagination contract",
            "bo",
            "success",
            "changes_requested",
            "address review",
            30
        ),
        pr(
            171,
            "Drop support for the v1 token format",
            "cy",
            "success",
            "",
            "your review",
            72
        ),
    ]);
    vec![
        Tab {
            id: "dashboard",
            title: "Dashboard",
            package: "dashboard",
            parent: None,
            columns: &[
                ("project", "project"),
                ("health", "state"),
                ("tasks", "tasks"),
                ("in_progress", "doing"),
                ("blocked", "blocked"),
                ("builds", "builds"),
                ("reviews_running", "reviews"),
                ("drafts", "drafts"),
                ("cost_today", "$-burned"),
                ("last_activity", "Busy?"),
            ],
            rows: json!([
                { "id": "api", "project": "api", "repo": "acme/api", "root": "/w/api", "branch": "main", "health": "attention", "tasks": 7, "planned": 2, "in_progress": 3, "in_review": 1, "blocked": 1, "builds": 2, "reviews_queued": 1, "reviews_running": 1, "drafts": 2, "cost_today": 3.42, "cost_week": 18.9, "last_activity": ago(1) },
                { "id": "web", "project": "web", "repo": "acme/web", "root": "/w/web", "branch": "main", "health": "busy", "tasks": 4, "planned": 1, "in_progress": 2, "in_review": 1, "blocked": 0, "builds": 1, "reviews_queued": 0, "reviews_running": 0, "drafts": 0, "cost_today": 1.1, "cost_week": 6.2, "last_activity": ago(3) },
                { "id": "docs", "project": "docs", "repo": "acme/docs", "root": "/w/docs", "branch": "main", "health": "idle", "tasks": 1, "planned": 1, "in_progress": 0, "in_review": 0, "blocked": 0, "builds": 0, "reviews_queued": 0, "reviews_running": 0, "drafts": 0, "cost_today": 0.0, "cost_week": 0.4, "last_activity": ago(60) },
            ]),
        },
        Tab {
            id: "tasks",
            title: "Tasks",
            package: "tasks",
            parent: None,
            columns: &[
                ("priority", "!"),
                ("slug", "task"),
                ("project", "project"),
                ("status", "state"),
                ("kind", "kind"),
                ("branch", "branch"),
                ("worktree", "worktree"),
            ],
            rows: json!([
                { "id": "api/stream-exports", "slug": "stream-exports", "name": "Stream large exports", "project": "api", "repo": "acme/api", "kind": "feat", "priority": "high", "status": "in_progress", "branch": "vett/stream-exports", "base": "main", "worktree": "/w/api/stream-exports", "pr": 188, "created": ago(50), "updated": ago(1) },
                { "id": "api/webhook-retries", "slug": "webhook-retries", "name": "Retry webhooks", "project": "api", "repo": "acme/api", "kind": "fix", "priority": "normal", "status": "in_review", "branch": "vett/webhook-retries", "base": "main", "worktree": "/w/api/webhook-retries", "pr": 185, "created": ago(80), "updated": ago(4) },
                { "id": "web/dark-mode", "slug": "dark-mode", "name": "Dark mode", "project": "web", "repo": "acme/web", "kind": "feat", "priority": "low", "status": "planned", "branch": "", "base": "main", "worktree": "", "created": ago(200), "updated": ago(90) },
            ]),
        },
        Tab {
            id: "prs",
            title: "Pull requests",
            package: "prs",
            parent: None,
            columns: &[
                ("id", "pr"),
                ("title", "title"),
                ("author", "by"),
                ("needs", "needs"),
                ("updated", "updated"),
            ],
            rows: prs.clone(),
        },
        Tab {
            id: "reviews",
            title: "Reviews",
            package: "reviews",
            parent: None,
            columns: &[
                ("pr", "PR"),
                ("title", "title"),
                ("status", "status"),
                ("checks", "checks"),
                ("author", "author"),
                ("updated", "age"),
                ("draft", "draft"),
                ("review", "review"),
            ],
            rows: prs,
        },
        Tab {
            id: "review_runs",
            title: "Review runs",
            package: "reviews",
            parent: Some("reviews"),
            columns: &[
                ("short_id", "id"),
                ("pr", "PR"),
                ("state", "state"),
                ("effort", "effort"),
                ("guide", "guide"),
                ("when", "age"),
                ("cost", "cost"),
                ("note", "title / reason"),
            ],
            rows: json!([
                { "id": "r1", "short_id": "a41f", "pr": "acme/api#171", "project": "api", "repo": "acme/api", "number": 171, "title": "Drop support for the v1 token format", "author": "cy", "state": "ready", "effort": "high", "model": "default", "priority": "normal", "guide": "default", "verdict": "comment", "comments": 2, "summary": "Two call sites still mint v1 tokens.", "cost": 0.42, "note": "Drop support for the v1 token format", "queued": ago(3), "when": ago(2) },
            ]),
        },
        Tab {
            id: "worktrees",
            title: "Worktrees",
            package: "worktrees",
            parent: None,
            columns: &[
                ("project", "project"),
                ("path", "path"),
                ("branch", "branch"),
                ("kind", "kind"),
                ("size", "size"),
                ("agents", "agents"),
                ("status", "status"),
            ],
            rows: json!([
                { "id": "/w/api/stream-exports", "project": "api", "path": "/w/api/stream-exports", "branch": "vett/stream-exports", "kind": "task", "task": "stream-exports", "dirty": true, "missing": false, "agents": 1, "idle": false, "removable": false, "unpushed": 2, "size": 1_840_000_000_i64, "status": "agent running" },
                { "id": "/w/api/old-auth", "project": "api", "path": "/w/api/old-auth", "branch": "vett/old-auth", "kind": "task", "task": "old-auth", "dirty": false, "missing": false, "agents": 0, "idle": true, "removable": true, "reason": "merged", "pr": 160, "pr_state": "merged", "unpushed": 0, "size": 920_000_000, "status": "merged" },
            ]),
        },
        Tab {
            id: "builds",
            title: "Builds",
            package: "builds",
            parent: None,
            columns: &[
                ("short_id", "id"),
                ("state", "state"),
                ("project", "project"),
                ("where", "where"),
                ("command", "command"),
                ("when", "age"),
                ("note", "note"),
            ],
            rows: json!([
                { "id": "b1", "short_id": "91c2", "state": "running", "active": true, "project": "api", "command": "cargo test -p export", "cwd": "/w/api/stream-exports", "where": "local", "priority": "normal", "requested_by": "ann", "queued": ago(1), "started": ago(1), "when": ago(1), "note": "" },
                { "id": "b2", "short_id": "77ab", "state": "failed", "active": false, "project": "api", "command": "cargo clippy --workspace", "cwd": "/w/api/webhook-retries", "where": "builder", "priority": "normal", "requested_by": "ann", "exit_code": 101, "queued": ago(5), "started": ago(5), "finished": ago(4), "when": ago(4), "note": "exit 101" },
                { "id": "b3", "short_id": "5d0e", "state": "succeeded", "active": false, "project": "web", "command": "pnpm build", "cwd": "/w/web", "where": "local", "priority": "low", "requested_by": "bo", "exit_code": 0, "queued": ago(8), "started": ago(8), "finished": ago(8), "when": ago(8), "note": "" },
            ]),
        },
        Tab {
            id: "milestones",
            title: "Milestones",
            package: "milestones",
            parent: None,
            columns: &[
                ("repo", "repo"),
                ("title", "title"),
                ("due", "due"),
                ("open", "open"),
                ("high", "p0/p1"),
                ("closed", "closed"),
                ("progress", "progress"),
                ("state", "state"),
            ],
            rows: json!([
                { "id": "acme/api:1.4", "project": "api", "repo": "acme/api", "number": 4, "title": "1.4", "description": "Faster exports and safer webhooks.", "due": ago(-240), "state": "open", "open": 6, "closed": 14, "high": 1, "progress": 70, "url": "https://github.com/acme/api/milestone/4" },
                { "id": "acme/web:2.0", "project": "web", "repo": "acme/web", "number": 2, "title": "2.0", "description": "The redesign.", "due": ago(-900), "state": "open", "open": 21, "closed": 9, "high": 4, "progress": 30, "url": "https://github.com/acme/web/milestone/2" },
            ]),
        },
        Tab {
            id: "settings",
            title: "Settings",
            package: "settings",
            parent: None,
            columns: &[
                ("section", "section"),
                ("key", "setting"),
                ("value", "value"),
                ("source", "from"),
                ("scope", "scope"),
            ],
            rows: json!([
                { "id": "global:review.effort", "project": "", "scope": "global", "key": "review.effort", "section": "review", "kind": "enum", "value": "high", "source": "global", "default": "medium", "choices": ["low", "medium", "high", "max"], "set": true, "changed": true, "description": "How hard review agents think." },
                { "id": "global:review.model", "project": "", "scope": "global", "key": "review.model", "section": "review", "kind": "text", "value": "default", "source": "default", "default": "default", "set": false, "changed": false, "description": "The model review agents run." },
                { "id": "global:apps.editor", "project": "", "scope": "global", "key": "apps.editor", "section": "apps", "kind": "text", "value": "nvim", "source": "global", "default": "", "set": true, "changed": true, "description": "The editor to open worktrees in." },
            ]),
        },
    ]
}

/// The widths the models declare, in characters.
fn width(key: &str) -> Option<u16> {
    Some(match key {
        "title" | "command" | "note" | "labels" | "project" | "slug" | "path" | "key" => {
            return None;
        }
        "id" => 24,
        "needs" => 28,
        "branch" | "value" | "where" | "author" | "state" => 12,
        "pr" => 16,
        "checks" | "status" | "review" | "worktree" => 14,
        "health" | "due" | "progress" => 10,
        _ => 8,
    })
}

fn kind(v: &Value) -> ValueKind {
    match v {
        Value::Bool(_) => ValueKind::Bool,
        Value::Int(_) => ValueKind::Int,
        Value::Float(_) => ValueKind::Float,
        Value::Timestamp(_) => ValueKind::Timestamp,
        Value::List(_) => ValueKind::List,
        _ => ValueKind::String,
    }
}

fn snapshot(t: &Tab) -> ModelSnapshot {
    let rows: Vec<Row> = t
        .rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_object)
        .map(|o| {
            let id = o.get("id").and_then(Json::as_str).unwrap_or_default();
            o.iter()
                .fold(Row::new(id), |r, (k, v)| r.cell(k.clone(), value(v)))
        })
        .collect();
    ModelSnapshot {
        rev: 1,
        columns: t
            .columns
            .iter()
            .map(|(key, title)| Column {
                key: (*key).into(),
                title: (*title).into(),
                kind: rows
                    .first()
                    .and_then(|r| r.cells.get(*key))
                    .map_or(ValueKind::String, kind),
                sortable: true,
                width: width(key),
            })
            .collect(),
        total: rows.len() as u64,
        rows,
        ..ModelSnapshot::empty(t.id)
    }
}

async fn scenes() -> Vec<(String, Frame)> {
    let dir = std::env::temp_dir().join(format!("vett-gallery-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("a temporary directory");
    let host = ViewHost::builder(Surface::Gui)
        .embedded(vett_packages::first_party())
        .user_dir(&vett_lua::rooted(&dir))
        .build()
        .await;
    for d in host.host().diagnostics() {
        eprintln!("{d:?}");
    }
    let factory: HostFactory = Arc::new(move || {
        let h = host.clone();
        Box::pin(async move { h })
    });
    let tabs = tabs();
    let infos: Vec<TabInfo> = tabs
        .iter()
        .zip(0..)
        .map(|(t, position)| TabInfo {
            id: t.id.into(),
            title: t.title.into(),
            package: t.package.into(),
            surfaces: vec![Surface::Gui],
            icon: None,
            shortcut: None,
            position,
            parent: t.parent.map(Into::into),
            schema: Schema::new(vec![]),
            initial_query: String::new(),
        })
        .collect();
    let mut out = Vec::new();
    for t in &tabs {
        let mut s = Shell::new(factory.clone(), Arc::new(NoLaunch));
        s.set_projects(vec!["api".into(), "web".into(), "docs".into()]);
        s.connected(
            Catalogue {
                tabs: infos.clone(),
                rev: 1,
            },
            Vec::new(),
        )
        .await;
        s.command(Command::SelectTab(t.id.into())).await;
        s.server(ServerMsg::Snapshot(snapshot(t))).await;
        out.push((t.id.to_owned(), s.frame().await));
        let wizard = match t.id {
            "prs" => Some(json!({ "mode": "merge", "detail": true, "page": 1 })),
            "tasks" => Some(json!({ "mode": "new_task", "detail": false })),
            _ => None,
        };
        if let Some(state) = wizard {
            s.command(Command::Button(json!({ "state": state }))).await;
            out.push((format!("{}-form", t.id), s.frame().await));
        }
    }
    let _ = fs::remove_dir_all(&dir);
    extra(&mut out);
    out
}

/// Scenes of the window itself, over the pull requests tab.
fn extra(out: &mut Vec<(String, Frame)>) {
    let Some(base) = out.iter().find(|(n, _)| n == "prs").map(|(_, f)| f.clone()) else {
        return;
    };
    let toast = |id, level, text: &str| Toast {
        id,
        level,
        text: text.into(),
        at: Instant::now(),
    };
    let mut f = base.clone();
    f.toasts = vec![
        toast(1, Level::Success, "Merged acme/api#188"),
        toast(2, Level::Info, "Review queued for acme/api#171"),
        toast(
            3,
            Level::Error,
            "Could not reach github.com: timed out after 30 seconds while listing pull requests",
        ),
    ];
    out.push(("toasts".into(), f));
    let mut f = base.clone();
    f.confirm = Some(Confirmation {
        tab: "prs".into(),
        action: "merge".into(),
        effects: vec![
            "forge.merge: squash acme/api#188 into main".into(),
            "forge.delete_branch: feat/188".into(),
        ],
        preview: "{}".into(),
        token: serde_json::from_value(json!("t")).expect("a token"),
        form: None,
    });
    out.push(("confirm".into(), f));
    let mut f = base.clone();
    f.body = Body::Loading;
    f.status = Status::Connecting {
        attempt: 2,
        error: Some("connection refused".into()),
    };
    f.problems = vec!["unknown field `stat`: did you mean `state`?".into()];
    out.push(("loading".into(), f));
    let mut f = base;
    f.table.rows.clear();
    out.push(("empty".into(), f));
}

struct Gallery {
    app: ScriptedApp,
    updates: Sender<ToUi>,
    scenes: std::vec::IntoIter<(String, Frame)>,
    /// The scene on screen, when it appeared, and whether its picture was asked for.
    current: Option<(String, Instant, bool)>,
    saved: Arc<AtomicBool>,
    out: PathBuf,
}

impl eframe::App for Gallery {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.request_repaint();
        if self.saved.swap(false, Ordering::Relaxed) || self.current.is_none() {
            if let Some((name, mut f)) = self.scenes.next() {
                for t in &mut f.toasts {
                    t.at = Instant::now();
                }
                let _ = self.updates.send(ToUi::Frame(Box::new(f)));
                self.current = Some((name, Instant::now(), false));
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        self.app.ui(ui, frame);
        if let Some((name, since, asked)) = &mut self.current
            && !*asked
            && since.elapsed() > SETTLE
        {
            *asked = true;
            let path = self.out.join(format!("{name}.ppm"));
            let saved = self.saved.clone();
            ctx.request_screenshot(move |img| {
                let mut b = format!("P6\n{} {}\n255\n", img.resolution()[0], img.resolution()[1])
                    .into_bytes();
                b.extend(img.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b()]));
                if let Err(e) = fs::write(&path, b) {
                    eprintln!("{}: {e}", path.display());
                }
                saved.store(true, Ordering::Relaxed);
            });
        }
    }
}

fn main() -> eframe::Result {
    let mut args = std::env::args().skip(1);
    let Some(out) = args.next().map(PathBuf::from) else {
        eprintln!("usage: gallery <out-dir> [scene-filter]");
        std::process::exit(2);
    };
    let filter = args.next().unwrap_or_default();
    fs::create_dir_all(&out).expect("the output directory");
    let rt = tokio::runtime::Runtime::new().expect("a runtime");
    let mut scenes = rt.block_on(scenes());
    scenes.retain(|(n, _)| n.contains(&filter));
    let (updates, rx) = mpsc::channel();
    let (commands, _ignored) = tokio::sync::mpsc::unbounded_channel();
    eframe::run_native(
        "vett-gallery",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 800.0]),
            multisampling: 4,
            persist_window: false,
            ..Default::default()
        },
        Box::new(move |cc| {
            vett_gui::theme::apply(&cc.egui_ctx);
            Ok(Box::new(Gallery {
                app: ScriptedApp::new(Bridge {
                    commands,
                    updates: rx,
                }),
                updates,
                scenes: scenes.into_iter(),
                current: None,
                saved: Arc::default(),
                out,
            }))
        }),
    )
}
