//! Background agent sessions: `claude -p` started by the daemon (for a phone, usually),
//! its output in `<dir>/<id>.log`, the list in `<dir>/sessions.json`. A session still
//! `running` in the file when the daemon starts was cut off: it is marked `failed`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use vett_api::SessionDto;
use vett_core::event::{EventKind, NewEvent};
use vett_core::ids::ProjectId;
use vett_core::services::events::EventLog;

use crate::error::ApiError;

/// Sessions kept in the list (and their logs on disk); older ones are forgotten.
const KEEP: usize = 50;

/// What to run.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    pub task_id: String,
    pub task: String,
    pub project: ProjectId,
    pub project_name: String,
    pub worktree: PathBuf,
    /// The program and its arguments (`claude -p ...`).
    pub argv: Vec<OsString>,
    /// `local`, or `device:<name>`.
    pub origin: String,
}

pub struct Sessions {
    dir: PathBuf,
    list: Mutex<Vec<SessionDto>>,
    events: Arc<EventLog>,
    counter: AtomicU64,
}

impl Sessions {
    pub fn open(dir: PathBuf, events: Arc<EventLog>) -> Self {
        let mut list: Vec<SessionDto> = std::fs::read(dir.join("sessions.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        for s in list.iter_mut().filter(|s| !s.is_finished()) {
            s.state = "failed".into();
        }
        Self {
            dir,
            list: Mutex::new(list),
            events,
            counter: AtomicU64::new(0),
        }
    }

    /// Newest first.
    pub fn list(&self) -> Vec<SessionDto> {
        let mut out = self.lock().clone();
        out.reverse();
        out
    }

    pub fn get(&self, id: &str) -> Result<SessionDto, ApiError> {
        self.lock()
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("no session {id}")))
    }

    pub fn log_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.log"))
    }

    /// Starts `spec` and returns it as `running`; `session.started` and, when it ends,
    /// `session.finished` are emitted.
    pub async fn start(self: &Arc<Self>, spec: SessionSpec) -> Result<SessionDto, ApiError> {
        let Some((program, args)) = spec.argv.split_first() else {
            return Err(ApiError::internal("empty session command"));
        };
        std::fs::create_dir_all(&self.dir).map_err(|e| {
            ApiError::internal(format!("cannot create {}: {e}", self.dir.display()))
        })?;
        let id = format!(
            "s{}{}",
            jiff::Timestamp::now().as_millisecond(),
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        let log = self.log_path(&id);
        let out = std::fs::File::create(&log)
            .map_err(|e| ApiError::internal(format!("cannot create {}: {e}", log.display())))?;
        let err = out
            .try_clone()
            .map_err(|e| ApiError::internal(format!("cannot open {}: {e}", log.display())))?;
        let mut child = tokio::process::Command::new(program)
            .args(args)
            .current_dir(&spec.worktree)
            .env(vett_launch::TASK_VAR, &spec.task)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .process_group(0)
            .spawn()
            .map_err(|e| {
                ApiError::invalid(format!(
                    "cannot start {}: {e}",
                    Path::new(program).display()
                ))
            })?;
        let session = SessionDto {
            id: id.clone(),
            task_id: spec.task_id.clone(),
            task: spec.task.clone(),
            project: spec.project_name.clone(),
            state: "running".into(),
            started_at: jiff::Timestamp::now().to_string(),
            finished_at: None,
            exit_code: None,
            origin: spec.origin.clone(),
        };
        self.update(|list| {
            list.push(session.clone());
            let over = list.len().saturating_sub(KEEP);
            for old in list.drain(..over) {
                let _ = std::fs::remove_file(self.log_path(&old.id));
            }
        });
        self.emit(EventKind::SessionStarted, &spec, &session).await;

        let me = Arc::clone(self);
        tokio::spawn(async move {
            let status = child.wait().await;
            let code = status
                .as_ref()
                .ok()
                .and_then(std::process::ExitStatus::code);
            let mut ended = None;
            me.update(|list| {
                if let Some(s) = list.iter_mut().find(|s| s.id == id) {
                    s.state = if status.is_ok() { "finished" } else { "failed" }.into();
                    s.exit_code = code;
                    s.finished_at = Some(jiff::Timestamp::now().to_string());
                    ended = Some(s.clone());
                }
            });
            if let Some(s) = ended {
                me.emit(EventKind::SessionFinished, &spec, &s).await;
            }
        });
        Ok(session)
    }

    async fn emit(&self, kind: EventKind, spec: &SessionSpec, s: &SessionDto) {
        let payload = json!({
            "id": s.id,
            "task": s.task,
            "task_id": s.task_id,
            "how": "background",
            "origin": s.origin,
            "exit_code": s.exit_code,
            "state": s.state,
        });
        if let Err(e) = self
            .events
            .emit(NewEvent {
                kind,
                project: Some(spec.project),
                payload,
            })
            .await
        {
            tracing::warn!("recording {}: {e}", kind.as_str());
        }
    }

    fn update(&self, f: impl FnOnce(&mut Vec<SessionDto>)) {
        let mut list = self.lock();
        f(&mut list);
        let text = serde_json::to_vec_pretty(&*list).unwrap_or_default();
        drop(list);
        if let Err(e) = std::fs::write(self.dir.join("sessions.json"), text) {
            tracing::warn!("saving the session list: {e}");
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<SessionDto>> {
        self.list
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
