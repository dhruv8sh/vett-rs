//! Package executables: the host that runs them, wired to the daemon's primitives, event
//! bus and frontends. See `docs/packages.md`.

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::broadcast;
use vett_api::PackageNotice;
use vett_engine::{Caller as EngineCaller, Cx, Mode, Registry, Services, Source};
use vett_host::{Backend, Caller, Context, Error, Host, Options, ProjectRef};

use crate::state::{AppState, WeakState};

/// Notices a slow frontend may fall behind by.
const NOTICE_BACKLOG: usize = 256;

/// The running packages.
pub struct Packages {
    pub host: Host,
    notices: broadcast::Sender<PackageNotice>,
}

impl Packages {
    /// What frontends should hear about.
    pub fn notices(&self) -> broadcast::Receiver<PackageNotice> {
        self.notices.subscribe()
    }
}

struct Daemon {
    state: WeakState,
    registry: Registry,
    notices: broadcast::Sender<PackageNotice>,
}

fn code<T: serde::Serialize>(kind: T) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "failed".into())
}

#[async_trait::async_trait]
impl Backend for Daemon {
    async fn primitive(
        &self,
        caller: &Caller,
        context: &Context,
        name: &str,
        args: Value,
    ) -> Result<Value, Error> {
        let Some(state) = self.state.upgrade() else {
            return Err(Error::new("unavailable", "the daemon is stopping"));
        };
        let services = Services::new()
            .with(Arc::new(state.downgrade()))
            .with(Arc::new(crate::prims::local::Notifier(
                state.notifier.clone(),
            )));
        // The person approved this exact binary, which runs as them anyway: the grant is
        // what they approved, with no narrower ceiling.
        let cx = Cx::new(
            Arc::new(services),
            state.journal.clone(),
            EngineCaller::new(caller.package.as_str(), Source::UserGlobal),
            caller.caps,
        )
        .with_initiator(context.initiator())
        .with_mode(if context.dry_run() {
            Mode::DryRun
        } else {
            Mode::Live
        })
        .with_trace(context.trace())
        .with_depth(context.depth())
        .map_err(|e| Error::new(code(e.kind), e.message.to_string()))?;
        // A primitive without arguments wants `null`; packages may well send `{}`, and the
        // other way round. Decoding fails before anything runs, so trying again is safe.
        let other = match &args {
            Value::Null => Some((Value::Object(serde_json::Map::new()), "invalid type: null")),
            Value::Object(o) if o.is_empty() => Some((Value::Null, "expected unit")),
            _ => None,
        };
        let mut result = self.registry.call(cx.clone(), name, args).await;
        if let (Err(e), Some((args, reason))) = (&result, other)
            && e.message.contains(reason)
        {
            result = self.registry.call(cx, name, args).await;
        }
        result.map_err(|e| Error::new(code(e.kind), e.message.to_string()))
    }

    fn notice(&self, notice: PackageNotice) {
        // An error only means no frontend is listening.
        let _ = self.notices.send(notice);
    }
}

async fn projects(state: &AppState) -> Vec<ProjectRef> {
    match state.projects.list().await {
        Ok(projects) => projects
            .into_iter()
            .map(|p| ProjectRef {
                id: p.id.to_string(),
                name: p.name,
                root: p.root,
                repo: p.repo.map(|r| r.to_string()),
            })
            .collect(),
        Err(e) => {
            tracing::warn!(%e, "cannot list projects for package events");
            Vec::new()
        }
    }
}

/// Delivers daemon events to the packages that subscribe to them.
async fn bridge_events(
    state: WeakState,
    host: Host,
    mut events: broadcast::Receiver<vett_core::event::Event>,
) {
    loop {
        let e = match events.recv().await {
            Ok(e) => e,
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                tracing::warn!(missed, "package events lagged");
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(state) = state.upgrade() else { return };
        let project = match &e.project {
            Some(id) => {
                let id = id.to_string();
                let found = projects(&state).await.into_iter().find(|p| p.id == id);
                // A removed project still scopes: only unscoped packages hear of it.
                Some(found.unwrap_or(ProjectRef {
                    name: id.clone(),
                    id,
                    root: std::path::PathBuf::new(),
                    repo: None,
                }))
            }
            None => None,
        };
        let kind = e.kind.as_str();
        let payload = serde_json::json!({
            "seq": e.seq,
            "at": e.at.to_string(),
            "kind": kind,
            "project": e.project.as_ref().map(ToString::to_string),
            "payload": e.payload,
        });
        host.emit(kind, &payload, project.as_ref());
    }
}

/// Starts the packages of `vett.ron` and installs them in the state.
pub async fn start(state: &AppState) -> anyhow::Result<Arc<Packages>> {
    let (notices, _) = broadcast::channel(NOTICE_BACKLOG);
    let backend = Arc::new(Daemon {
        state: state.downgrade(),
        registry: crate::prims::registry()?,
        notices: notices.clone(),
    });
    let events = state.bus.subscribe();
    let host = Host::start(Options::new(state.paths.clone()), backend).await;
    tokio::spawn(bridge_events(state.downgrade(), host.clone(), events));
    let packages = Arc::new(Packages { host, notices });
    if state.packages.set(packages.clone()).is_err() {
        anyhow::bail!("packages started twice");
    }
    Ok(packages)
}
