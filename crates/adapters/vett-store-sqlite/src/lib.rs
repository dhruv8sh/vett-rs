//! `Store` backed by a single SQLite file.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use vett_core::Timestamp;
use vett_core::build::{BuildJob, BuildPriority, BuildState, BuildTarget};
use vett_core::cost::{AgentUsage, CostEntry};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::event::{Event, EventKind, NewEvent};
use vett_core::forge::{CachedPr, ItemState};
use vett_core::ids::{BuildJobId, ProjectId, ReviewId, TaskId, WorkflowId, WorkflowRunId};
use vett_core::ports::{
    BuildStore, CostStore, ReviewStore, StateStore, Store, TaskStore, WorkflowStore,
};
use vett_core::project::{Project, RepoSlug};
use vett_core::settings::AgentClass;

use serde_json::Value;
use vett_core::review::{Effort, ReviewDraft, ReviewGuide, ReviewRun, ReviewState, TooLarge};
use vett_core::settings::Scope;
use vett_core::task::{Task, TaskKind, TaskOwner, TaskPriority, TaskStatus};
use vett_core::workflow::{Workflow, WorkflowRun};

const MIGRATIONS: &[&str] = &[
    r"
CREATE TABLE projects (
    id             TEXT PRIMARY KEY,
    name           TEXT NOT NULL UNIQUE,
    root           TEXT NOT NULL UNIQUE,
    owner          TEXT NOT NULL,
    repo           TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    registered_at  TEXT NOT NULL
);
CREATE TABLE events (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    at         TEXT NOT NULL,
    kind       TEXT NOT NULL,
    project_id TEXT,
    payload    TEXT NOT NULL
);
",
    r"
CREATE TABLE tasks (
    id          TEXT PRIMARY KEY,
    project_id  TEXT NOT NULL REFERENCES projects(id),
    name        TEXT NOT NULL,
    slug        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    owner       TEXT,
    branch      TEXT NOT NULL,
    base        TEXT NOT NULL,
    worktree    TEXT NOT NULL,
    owned_paths TEXT NOT NULL,
    status      TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    UNIQUE (project_id, slug)
);
",
    r"
CREATE TABLE builds (
    id           TEXT PRIMARY KEY,
    project_id   TEXT,
    task_id      TEXT,
    command      TEXT NOT NULL,
    cwd          TEXT NOT NULL,
    priority     TEXT NOT NULL,
    state        TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    queued_at    TEXT NOT NULL,
    started_at   TEXT,
    finished_at  TEXT,
    exit_code    INTEGER,
    reason       TEXT,
    log          TEXT NOT NULL
);
CREATE INDEX builds_by_state ON builds (state, queued_at);
",
    r"
CREATE TABLE reviews (
    id          TEXT PRIMARY KEY,
    project_id  TEXT NOT NULL,
    repo        TEXT NOT NULL,
    number      INTEGER NOT NULL,
    title       TEXT NOT NULL,
    author      TEXT NOT NULL,
    url         TEXT NOT NULL,
    base_ref    TEXT NOT NULL,
    head_sha    TEXT NOT NULL,
    effort      TEXT NOT NULL,
    state       TEXT NOT NULL,
    draft       TEXT,
    reason      TEXT,
    queued_at   TEXT NOT NULL,
    started_at  TEXT,
    finished_at TEXT,
    posted_at   TEXT
);
CREATE INDEX reviews_by_state ON reviews (state, queued_at);
",
    r"
CREATE TABLE project_settings (
    project_id        TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    review_guide_mode TEXT NOT NULL,
    review_guide_path TEXT
);
ALTER TABLE reviews ADD COLUMN guide_path TEXT;
ALTER TABLE reviews ADD COLUMN guide_content TEXT;
",
    // Settings: one typed key per row, the value as JSON, per scope (`global` or a project
    // id). The remembered review guide becomes the project's `context.review` files.
    r"
CREATE TABLE settings (
    scope TEXT NOT NULL,
    key   TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (scope, key)
);
INSERT INTO settings (scope, key, value)
    SELECT project_id, 'context.review',
           CASE review_guide_mode WHEN 'always' THEN json_array(review_guide_path) ELSE '[]' END
    FROM project_settings
    WHERE review_guide_mode = 'never'
       OR (review_guide_mode = 'always' AND review_guide_path IS NOT NULL);
DROP TABLE project_settings;
ALTER TABLE reviews ADD COLUMN model TEXT;
",
    // The pull request vett opened for a task's branch.
    r"
ALTER TABLE tasks ADD COLUMN pr_number INTEGER;
",
    // Task priority, and each review's place in the agent queue.
    r"
ALTER TABLE tasks ADD COLUMN priority TEXT NOT NULL DEFAULT 'normal';
ALTER TABLE reviews ADD COLUMN priority TEXT NOT NULL DEFAULT 'normal';
",
    // Small values the daemon keeps across restarts (the review requests it notified about).
    r"
CREATE TABLE daemon_state (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
",
    // What each agent call cost (micro-dollars), and each review run's.
    r"
CREATE TABLE cost_entries (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    ts                 TEXT NOT NULL,
    project_id         TEXT,
    action             TEXT NOT NULL,
    reference          TEXT NOT NULL,
    model              TEXT,
    input_tokens       INTEGER,
    output_tokens      INTEGER,
    cache_read_tokens  INTEGER,
    cache_write_tokens INTEGER,
    cost_micros        INTEGER NOT NULL
);
CREATE INDEX cost_entries_by_ts ON cost_entries (ts);
ALTER TABLE reviews ADD COLUMN cost_micros INTEGER;
ALTER TABLE reviews ADD COLUMN force_over_cap INTEGER NOT NULL DEFAULT 0;
",
    // Where a build runs; older builds were all local.
    r"
ALTER TABLE builds ADD COLUMN target TEXT NOT NULL DEFAULT 'local';
ALTER TABLE builds ADD COLUMN remote_source TEXT;
ALTER TABLE builds ADD COLUMN fallback TEXT;
",
    // The first guide-shaped review context file (`.vett/prompts/review.md` or a
    // `.claude/agents/*review*.md`) becomes the review persona; every other context entry
    // stays in `context.review`. A scope that already has a `persona.review` or `profile.review` is left
    // alone, context included: the user's own choice wins and nothing is dropped.
    // A project whose `context.review` is exactly empty (the old `never`) and that chose
    // nothing else gets an explicitly empty `persona.review`, which keeps meaning no persona.
    // The global scope's empty list is no `never`.
    r"
INSERT INTO settings (scope, key, value)
    SELECT s.scope, 'persona.review', json_quote('') FROM settings s
    WHERE s.key = 'context.review' AND s.scope <> 'global'
      AND json_valid(s.value) AND json_type(s.value) = 'array' AND json_array_length(s.value) = 0
      AND NOT EXISTS (SELECT 1 FROM settings p WHERE p.scope = s.scope
                      AND p.key IN ('persona.review', 'profile.review'));
CREATE TEMP TABLE guide_move AS
SELECT s.scope AS scope, (
    SELECT j.value FROM json_each(s.value) j
    WHERE j.value = '.vett/prompts/review.md'
       OR (j.value LIKE '.claude/agents/%.md' AND lower(substr(j.value, 16)) LIKE '%review%'
           AND instr(substr(j.value, 16), '/') = 0)
    ORDER BY j.key LIMIT 1) AS path
FROM settings s
WHERE s.key = 'context.review'
  AND json_valid(s.value) AND json_type(s.value) = 'array'
  AND NOT EXISTS (SELECT 1 FROM settings p WHERE p.scope = s.scope
                  AND p.key IN ('persona.review', 'profile.review'));
DELETE FROM guide_move WHERE path IS NULL;
INSERT INTO settings (scope, key, value)
    SELECT scope, 'persona.review', json_quote(path) FROM guide_move;
UPDATE settings SET value = (
    SELECT json_group_array(j.value)
    FROM (SELECT value FROM json_each(settings.value) ORDER BY key) j
    WHERE j.value <> (SELECT path FROM guide_move g WHERE g.scope = settings.scope))
WHERE key = 'context.review'
  AND scope IN (SELECT scope FROM guide_move);
DROP TABLE guide_move;
",
    // How many agents a review may split its diff among, and why one too large for them
    // failed (JSON).
    r"
ALTER TABLE reviews ADD COLUMN agents INTEGER NOT NULL DEFAULT 1;
ALTER TABLE reviews ADD COLUMN too_large TEXT;
",
    // The issue a task is for (`task new --from-issue`).
    r"
ALTER TABLE tasks ADD COLUMN issue_number INTEGER;
",
    // How many times a daemon restart interrupted a running review (it was queued again).
    r"
ALTER TABLE reviews ADD COLUMN interruptions INTEGER NOT NULL DEFAULT 0;
",
    // Locally cached pull request states so offline worktree checks need no network calls.
    r"
CREATE TABLE cached_prs (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    number     INTEGER NOT NULL,
    head_ref   TEXT NOT NULL,
    state      TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, number)
);
CREATE INDEX cached_prs_by_head ON cached_prs (project_id, head_ref);
",
    // Saved workflows and tasks' runs through them; `data` is the whole run as JSON.
    r"
CREATE TABLE workflows (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL,
    graph       TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
CREATE TABLE workflow_runs (
    id         TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    task_id    TEXT NOT NULL,
    created_at TEXT NOT NULL,
    data       TEXT NOT NULL
);
CREATE INDEX workflow_runs_by_task ON workflow_runs (task_id);
",
];

const PROJECT_COLUMNS: &str = "id, name, root, owner, repo, default_branch, registered_at";

#[derive(Clone)]
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, PortError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", parent.display()))
            })?;
        }
        let conn = Connection::open(path).map_err(|e| sql_err(&e))?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))
            .map_err(|e| sql_err(&e))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| sql_err(&e))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| sql_err(&e))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, PortError> {
        let conn = Connection::open_in_memory().map_err(|e| sql_err(&e))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| sql_err(&e))?;
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Self, PortError> {
        migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    async fn call<T, F>(&self, f: F) -> Result<T, PortError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, PortError> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| PortError::internal("store mutex poisoned"))?;
            f(&guard)
        })
        .await
        .map_err(|e| PortError::internal(format!("store task failed: {e}")))?
    }
}

/// Whether this build can open the database at `path`, without opening it for writing or
/// migrating it: `Invalid` (with an upgrade hint) when its schema is newer than this build
/// supports. A missing database is fine: opening it creates it.
pub fn check_schema(path: &Path) -> Result<(), PortError> {
    if !path.exists() {
        return Ok(());
    }
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| sql_err(&e))?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| sql_err(&e))?;
    supported(version).map(|_| ())
}

/// `version` as a migration count, if this build knows every migration it counts.
fn supported(version: i64) -> Result<usize, PortError> {
    let current =
        usize::try_from(version).map_err(|_| PortError::internal("negative schema version"))?;
    if current > MIGRATIONS.len() {
        return Err(PortError::new(
            PortErrorKind::Invalid,
            format!(
                "database schema version {current} is newer than this vett supports ({})",
                MIGRATIONS.len()
            ),
        )
        .with_hint("upgrade vett to the latest version"));
    }
    Ok(current)
}

fn migrate(conn: &mut Connection) -> Result<(), PortError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| sql_err(&e))?;
    let current = supported(version)?;
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction().map_err(|e| sql_err(&e))?;
        tx.execute_batch(sql).map_err(|e| sql_err(&e))?;
        tx.pragma_update(
            None,
            "user_version",
            i64::try_from(index + 1).expect("few migrations"),
        )
        .map_err(|e| sql_err(&e))?;
        tx.commit().map_err(|e| sql_err(&e))?;
    }
    Ok(())
}

fn sql_err(e: &rusqlite::Error) -> PortError {
    if let rusqlite::Error::SqliteFailure(failure, _) = e
        && failure.code == rusqlite::ErrorCode::ConstraintViolation
    {
        return PortError::new(PortErrorKind::Conflict, e.to_string());
    }
    PortError::internal(format!("database error: {e}"))
}

fn corrupt(e: impl Display) -> PortError {
    PortError::internal(format!("corrupt database row: {e}"))
}

struct RawProject {
    id: String,
    name: String,
    root: String,
    owner: String,
    repo: String,
    default_branch: String,
    registered_at: String,
}

fn raw_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawProject> {
    Ok(RawProject {
        id: row.get(0)?,
        name: row.get(1)?,
        root: row.get(2)?,
        owner: row.get(3)?,
        repo: row.get(4)?,
        default_branch: row.get(5)?,
        registered_at: row.get(6)?,
    })
}

impl RawProject {
    fn into_project(self) -> Result<Project, PortError> {
        let repo = if self.owner.is_empty() && self.repo.is_empty() {
            None
        } else {
            Some(RepoSlug::new(self.owner, self.repo))
        };
        Ok(Project {
            id: self.id.parse::<ProjectId>().map_err(corrupt)?,
            name: self.name,
            root: PathBuf::from(self.root),
            repo,
            default_branch: self.default_branch,
            registered_at: self.registered_at.parse::<Timestamp>().map_err(corrupt)?,
        })
    }
}

#[async_trait]
impl Store for SqliteStore {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        let p = project.clone();
        self.call(move |c| {
            let root = p.root.to_str().ok_or_else(|| {
                PortError::new(PortErrorKind::Invalid, "project path is not valid UTF-8")
            })?;
            let (owner, repo_name) = match &p.repo {
                Some(r) => (r.owner.as_str(), r.name.as_str()),
                None => ("", ""),
            };
            c.execute(
                &format!(
                    "INSERT INTO projects ({PROJECT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
                ),
                params![
                    p.id.to_string(),
                    p.name,
                    root,
                    owner,
                    repo_name,
                    p.default_branch,
                    p.registered_at.to_string()
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        self.call(|c| {
            let mut stmt = c
                .prepare(&format!(
                    "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY name"
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt.query_map([], raw_project).map_err(|e| sql_err(&e))?;
            rows.map(|r| {
                r.map_err(|e| sql_err(&e))
                    .and_then(RawProject::into_project)
            })
            .collect()
        })
        .await
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                [id.to_string()],
                raw_project,
            )
            .optional()
            .map_err(|e| sql_err(&e))?
            .map(RawProject::into_project)
            .transpose()
        })
        .await
    }

    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        self.call(move |c| {
            let tasks: i64 = c
                .query_row(
                    "SELECT COUNT(*) FROM tasks WHERE project_id = ?1",
                    [id.to_string()],
                    |r| r.get(0),
                )
                .map_err(|e| sql_err(&e))?;
            if tasks > 0 {
                return Err(PortError::new(
                    PortErrorKind::Conflict,
                    "the project still has tasks",
                ));
            }
            let deleted = c
                .execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])
                .map_err(|e| sql_err(&e))?
                > 0;
            c.execute("DELETE FROM settings WHERE scope = ?1", [id.to_string()])
                .map_err(|e| sql_err(&e))?;
            Ok(deleted)
        })
        .await
    }

    async fn settings(&self, scope: Scope) -> Result<BTreeMap<String, Value>, PortError> {
        self.call(move |c| {
            let mut stmt = c
                .prepare("SELECT key, value FROM settings WHERE scope = ?1")
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map([scope.key()], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(|e| sql_err(&e))?;
            let mut out = BTreeMap::new();
            for row in rows {
                let (key, text) = row.map_err(|e| sql_err(&e))?;
                let value = serde_json::from_str(&text)
                    .map_err(|e| corrupt(format!("setting {key}: {e}")))?;
                out.insert(key, value);
            }
            Ok(out)
        })
        .await
    }

    async fn set_setting(&self, scope: Scope, key: &str, value: &Value) -> Result<(), PortError> {
        let (key, text) = (key.to_string(), value.to_string());
        self.call(move |c| {
            if let Scope::Project(project) = scope {
                let exists = c
                    .query_row(
                        "SELECT 1 FROM projects WHERE id = ?1",
                        [project.to_string()],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(|e| sql_err(&e))?
                    .is_some();
                if !exists {
                    return Err(PortError::new(
                        PortErrorKind::NotFound,
                        format!("project {project} not found"),
                    ));
                }
            }
            c.execute(
                "INSERT INTO settings (scope, key, value) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (scope, key) DO UPDATE SET value = excluded.value",
                params![scope.key(), key, text],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn delete_setting(&self, scope: Scope, key: &str) -> Result<bool, PortError> {
        let key = key.to_string();
        self.call(move |c| {
            Ok(c.execute(
                "DELETE FROM settings WHERE scope = ?1 AND key = ?2",
                params![scope.key(), key],
            )
            .map_err(|e| sql_err(&e))?
                > 0)
        })
        .await
    }

    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        let event = event.clone();
        self.call(move |c| {
            let payload = serde_json::to_string(&event.payload)
                .map_err(|e| PortError::internal(e.to_string()))?;
            c.execute(
                "INSERT INTO events (at, kind, project_id, payload) VALUES (?1, ?2, ?3, ?4)",
                params![
                    at.to_string(),
                    event.kind.as_str(),
                    event.project.map(|p| p.to_string()),
                    payload
                ],
            )
            .map_err(|e| sql_err(&e))?;
            let seq = u64::try_from(c.last_insert_rowid()).map_err(corrupt)?;
            Ok(Event {
                seq,
                at,
                kind: event.kind,
                project: event.project,
                payload: event.payload,
            })
        })
        .await
    }

    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        self.call(move |c| {
            // Another version of vett may have written kinds this one does not know.
            let known: Vec<String> = EventKind::ALL
                .iter()
                .map(|k| format!("'{}'", k.as_str()))
                .collect();
            let mut stmt = c
                .prepare(&format!(
                    "SELECT seq, at, kind, project_id, payload FROM events \
                     WHERE seq > ?1 AND kind IN ({}) ORDER BY seq LIMIT ?2",
                    known.join(", ")
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map(
                    params![i64::try_from(after_seq).unwrap_or(i64::MAX), limit],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .map_err(|e| sql_err(&e))?;
            rows.map(|row| {
                let (seq, at, kind, project, payload) = row.map_err(|e| sql_err(&e))?;
                Ok(Event {
                    seq: u64::try_from(seq).map_err(corrupt)?,
                    at: at.parse().map_err(corrupt)?,
                    kind: EventKind::parse(&kind)
                        .ok_or_else(|| corrupt(format!("unknown event kind `{kind}`")))?,
                    project: project
                        .map(|p| p.parse::<ProjectId>())
                        .transpose()
                        .map_err(corrupt)?,
                    payload: serde_json::from_str(&payload).map_err(corrupt)?,
                })
            })
            .collect()
        })
        .await
    }
}

const TASK_COLUMNS: &str = "id, project_id, name, slug, kind, owner, branch, base, worktree, \
                            owned_paths, status, created_at, updated_at, pr_number, priority, \
                            issue_number";

struct RawTask(
    [String; 13],
    Option<String>,
    Option<i64>,
    String,
    Option<i64>,
);

fn raw_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawTask> {
    Ok(RawTask(
        [
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            String::new(),
            row.get(6)?,
            row.get(7)?,
            row.get(8)?,
            row.get(9)?,
            row.get(10)?,
            row.get(11)?,
            row.get(12)?,
        ],
        row.get(5)?,
        row.get(13)?,
        row.get(14)?,
        row.get(15)?,
    ))
}

impl RawTask {
    fn into_task(self) -> Result<Task, PortError> {
        let RawTask(
            [
                id,
                project,
                name,
                slug,
                kind,
                _,
                branch,
                base,
                worktree,
                paths_json,
                status,
                created,
                updated,
            ],
            owner,
            pr_number,
            priority,
            issue,
        ) = self;
        Ok(Task {
            id: id.parse::<TaskId>().map_err(corrupt)?,
            project: project.parse::<ProjectId>().map_err(corrupt)?,
            name,
            slug,
            kind: TaskKind::parse(&kind).ok_or_else(|| corrupt(format!("task kind {kind}")))?,
            owner: owner
                .map(|o| serde_json::from_str::<TaskOwner>(&o))
                .transpose()
                .map_err(corrupt)?,
            branch,
            base,
            worktree: PathBuf::from(worktree),
            owned_paths: serde_json::from_str(&paths_json).map_err(corrupt)?,
            status: TaskStatus::parse(&status)
                .ok_or_else(|| corrupt(format!("task status {status}")))?,
            pr_number: pr_number.map(u64::try_from).transpose().map_err(corrupt)?,
            issue: issue.map(u64::try_from).transpose().map_err(corrupt)?,
            priority: TaskPriority::parse(&priority)
                .ok_or_else(|| corrupt(format!("task priority {priority}")))?,
            created_at: created.parse::<Timestamp>().map_err(corrupt)?,
            updated_at: updated.parse::<Timestamp>().map_err(corrupt)?,
        })
    }
}

fn json_text<T: serde::Serialize>(value: &T) -> Result<String, PortError> {
    serde_json::to_string(value).map_err(|e| PortError::internal(e.to_string()))
}

#[async_trait]
impl TaskStore for SqliteStore {
    async fn insert_task(&self, task: &Task) -> Result<(), PortError> {
        let t = task.clone();
        self.call(move |c| {
            let worktree = t.worktree.to_str().ok_or_else(|| {
                PortError::new(PortErrorKind::Invalid, "worktree path is not valid UTF-8")
            })?;
            c.execute(
                &format!(
                    "INSERT INTO tasks ({TASK_COLUMNS}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"
                ),
                params![
                    t.id.to_string(),
                    t.project.to_string(),
                    t.name,
                    t.slug,
                    t.kind.as_str(),
                    t.owner.as_ref().map(json_text).transpose()?,
                    t.branch,
                    t.base,
                    worktree,
                    json_text(&t.owned_paths)?,
                    t.status.as_str(),
                    t.created_at.to_string(),
                    t.updated_at.to_string(),
                    t.pr_number
                        .map(i64::try_from)
                        .transpose()
                        .map_err(corrupt)?,
                    t.priority.as_str(),
                    t.issue.map(i64::try_from).transpose().map_err(corrupt)?,
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn update_task(&self, task: &Task) -> Result<bool, PortError> {
        let t = task.clone();
        self.call(move |c| {
            Ok(c.execute(
                "UPDATE tasks SET kind = ?2, owner = ?3, owned_paths = ?4, status = ?5, \
                 updated_at = ?6, pr_number = ?7, priority = ?8 WHERE id = ?1",
                params![
                    t.id.to_string(),
                    t.kind.as_str(),
                    t.owner.as_ref().map(json_text).transpose()?,
                    json_text(&t.owned_paths)?,
                    t.status.as_str(),
                    t.updated_at.to_string(),
                    t.pr_number
                        .map(i64::try_from)
                        .transpose()
                        .map_err(corrupt)?,
                    t.priority.as_str(),
                ],
            )
            .map_err(|e| sql_err(&e))?
                > 0)
        })
        .await
    }

    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"),
                [id.to_string()],
                raw_task,
            )
            .optional()
            .map_err(|e| sql_err(&e))?
            .map(RawTask::into_task)
            .transpose()
        })
        .await
    }

    async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError> {
        self.call(move |c| {
            let mut stmt = c
                .prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM tasks \
                     WHERE ?1 IS NULL OR project_id = ?1 ORDER BY created_at, slug"
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map([project.map(|p| p.to_string())], raw_task)
                .map_err(|e| sql_err(&e))?;
            rows.map(|r| r.map_err(|e| sql_err(&e)).and_then(RawTask::into_task))
                .collect()
        })
        .await
    }

    async fn upsert_cached_prs(
        &self,
        project: ProjectId,
        prs: &[CachedPr],
    ) -> Result<(), PortError> {
        let prs = prs.to_vec();
        self.call(move |c| {
            let pid = project.to_string();
            let tx = c.unchecked_transaction().map_err(|e| sql_err(&e))?;
            for pr in &prs {
                tx.execute(
                    "INSERT INTO cached_prs (project_id, number, head_ref, state, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5) \
                     ON CONFLICT (project_id, number) DO UPDATE SET \
                     head_ref = excluded.head_ref, state = excluded.state, updated_at = excluded.updated_at",
                    params![
                        pid,
                        i64::try_from(pr.number).map_err(corrupt)?,
                        pr.head_ref,
                        pr.state.as_str(),
                        pr.updated_at.to_string(),
                    ],
                )
                .map_err(|e| sql_err(&e))?;
            }
            tx.commit().map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn list_cached_prs(
        &self,
        project: Option<ProjectId>,
    ) -> Result<Vec<CachedPr>, PortError> {
        self.call(move |c| {
            let mut stmt = c
                .prepare(
                    "SELECT project_id, number, head_ref, state, updated_at FROM cached_prs \
                     WHERE ?1 IS NULL OR project_id = ?1 ORDER BY updated_at DESC, number DESC",
                )
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map([project.map(|p| p.to_string())], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(|e| sql_err(&e))?;
            let mut out = Vec::new();
            for row in rows {
                let (pid, num, head_ref, state, updated_at) = row.map_err(|e| sql_err(&e))?;
                let state = ItemState::parse(&state).ok_or_else(|| {
                    PortError::internal(format!("corrupt cached PR state `{state}`"))
                })?;
                out.push(CachedPr {
                    project: pid.parse().map_err(corrupt)?,
                    number: u64::try_from(num).map_err(corrupt)?,
                    head_ref,
                    state,
                    updated_at: updated_at.parse().map_err(corrupt)?,
                });
            }
            Ok(out)
        })
        .await
    }

    async fn delete_task(&self, id: TaskId) -> Result<bool, PortError> {
        self.call(move |c| {
            Ok(
                c.execute("DELETE FROM tasks WHERE id = ?1", [id.to_string()])
                    .map_err(|e| sql_err(&e))?
                    > 0,
            )
        })
        .await
    }
}

const BUILD_COLUMNS: &str = "id, project_id, task_id, command, cwd, priority, state, \
                             requested_by, queued_at, started_at, finished_at, exit_code, \
                             reason, log, target, remote_source, fallback";

/// Fixed-width (nine fractional digits) so the text sorts like the instant it names.
fn build_ts(t: Timestamp) -> String {
    format!("{t:.9}")
}

fn path_text(p: &Path, what: &str) -> Result<String, PortError> {
    p.to_str().map(str::to_string).ok_or_else(|| {
        PortError::new(
            PortErrorKind::Invalid,
            format!("{what} path is not valid UTF-8"),
        )
    })
}

fn opt_ts(s: Option<String>) -> Result<Option<Timestamp>, PortError> {
    s.map(|v| v.parse::<Timestamp>().map_err(corrupt))
        .transpose()
}

fn build_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<BuildJob, PortError>> {
    let id: String = row.get(0)?;
    let project: Option<String> = row.get(1)?;
    let task: Option<String> = row.get(2)?;
    let command: String = row.get(3)?;
    let cwd: String = row.get(4)?;
    let priority: String = row.get(5)?;
    let state: String = row.get(6)?;
    let requested_by: String = row.get(7)?;
    let queued_at: String = row.get(8)?;
    let started_at: Option<String> = row.get(9)?;
    let finished_at: Option<String> = row.get(10)?;
    let exit_code: Option<i32> = row.get(11)?;
    let reason: Option<String> = row.get(12)?;
    let log: String = row.get(13)?;
    let target: String = row.get(14)?;
    let remote_source: Option<String> = row.get(15)?;
    let fallback: Option<String> = row.get(16)?;
    Ok((|| {
        Ok(BuildJob {
            id: id.parse::<BuildJobId>().map_err(corrupt)?,
            project: project
                .map(|p| p.parse::<ProjectId>().map_err(corrupt))
                .transpose()?,
            task: task
                .map(|t| t.parse::<TaskId>().map_err(corrupt))
                .transpose()?,
            command,
            cwd: PathBuf::from(cwd),
            priority: BuildPriority::parse(&priority)
                .ok_or_else(|| corrupt(format!("build priority {priority}")))?,
            state: BuildState::parse(&state)
                .ok_or_else(|| corrupt(format!("build state {state}")))?,
            requested_by,
            queued_at: queued_at.parse::<Timestamp>().map_err(corrupt)?,
            started_at: opt_ts(started_at)?,
            finished_at: opt_ts(finished_at)?,
            exit_code,
            reason,
            log: PathBuf::from(log),
            target: BuildTarget::parse(&target)
                .ok_or_else(|| corrupt(format!("build target {target}")))?,
            remote_source,
            fallback,
        })
    })())
}

#[async_trait]
impl BuildStore for SqliteStore {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError> {
        let j = job.clone();
        self.call(move |c| {
            c.execute(
                &format!(
                    "INSERT INTO builds ({BUILD_COLUMNS}) VALUES \
                     (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"
                ),
                params![
                    j.id.to_string(),
                    j.project.map(|p| p.to_string()),
                    j.task.map(|t| t.to_string()),
                    j.command,
                    path_text(&j.cwd, "build directory")?,
                    j.priority.as_str(),
                    j.state.as_str(),
                    j.requested_by,
                    build_ts(j.queued_at),
                    j.started_at.map(build_ts),
                    j.finished_at.map(build_ts),
                    j.exit_code,
                    j.reason,
                    path_text(&j.log, "log")?,
                    j.target.to_string(),
                    j.remote_source,
                    j.fallback,
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError> {
        let j = job.clone();
        self.call(move |c| {
            Ok(c.execute(
                "UPDATE builds SET priority = ?2, state = ?3, started_at = ?4, \
                 finished_at = ?5, exit_code = ?6, reason = ?7, remote_source = ?8, \
                 fallback = ?9 WHERE id = ?1",
                params![
                    j.id.to_string(),
                    j.priority.as_str(),
                    j.state.as_str(),
                    j.started_at.map(build_ts),
                    j.finished_at.map(build_ts),
                    j.exit_code,
                    j.reason,
                    j.remote_source,
                    j.fallback,
                ],
            )
            .map_err(|e| sql_err(&e))?
                > 0)
        })
        .await
    }

    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {BUILD_COLUMNS} FROM builds WHERE id = ?1"),
                [id.to_string()],
                build_row,
            )
            .optional()
            .map_err(|e| sql_err(&e))?
            .transpose()
        })
        .await
    }

    async fn list_builds(
        &self,
        states: &[BuildState],
        limit: u32,
    ) -> Result<Vec<BuildJob>, PortError> {
        let states: Vec<&'static str> = states.iter().map(|s| s.as_str()).collect();
        self.call(move |c| {
            let filter = if states.is_empty() {
                String::new()
            } else {
                let marks = vec!["?"; states.len()].join(", ");
                format!("WHERE state IN ({marks})")
            };
            let mut stmt = c
                .prepare(&format!(
                    "SELECT {BUILD_COLUMNS} FROM builds {filter} \
                     ORDER BY queued_at DESC, id DESC LIMIT {limit}"
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(states.iter()), build_row)
                .map_err(|e| sql_err(&e))?;
            rows.map(|r| r.map_err(|e| sql_err(&e)).and_then(|j| j))
                .collect()
        })
        .await
    }
}

const REVIEW_COLUMNS: &str = "id, project_id, repo, number, title, author, url, base_ref, \
                              head_sha, effort, state, draft, reason, queued_at, started_at, \
                              finished_at, posted_at, guide_path, guide_content, model, \
                              priority, cost_micros, force_over_cap, agents, too_large, \
                              interruptions";

fn review_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ReviewRun, PortError>> {
    let id: String = row.get(0)?;
    let project: String = row.get(1)?;
    let repo: String = row.get(2)?;
    let number: i64 = row.get(3)?;
    let title: String = row.get(4)?;
    let author: String = row.get(5)?;
    let url: String = row.get(6)?;
    let base_ref: String = row.get(7)?;
    let head_sha: String = row.get(8)?;
    let effort: String = row.get(9)?;
    let state: String = row.get(10)?;
    let draft: Option<String> = row.get(11)?;
    let reason: Option<String> = row.get(12)?;
    let queued_at: String = row.get(13)?;
    let started_at: Option<String> = row.get(14)?;
    let finished_at: Option<String> = row.get(15)?;
    let posted_at: Option<String> = row.get(16)?;
    let guide_path: Option<String> = row.get(17)?;
    let guide_content: Option<String> = row.get(18)?;
    let model: Option<String> = row.get(19)?;
    let priority: String = row.get(20)?;
    let cost_micros: Option<i64> = row.get(21)?;
    let force_over_cap: bool = row.get(22)?;
    let agents: i64 = row.get(23)?;
    let too_large: Option<String> = row.get(24)?;
    let interruptions: i64 = row.get(25)?;
    Ok((|| {
        Ok(ReviewRun {
            id: id.parse::<ReviewId>().map_err(corrupt)?,
            project: project.parse::<ProjectId>().map_err(corrupt)?,
            repo: repo.parse::<RepoSlug>().map_err(corrupt)?,
            number: u64::try_from(number).map_err(corrupt)?,
            title,
            author,
            url,
            base_ref,
            head_sha,
            effort: Effort::parse(&effort)
                .ok_or_else(|| corrupt(format!("review effort {effort}")))?,
            state: ReviewState::parse(&state)
                .ok_or_else(|| corrupt(format!("review state {state}")))?,
            draft: draft
                .map(|d| serde_json::from_str::<ReviewDraft>(&d).map_err(corrupt))
                .transpose()?,
            reason,
            queued_at: queued_at.parse::<Timestamp>().map_err(corrupt)?,
            started_at: opt_ts(started_at)?,
            finished_at: opt_ts(finished_at)?,
            posted_at: opt_ts(posted_at)?,
            guide: match (guide_path, guide_content) {
                (Some(path), Some(content)) => Some(ReviewGuide { path, content }),
                (None, None) => None,
                _ => return Err(corrupt("a review guide without its path or content")),
            },
            model,
            priority: TaskPriority::parse(&priority)
                .ok_or_else(|| corrupt(format!("review priority {priority}")))?,
            cost_micros: cost_micros
                .map(|c| u64::try_from(c).map_err(corrupt))
                .transpose()?,
            force_over_cap,
            agents: u32::try_from(agents).map_err(corrupt)?,
            too_large: too_large
                .map(|t| serde_json::from_str::<TooLarge>(&t).map_err(corrupt))
                .transpose()?,
            interruptions: u32::try_from(interruptions).map_err(corrupt)?,
        })
    })())
}

fn too_large_json(too_large: Option<&TooLarge>) -> Result<Option<String>, PortError> {
    too_large
        .map(|t| {
            serde_json::to_string(t)
                .map_err(|e| PortError::internal(format!("cannot encode review size: {e}")))
        })
        .transpose()
}

fn draft_json(draft: Option<&ReviewDraft>) -> Result<Option<String>, PortError> {
    draft
        .map(|d| {
            serde_json::to_string(d)
                .map_err(|e| PortError::internal(format!("cannot encode review draft: {e}")))
        })
        .transpose()
}

#[async_trait]
impl ReviewStore for SqliteStore {
    async fn insert_review(&self, run: &ReviewRun) -> Result<(), PortError> {
        let r = run.clone();
        let draft = draft_json(r.draft.as_ref())?;
        let too_large = too_large_json(r.too_large.as_ref())?;
        self.call(move |c| {
            c.execute(
                &format!(
                    "INSERT INTO reviews ({REVIEW_COLUMNS}) VALUES \
                     (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
                     ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)"
                ),
                params![
                    r.id.to_string(),
                    r.project.to_string(),
                    r.repo.to_string(),
                    i64::try_from(r.number)
                        .map_err(|_| PortError::internal("pull request number out of range"))?,
                    r.title,
                    r.author,
                    r.url,
                    r.base_ref,
                    r.head_sha,
                    r.effort.as_str(),
                    r.state.as_str(),
                    draft,
                    r.reason,
                    build_ts(r.queued_at),
                    r.started_at.map(build_ts),
                    r.finished_at.map(build_ts),
                    r.posted_at.map(build_ts),
                    r.guide.as_ref().map(|g| g.path.as_str()),
                    r.guide.as_ref().map(|g| g.content.as_str()),
                    r.model.as_deref(),
                    r.priority.as_str(),
                    r.cost_micros
                        .map(i64::try_from)
                        .transpose()
                        .map_err(corrupt)?,
                    r.force_over_cap,
                    r.agents,
                    too_large,
                    r.interruptions,
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn update_review(&self, run: &ReviewRun) -> Result<bool, PortError> {
        let r = run.clone();
        let draft = draft_json(r.draft.as_ref())?;
        let too_large = too_large_json(r.too_large.as_ref())?;
        self.call(move |c| {
            Ok(c.execute(
                "UPDATE reviews SET state = ?2, draft = ?3, reason = ?4, started_at = ?5, \
                 finished_at = ?6, posted_at = ?7, head_sha = ?8, cost_micros = ?9, \
                 too_large = ?10, interruptions = ?11 WHERE id = ?1",
                params![
                    r.id.to_string(),
                    r.state.as_str(),
                    draft,
                    r.reason,
                    r.started_at.map(build_ts),
                    r.finished_at.map(build_ts),
                    r.posted_at.map(build_ts),
                    r.head_sha,
                    r.cost_micros
                        .map(i64::try_from)
                        .transpose()
                        .map_err(corrupt)?,
                    too_large,
                    r.interruptions,
                ],
            )
            .map_err(|e| sql_err(&e))?
                > 0)
        })
        .await
    }

    async fn get_review(&self, id: ReviewId) -> Result<Option<ReviewRun>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {REVIEW_COLUMNS} FROM reviews WHERE id = ?1"),
                [id.to_string()],
                review_row,
            )
            .optional()
            .map_err(|e| sql_err(&e))?
            .transpose()
        })
        .await
    }

    async fn delete_review(&self, id: ReviewId) -> Result<bool, PortError> {
        self.call(move |c| {
            Ok(
                c.execute("DELETE FROM reviews WHERE id = ?1", [id.to_string()])
                    .map_err(|e| sql_err(&e))?
                    > 0,
            )
        })
        .await
    }

    async fn list_reviews(
        &self,
        states: &[ReviewState],
        limit: u32,
    ) -> Result<Vec<ReviewRun>, PortError> {
        self.list_reviews_page(states, None, limit, 0).await
    }

    async fn list_reviews_page(
        &self,
        states: &[ReviewState],
        project: Option<ProjectId>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<ReviewRun>, PortError> {
        let states: Vec<String> = states.iter().map(|s| s.as_str().to_string()).collect();
        let project = project.map(|p| p.to_string());
        self.call(move |c| {
            let mut clauses = Vec::new();
            let mut bound: Vec<String> = Vec::new();
            if !states.is_empty() {
                let marks = vec!["?"; states.len()].join(", ");
                clauses.push(format!("state IN ({marks})"));
                bound.extend(states);
            }
            if let Some(pid) = project {
                clauses.push("project_id = ?".to_string());
                bound.push(pid);
            }
            let filter = if clauses.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", clauses.join(" AND "))
            };
            let mut stmt = c
                .prepare(&format!(
                    "SELECT {REVIEW_COLUMNS} FROM reviews {filter} \
                     ORDER BY queued_at DESC, id DESC LIMIT {limit} OFFSET {offset}"
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(bound.iter()), review_row)
                .map_err(|e| sql_err(&e))?;
            rows.map(|r| r.map_err(|e| sql_err(&e)).and_then(|j| j))
                .collect()
        })
        .await
    }
}

#[async_trait]
impl StateStore for SqliteStore {
    async fn get_state(&self, key: &str) -> Result<Option<Value>, PortError> {
        let key = key.to_string();
        self.call(move |c| {
            let text: Option<String> = c
                .query_row(
                    "SELECT value FROM daemon_state WHERE key = ?1",
                    [&key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| sql_err(&e))?;
            text.map(|t| serde_json::from_str(&t).map_err(corrupt))
                .transpose()
        })
        .await
    }

    async fn put_state(&self, key: &str, value: Option<&Value>) -> Result<(), PortError> {
        let key = key.to_string();
        let text = value.map(Value::to_string);
        self.call(move |c| {
            match text {
                Some(text) => c.execute(
                    "INSERT INTO daemon_state (key, value) VALUES (?1, ?2) \
                     ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                    params![key, text],
                ),
                None => c.execute("DELETE FROM daemon_state WHERE key = ?1", [key]),
            }
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }
}

fn opt_count(n: Option<u64>) -> Result<Option<i64>, PortError> {
    n.map(i64::try_from).transpose().map_err(corrupt)
}

fn cost_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<CostEntry, PortError>> {
    let ts: String = row.get(0)?;
    let project: Option<String> = row.get(1)?;
    let action: String = row.get(2)?;
    let reference: String = row.get(3)?;
    let model: Option<String> = row.get(4)?;
    let counts: [Option<i64>; 4] = [row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?];
    let cost: i64 = row.get(9)?;
    Ok((|| {
        let [input, output, read, write] =
            counts.map(|c| c.map(u64::try_from).transpose().map_err(corrupt));
        Ok(CostEntry {
            ts: ts.parse::<Timestamp>().map_err(corrupt)?,
            project: project
                .map(|p| p.parse::<ProjectId>().map_err(corrupt))
                .transpose()?,
            action: action.parse::<AgentClass>().map_err(corrupt)?,
            reference,
            usage: AgentUsage {
                model,
                input_tokens: input?,
                output_tokens: output?,
                cache_read_tokens: read?,
                cache_write_tokens: write?,
                cost_micros: u64::try_from(cost).map_err(corrupt)?,
            },
        })
    })())
}

#[async_trait]
impl CostStore for SqliteStore {
    async fn insert_cost(&self, entry: &CostEntry) -> Result<(), PortError> {
        let e = entry.clone();
        self.call(move |c| {
            let u = &e.usage;
            c.execute(
                "INSERT INTO cost_entries (ts, project_id, action, reference, model, \
                 input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_micros) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    build_ts(e.ts),
                    e.project.map(|p| p.to_string()),
                    e.action.as_str(),
                    e.reference,
                    u.model,
                    opt_count(u.input_tokens)?,
                    opt_count(u.output_tokens)?,
                    opt_count(u.cache_read_tokens)?,
                    opt_count(u.cache_write_tokens)?,
                    i64::try_from(u.cost_micros).map_err(corrupt)?,
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn list_costs(
        &self,
        since: Timestamp,
        project: Option<ProjectId>,
    ) -> Result<Vec<CostEntry>, PortError> {
        self.call(move |c| {
            let mut stmt = c
                .prepare(
                    "SELECT ts, project_id, action, reference, model, input_tokens, \
                     output_tokens, cache_read_tokens, cache_write_tokens, cost_micros \
                     FROM cost_entries WHERE ts >= ?1 AND (?2 IS NULL OR project_id = ?2) \
                     ORDER BY ts, id",
                )
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map(
                    params![build_ts(since), project.map(|p| p.to_string())],
                    cost_row,
                )
                .map_err(|e| sql_err(&e))?;
            rows.map(|r| r.map_err(|e| sql_err(&e)).and_then(|j| j))
                .collect()
        })
        .await
    }
}

/// The columns `id, name, description, graph, updated_at`.
fn workflow_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Workflow, PortError>> {
    let text = |i| r.get::<_, String>(i);
    let (id, name, description, graph, at) = (text(0)?, text(1)?, text(2)?, text(3)?, text(4)?);
    Ok((|| {
        Ok(Workflow {
            id: id.parse().map_err(corrupt)?,
            name,
            description,
            graph: serde_json::from_str(&graph).map_err(corrupt)?,
            updated_at: at.parse().map_err(corrupt)?,
        })
    })())
}

const WORKFLOW_COLUMNS: &str = "id, name, description, graph, updated_at";

#[async_trait]
impl WorkflowStore for SqliteStore {
    async fn save_workflow(&self, w: &Workflow) -> Result<(), PortError> {
        let (w, graph) = (w.clone(), json_text(&w.graph)?);
        self.call(move |c| {
            c.execute(
                "INSERT INTO workflows (id, name, description, graph, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (id) DO UPDATE SET \
                 name = excluded.name, description = excluded.description, \
                 graph = excluded.graph, updated_at = excluded.updated_at",
                params![
                    w.id.to_string(),
                    w.name,
                    w.description,
                    graph,
                    w.updated_at.to_string()
                ],
            )
            .map_err(|e| match sql_err(&e) {
                e if e.kind == PortErrorKind::Conflict => PortError::new(
                    PortErrorKind::Conflict,
                    format!("there already is a workflow called `{}`", w.name),
                ),
                e => e,
            })?;
            Ok(())
        })
        .await
    }

    async fn get_workflow(&self, id: WorkflowId) -> Result<Option<Workflow>, PortError> {
        self.call(move |c| {
            c.query_row(
                &format!("SELECT {WORKFLOW_COLUMNS} FROM workflows WHERE id = ?1"),
                [id.to_string()],
                workflow_row,
            )
            .optional()
            .map_err(|e| sql_err(&e))?
            .transpose()
        })
        .await
    }

    async fn list_workflows(&self) -> Result<Vec<Workflow>, PortError> {
        self.call(|c| {
            let mut stmt = c
                .prepare(&format!(
                    "SELECT {WORKFLOW_COLUMNS} FROM workflows ORDER BY name"
                ))
                .map_err(|e| sql_err(&e))?;
            let rows = stmt.query_map([], workflow_row).map_err(|e| sql_err(&e))?;
            rows.map(|r| r.map_err(|e| sql_err(&e)).and_then(|w| w))
                .collect()
        })
        .await
    }

    async fn delete_workflow(&self, id: WorkflowId) -> Result<bool, PortError> {
        self.call(move |c| {
            let gone = c
                .execute("DELETE FROM workflows WHERE id = ?1", [id.to_string()])
                .map_err(|e| sql_err(&e))?;
            Ok(gone > 0)
        })
        .await
    }

    async fn save_run(&self, run: &WorkflowRun) -> Result<(), PortError> {
        let (id, project, task) = (run.id, run.project, run.task);
        let (at, data) = (run.created_at, json_text(run)?);
        self.call(move |c| {
            c.execute(
                "INSERT INTO workflow_runs (id, project_id, task_id, created_at, data) \
                 VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (id) DO UPDATE SET data = excluded.data",
                params![
                    id.to_string(),
                    project.to_string(),
                    task.to_string(),
                    build_ts(at),
                    data
                ],
            )
            .map_err(|e| sql_err(&e))?;
            Ok(())
        })
        .await
    }

    async fn get_run(&self, id: WorkflowRunId) -> Result<Option<WorkflowRun>, PortError> {
        self.call(move |c| {
            let data = c
                .query_row(
                    "SELECT data FROM workflow_runs WHERE id = ?1",
                    [id.to_string()],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| sql_err(&e))?;
            data.map(|d| serde_json::from_str(&d).map_err(corrupt))
                .transpose()
        })
        .await
    }

    async fn list_runs(
        &self,
        project: Option<ProjectId>,
        task: Option<TaskId>,
    ) -> Result<Vec<WorkflowRun>, PortError> {
        self.call(move |c| {
            let mut stmt = c
                .prepare(
                    "SELECT data FROM workflow_runs WHERE (?1 IS NULL OR project_id = ?1) \
                     AND (?2 IS NULL OR task_id = ?2) ORDER BY created_at DESC, id DESC",
                )
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map(
                    params![project.map(|p| p.to_string()), task.map(|t| t.to_string())],
                    |r| r.get::<_, String>(0),
                )
                .map_err(|e| sql_err(&e))?;
            rows.map(|r| serde_json::from_str(&r.map_err(|e| sql_err(&e))?).map_err(corrupt))
                .collect()
        })
        .await
    }
}
