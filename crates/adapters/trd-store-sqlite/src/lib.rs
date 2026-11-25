//! `Store` backed by a single SQLite file.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, params};
use trd_core::Timestamp;
use trd_core::error::{PortError, PortErrorKind};
use trd_core::event::{Event, EventKind, NewEvent};
use trd_core::ids::ProjectId;
use trd_core::ports::Store;
use trd_core::project::{Project, RepoSlug};

const MIGRATIONS: &[&str] = &[r"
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
"];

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
        Self::init(Connection::open_in_memory().map_err(|e| sql_err(&e))?)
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

fn migrate(conn: &mut Connection) -> Result<(), PortError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| sql_err(&e))?;
    let current =
        usize::try_from(version).map_err(|_| PortError::internal("negative schema version"))?;
    if current > MIGRATIONS.len() {
        return Err(PortError::new(
            PortErrorKind::Invalid,
            format!(
                "database schema version {current} is newer than this trd supports ({})",
                MIGRATIONS.len()
            ),
        )
        .with_hint("upgrade trd to the latest version"));
    }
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
        Ok(Project {
            id: self.id.parse::<ProjectId>().map_err(corrupt)?,
            name: self.name,
            root: PathBuf::from(self.root),
            repo: RepoSlug::new(self.owner, self.repo),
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
            c.execute(
                &format!(
                    "INSERT INTO projects ({PROJECT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
                ),
                params![
                    p.id.to_string(),
                    p.name,
                    root,
                    p.repo.owner,
                    p.repo.name,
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
            Ok(
                c.execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])
                    .map_err(|e| sql_err(&e))?
                    > 0,
            )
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
            let mut stmt = c
                .prepare("SELECT seq, at, kind, project_id, payload FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2")
                .map_err(|e| sql_err(&e))?;
            let rows = stmt
                .query_map(params![i64::try_from(after_seq).unwrap_or(i64::MAX), limit], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(|e| sql_err(&e))?;
            rows.map(|row| {
                let (seq, at, kind, project, payload) = row.map_err(|e| sql_err(&e))?;
                Ok(Event {
                    seq: u64::try_from(seq).map_err(corrupt)?,
                    at: at.parse().map_err(corrupt)?,
                    kind: EventKind::parse(&kind).ok_or_else(|| corrupt(format!("unknown event kind `{kind}`")))?,
                    project: project.map(|p| p.parse::<ProjectId>()).transpose().map_err(corrupt)?,
                    payload: serde_json::from_str(&payload).map_err(corrupt)?,
                })
            })
            .collect()
        })
        .await
    }
}
