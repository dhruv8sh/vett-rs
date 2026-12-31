//! Keeps one package running: verify, start, initialise, and restart with backoff when it
//! dies, until told to stop.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use vett_api::PackageState;
use vett_sdk::protocol::{Call, Declaration, PROTOCOL_VERSION};

use crate::context::Context;
use crate::process::{self, Conn, Inbound, Process};
use crate::trust::hash_file;

/// How long things may take. The defaults suit real use; tests shorten them.
#[derive(Debug, Clone, Copy)]
pub struct Timings {
    pub init: Duration,
    /// Rows, commands, actions, functions and events.
    pub request: Duration,
    /// Drawing and commands.
    pub ui: Duration,
    /// Between asking a package to stop and killing it.
    pub shutdown: Duration,
    pub backoff: Duration,
    pub max_backoff: Duration,
    /// Failures in a row before giving up.
    pub max_failures: u32,
    /// Running this long forgets earlier failures.
    pub stable: Duration,
    /// How often config, manifests and binaries are checked for changes.
    pub watch: Duration,
    /// How long a request waits for a package that is still starting.
    pub ready: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            init: Duration::from_secs(10),
            request: Duration::from_secs(60),
            ui: Duration::from_secs(10),
            shutdown: Duration::from_secs(2),
            backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            max_failures: 5,
            stable: Duration::from_secs(60),
            watch: Duration::from_secs(1),
            ready: Duration::from_secs(5),
        }
    }
}

/// Everything needed to run an approved package.
pub(crate) struct Spec {
    pub name: String,
    pub dir: PathBuf,
    pub binary: PathBuf,
    /// The approved hash: only a binary with it is executed.
    pub hash: String,
    pub config: Value,
    /// Where approved binaries are copied to and run from.
    pub cache: PathBuf,
    pub log: PathBuf,
    pub timings: Timings,
}

#[derive(Clone)]
pub(crate) struct Status {
    pub state: PackageState,
    pub error: Option<String>,
    /// Set while running.
    pub conn: Option<Arc<Conn>>,
}

pub(crate) struct Supervisor {
    pub status: watch::Receiver<Status>,
    /// From the last successful start: tabs stay listed while the package restarts.
    pub declaration: Arc<RwLock<Option<Arc<Declaration>>>>,
    stop: watch::Sender<bool>,
    task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl Supervisor {
    pub(crate) fn start(
        spec: Spec,
        inbound: Arc<dyn Inbound>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (status, rx) = watch::channel(Status {
            state: PackageState::Starting,
            error: None,
            conn: None,
        });
        let (stop, stopped) = watch::channel(false);
        let declaration = Arc::new(RwLock::new(None));
        let run = Run {
            spec,
            inbound,
            status,
            stopped,
            declaration: declaration.clone(),
            changed: Box::new(changed),
        };
        Self {
            status: rx,
            declaration,
            stop,
            task: tokio::sync::Mutex::new(Some(tokio::spawn(run.run()))),
        }
    }

    pub(crate) async fn stop(&self) {
        self.stop.send_replace(true);
        if let Some(task) = self.task.lock().await.take() {
            let _ = task.await;
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}

struct Run {
    spec: Spec,
    inbound: Arc<dyn Inbound>,
    status: watch::Sender<Status>,
    stopped: watch::Receiver<bool>,
    declaration: Arc<RwLock<Option<Arc<Declaration>>>>,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Run {
    fn set(&self, state: PackageState, error: Option<String>, conn: Option<Arc<Conn>>) {
        self.status.send_replace(Status { state, error, conn });
        (self.changed)();
    }

    async fn run(self) {
        let mut stopped = self.stopped.clone();
        let mut failures = 0;
        let mut error = None;
        loop {
            self.set(PackageState::Starting, error.clone(), None);
            let started = tokio::select! {
                () = stop(&mut stopped) => return,
                started = self.launch() => started,
            };
            let why = match started {
                Ok(mut process) => {
                    let since = Instant::now();
                    self.set(PackageState::Running, None, Some(process.conn.clone()));
                    let why = tokio::select! {
                        () = stop(&mut stopped) => {
                            self.shut_down(process).await;
                            return;
                        }
                        why = process.conn.broken() => why,
                        exit = process.child.wait() => match exit {
                            Ok(status) => format!("it exited ({status})"),
                            Err(e) => format!("it cannot be waited for: {e}"),
                        },
                    };
                    // An exit is often noticed first as its output closing.
                    let exited =
                        tokio::time::timeout(Duration::from_millis(200), process.child.wait())
                            .await
                            .ok()
                            .and_then(Result::ok);
                    process.kill();
                    let _ = process.child.wait().await;
                    if since.elapsed() >= self.spec.timings.stable {
                        failures = 0;
                    }
                    match exited {
                        Some(status) => format!("it exited ({status})"),
                        None => why,
                    }
                }
                Err(why) => why,
            };
            failures += 1;
            tracing::warn!(package = %self.spec.name, failures, %why, "package failed");
            let why = format!("{why} (see {})", self.spec.log.display());
            if failures >= self.spec.timings.max_failures {
                self.set(PackageState::Failed, Some(why), None);
                stop(&mut stopped).await;
                return;
            }
            error = Some(why);
            self.set(PackageState::Starting, error.clone(), None);
            let wait = self
                .spec
                .timings
                .backoff
                .saturating_mul(1 << (failures - 1).min(16))
                .min(self.spec.timings.max_backoff);
            tokio::select! {
                () = stop(&mut stopped) => return,
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    /// Starts the approved binary and initialises it.
    async fn launch(&self) -> Result<Process, String> {
        let spec = &self.spec;
        let (binary, cache, hash) = (spec.binary.clone(), spec.cache.clone(), spec.hash.clone());
        let program = tokio::task::spawn_blocking(move || pin(&binary, &cache, &hash))
            .await
            .map_err(|e| e.to_string())??;
        if let Some(dir) = spec.log.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let process = process::spawn(
            &program,
            &spec.name,
            &spec.dir,
            &spec.log,
            self.inbound.clone(),
        )
        .await
        .map_err(|e| format!("cannot start: {e}"))?;
        let init = Call::Init {
            protocol: PROTOCOL_VERSION,
            config: spec.config.clone(),
        };
        let answer = process
            .conn
            .request(init, Context::hook(), spec.timings.init)
            .await
            .map_err(|e| format!("cannot initialise: {e}"))?;
        let declaration: Declaration = serde_json::from_value(answer)
            .map_err(|e| format!("cannot initialise: invalid declaration: {e}"))?;
        if declaration.protocol != PROTOCOL_VERSION {
            return Err(format!(
                "it speaks protocol {}, vett {PROTOCOL_VERSION}: rebuild it",
                declaration.protocol
            ));
        }
        *self
            .declaration
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(declaration));
        Ok(process)
    }

    async fn shut_down(&self, mut process: Process) {
        let limit = self.spec.timings.shutdown;
        let polite = async {
            let _ = process
                .conn
                .request(Call::Shutdown, Context::hook(), limit)
                .await;
            let _ = process.child.wait().await;
        };
        let _ = tokio::time::timeout(limit, polite).await;
        process.kill();
        let _ = process.child.wait().await;
    }
}

async fn stop(stopped: &mut watch::Receiver<bool>) {
    let _ = stopped.wait_for(|s| *s).await;
}

/// A private copy of the binary whose hash is `hash`, so what runs is exactly what was
/// approved even if the original is rewritten meanwhile.
pub(crate) fn pin(binary: &Path, cache: &Path, hash: &str) -> Result<PathBuf, String> {
    let pinned = cache.join(hash);
    if hash_file(&pinned).is_ok_and(|h| h == hash) {
        return Ok(pinned);
    }
    let copy = || -> io::Result<String> {
        fs::create_dir_all(cache)?;
        // Older versions are of no further use.
        for old in fs::read_dir(cache)?.flatten() {
            let _ = fs::remove_file(old.path());
        }
        let tmp = cache.join(format!("{hash}.tmp"));
        fs::copy(binary, &tmp)?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700))?;
        let got = hash_file(&tmp)?;
        if got == hash {
            fs::rename(&tmp, &pinned)?;
        } else {
            fs::remove_file(&tmp)?;
        }
        Ok(got)
    };
    match copy() {
        Ok(got) if got == hash => Ok(pinned),
        Ok(_) => Err("its binary changed since it was approved".to_owned()),
        Err(e) => Err(format!("cannot prepare {}: {e}", binary.display())),
    }
}
