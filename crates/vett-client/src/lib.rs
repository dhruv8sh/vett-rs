//! Typed client for the vett daemon's API: over its Unix socket, or (feature `remote`) over
//! TLS from a paired device.

mod authoring;
mod error;
mod focus_groups;
mod forge;
mod milestones;
pub mod models;
mod packages;
#[cfg(feature = "remote")]
mod remote;
mod reviews;
mod scripts;
mod selection;
mod settings;
mod sse;
mod tasks;
mod workflows;
mod worktrees;

use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;
use http_body_util::{BodyExt, BodyStream, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{CONTENT_TYPE, HOST};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::net::UnixStream;
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope, VERSION, routes};

pub use error::ClientError;
#[cfg(feature = "remote")]
pub use remote::{
    PairError, RemoteEndpoint, fingerprint, fingerprint_hex, pair, pair_with, parse_fingerprint,
};

/// Variables that point git at a specific repository. The CLI may run from a git hook with
/// these set; the long-lived daemon must not inherit them (nor the caller's cwd).
const GIT_REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];
pub use sse::{EventStream, Since};
pub use tasks::SUGGEST_BASE_TIMEOUT;

/// What the daemon said about its version on the last response this client received.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DaemonVersion {
    /// No response yet (or none at all: the daemon was never reached).
    #[default]
    NotSeen,
    /// The daemon answered without an `x-vett-version` header: it predates the version
    /// handshake, so it is older than any binary that has one.
    Unreported,
    /// The `x-vett-version` header of the last response.
    Reported(String),
}

#[derive(Debug, Clone)]
pub struct Autostart {
    pub program: PathBuf,
    pub log_file: PathBuf,
    /// Where a daemon that fails to start leaves its error (an [`ErrorBody`] as JSON).
    pub startup_error: PathBuf,
    /// How long to wait for the socket while the daemon is (or another one is) starting.
    pub wait: Duration,
}

/// How long connecting to the socket may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a request may take to be answered in full (event streams: their response headers).
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(120);

const STUCK_HINT: &str = "the daemon may be stuck; stop it with `vett daemon stop`";

#[derive(Debug, Clone)]
pub struct Client {
    /// The daemon's socket, or for a paired device `vett+tls://host:port`, to say in errors.
    socket: PathBuf,
    #[cfg(feature = "remote")]
    remote: Option<std::sync::Arc<remote::Remote>>,
    autostart: Option<Autostart>,
    connect_timeout: Duration,
    response_timeout: Duration,
    daemon_version: std::sync::Arc<std::sync::Mutex<DaemonVersion>>,
    daemon_build: std::sync::Arc<std::sync::Mutex<Option<String>>>,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            #[cfg(feature = "remote")]
            remote: None,
            autostart: None,
            connect_timeout: CONNECT_TIMEOUT,
            response_timeout: RESPONSE_TIMEOUT,
            daemon_version: std::sync::Arc::default(),
            daemon_build: std::sync::Arc::default(),
        }
    }

    /// A client of the daemon this device is paired with.
    #[cfg(feature = "remote")]
    pub fn remote(endpoint: RemoteEndpoint) -> Self {
        Self {
            socket: format!("vett+tls://{}", endpoint.addr).into(),
            remote: Some(std::sync::Arc::new(remote::Remote::new(endpoint))),
            connect_timeout: remote::CONNECT_TIMEOUT,
            ..Self::new("")
        }
    }

    /// Overrides [`CONNECT_TIMEOUT`] and [`RESPONSE_TIMEOUT`]. Either one expiring is
    /// reported as `DaemonUnavailable`.
    #[must_use]
    pub fn with_timeouts(mut self, connect: Duration, response: Duration) -> Self {
        self.connect_timeout = connect;
        self.response_timeout = response;
        self
    }

    #[must_use]
    pub fn with_autostart(mut self, autostart: Autostart) -> Self {
        self.autostart = Some(autostart);
        self
    }

    /// The agent sessions of the same daemon. It starts none: ask it something first.
    pub fn sessions(&self) -> vett_session::Client {
        vett_session::Client::new(self.socket.with_file_name(vett_paths::SESSIONS_SOCKET))
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.call(Method::GET, path, None).await
    }

    fn with_query<Q: Serialize>(path: &str, query: &Q) -> Result<String, ClientError> {
        let qs =
            serde_urlencoded::to_string(query).map_err(|e| ClientError::Protocol(e.to_string()))?;
        Ok(if qs.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{qs}")
        })
    }

    pub async fn get_query<Q: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<T, ClientError> {
        let full = Self::with_query(path, query)?;
        self.get(&full).await
    }

    pub async fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let bytes = serde_json::to_vec(body).map_err(|e| ClientError::Protocol(e.to_string()))?;
        self.call(Method::POST, path, Some(bytes)).await
    }

    pub async fn post_query<Q: Serialize, B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        query: &Q,
        body: &B,
    ) -> Result<T, ClientError> {
        let full = Self::with_query(path, query)?;
        self.post(&full, body).await
    }

    pub async fn put<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let bytes = serde_json::to_vec(body).map_err(|e| ClientError::Protocol(e.to_string()))?;
        self.call(Method::PUT, path, Some(bytes)).await
    }

    pub async fn put_query<Q: Serialize, B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        query: &Q,
        body: &B,
    ) -> Result<T, ClientError> {
        let full = Self::with_query(path, query)?;
        self.put(&full, body).await
    }

    pub async fn post_empty<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.call(Method::POST, path, None).await
    }

    pub async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.call(Method::DELETE, path, None).await
    }

    pub async fn delete_query<Q: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<T, ClientError> {
        let full = Self::with_query(path, query)?;
        self.delete(&full).await
    }

    /// One request, answered in full within the response timeout.
    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<T, ClientError> {
        self.call_within(self.response_timeout, method, path, body)
            .await
    }

    /// One request, answered in full within `limit`.
    async fn call_within<T: DeserializeOwned>(
        &self,
        limit: Duration,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<T, ClientError> {
        let answered = async { decode(self.send(method, path, body).await?).await };
        tokio::time::timeout(limit, answered)
            .await
            .map_err(|_| self.not_responding(limit))?
    }

    fn not_responding(&self, waited: Duration) -> ClientError {
        ClientError::DaemonUnavailable {
            socket: self.socket.clone(),
            reason: format!(
                "the daemon did not respond within {:.1}s",
                waited.as_secs_f32()
            ),
            hint: Some(STUCK_HINT.to_string()),
        }
    }

    /// Daemon events from `since` on. The stream resumes by itself (without ever starting a
    /// daemon) when the daemon ends it early, and ends when the daemon shuts down.
    pub async fn events(&self, since: Since) -> Result<EventStream, ClientError> {
        let first = self.open_events(since).await?;
        let resume = Self {
            autostart: None,
            ..self.clone()
        };
        Ok(sse::resuming(resume, first, since))
    }

    async fn open_events(&self, since: Since) -> Result<sse::Blocks, ClientError> {
        let path = match since {
            Since::Now => format!("{}?tail=true", routes::EVENTS),
            Since::After(seq) => format!("{}?after={seq}", routes::EVENTS),
        };
        // The stream itself may stay quiet forever; only its response headers are timed.
        let resp = tokio::time::timeout(self.response_timeout, self.send(Method::GET, &path, None))
            .await
            .map_err(|_| self.not_responding(self.response_timeout))??;
        if !resp.status().is_success() {
            return Err(error_from(resp).await);
        }
        Ok(sse::blocks(Box::pin(BodyStream::new(resp.into_body()))))
    }

    pub(crate) async fn open_json_stream<Q: Serialize, T: DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<
        std::pin::Pin<Box<dyn futures::Stream<Item = Result<T, ClientError>> + Send>>,
        ClientError,
    > {
        let qs =
            serde_urlencoded::to_string(query).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let full = if qs.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{qs}")
        };
        let resp = tokio::time::timeout(self.response_timeout, self.send(Method::GET, &full, None))
            .await
            .map_err(|_| self.not_responding(self.response_timeout))??;
        if !resp.status().is_success() {
            return Err(error_from(resp).await);
        }
        Ok(sse::json_blocks(Box::pin(BodyStream::new(
            resp.into_body(),
        ))))
    }

    pub(crate) fn unavailable(&self, reason: impl std::fmt::Display) -> ClientError {
        ClientError::DaemonUnavailable {
            socket: self.socket.clone(),
            reason: reason.to_string(),
            hint: None,
        }
    }

    /// The headers of every request.
    fn request(&self) -> hyper::http::request::Builder {
        let builder = Request::builder()
            .header(HOST, "vett")
            .header("x-vett-version", VERSION)
            .header(
                vett_api::build::BUILD_HEADER,
                vett_api::build::fingerprint(),
            );
        #[cfg(feature = "remote")]
        if let Some(remote) = &self.remote {
            return builder.header(hyper::header::AUTHORIZATION, remote.authorization());
        }
        builder
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<Response<Incoming>, ClientError> {
        let mut sender = self.connect().await?;
        let mut builder = self.request().method(method).uri(path);
        if body.is_some() {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }
        let request = builder
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let response = sender
            .send_request(request)
            .await
            .map_err(|e| self.unavailable(e))?;
        let seen = match response.headers().get("x-vett-version") {
            Some(v) => DaemonVersion::Reported(String::from_utf8_lossy(v.as_bytes()).into_owned()),
            None => DaemonVersion::Unreported,
        };
        *self
            .daemon_version
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = seen;
        *self
            .daemon_build
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = response
            .headers()
            .get(vett_api::build::BUILD_HEADER)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        Ok(response)
    }

    /// What the daemon reported about its version on the last response.
    pub fn daemon_version(&self) -> DaemonVersion {
        self.daemon_version
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The `x-vett-build` fingerprint of the last response, if it had one.
    pub fn daemon_build(&self) -> Option<String> {
        self.daemon_build
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn connect(&self) -> Result<SendRequest<Full<Bytes>>, ClientError> {
        #[cfg(feature = "remote")]
        if let Some(remote) = &self.remote {
            return self.handshake(self.dial(remote).await?).await;
        }
        // Never talk to a socket in a directory another user could have planted it in.
        if let Some(dir) = self.socket.parent() {
            vett_paths::check_private_dir(dir).map_err(|e| {
                ClientError::Api(
                    ErrorBody::new(ErrorCode::Invalid, e.to_string()).with_hint(e.hint()),
                )
            })?;
        }
        let connected =
            tokio::time::timeout(self.connect_timeout, UnixStream::connect(&self.socket))
                .await
                .map_err(|_| self.not_responding(self.connect_timeout))?;
        let stream = match connected {
            Ok(stream) => stream,
            Err(first) => match &self.autostart {
                Some(autostart) => self.start_daemon(autostart).await?,
                None => return Err(self.unavailable(first)),
            },
        };
        self.handshake(stream).await
    }

    async fn handshake<S>(&self, stream: S) -> Result<SendRequest<Full<Bytes>>, ClientError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| self.unavailable(e))?;
        tokio::spawn(async move {
            let _ = conn.with_upgrades().await;
        });
        Ok(sender)
    }

    #[cfg(feature = "remote")]
    async fn dial(
        &self,
        remote: &remote::Remote,
    ) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, ClientError> {
        tokio::time::timeout(self.connect_timeout, remote.connect())
            .await
            .map_err(|_| self.not_responding(self.connect_timeout))?
            .map_err(|e| self.unavailable(e))
    }

    /// The tab-model session of a paired device, on a connection of its own.
    #[cfg(feature = "remote")]
    pub async fn models(
        &self,
        client: vett_protocol::ClientInfo,
    ) -> Result<models::ModelSession, models::ModelError> {
        let refused = |e: ClientError| models::ModelError::Refused(e.to_string());
        let request = self
            .request()
            .uri(routes::MODELS)
            .header(hyper::header::CONNECTION, "upgrade")
            .header(hyper::header::UPGRADE, routes::MODELS_PROTOCOL)
            .body(Full::new(Bytes::new()))
            .map_err(|e| models::ModelError::Protocol(e.to_string()))?;
        let open = async {
            let mut sender = self.connect().await.map_err(refused)?;
            let answer = sender.send_request(request).await;
            let answer = answer.map_err(|e| refused(self.unavailable(e)))?;
            if answer.status() != StatusCode::SWITCHING_PROTOCOLS {
                return Err(refused(error_from(answer).await));
            }
            let stream = hyper::upgrade::on(answer)
                .await
                .map_err(|e| models::ModelError::Protocol(e.to_string()))?;
            models::open(TokioIo::new(stream), client).await
        };
        tokio::time::timeout(remote::SESSION_TIMEOUT, open)
            .await
            .map_err(|_| refused(self.not_responding(remote::SESSION_TIMEOUT)))?
    }

    async fn start_daemon(&self, autostart: &Autostart) -> Result<UnixStream, ClientError> {
        if let Some(dir) = autostart.log_file.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| self.unavailable(format!("cannot create {}: {e}", dir.display())))?;
        }
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&autostart.log_file)
            .map_err(|e| {
                self.unavailable(format!("cannot open {}: {e}", autostart.log_file.display()))
            })?;
        let log_err = log.try_clone().map_err(|e| self.unavailable(e))?;
        let mut command = std::process::Command::new(&autostart.program);
        for key in GIT_REPO_ENV {
            command.env_remove(key);
        }
        let mut child = command
            .arg("daemon")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .process_group(0)
            .spawn()
            .map_err(|e| {
                self.unavailable(format!(
                    "cannot start `{}`: {e}",
                    autostart.program.display()
                ))
            })?;

        let spawned_at = SystemTime::now();
        let deadline = Instant::now() + autostart.wait;
        loop {
            if let Ok(stream) = UnixStream::connect(&self.socket).await {
                return Ok(stream);
            }
            if let Ok(Some(status)) = child.try_wait() {
                // A child that lost the lock to a concurrent start exits with `conflict`; the
                // winner may still be starting up, so keep waiting. Any other exit is final.
                if status.code() != Some(i32::from(ErrorCode::Conflict.exit_code())) {
                    if let Ok(stream) = UnixStream::connect(&self.socket).await {
                        return Ok(stream);
                    }
                    return Err(self.startup_failure(autostart, status, spawned_at));
                }
            }
            if Instant::now() >= deadline {
                return Err(ClientError::DaemonUnavailable {
                    socket: self.socket.clone(),
                    reason: format!(
                        "the daemon did not start within {:.1}s",
                        autostart.wait.as_secs_f32()
                    ),
                    hint: Some(format!("see {}", autostart.log_file.display())),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The daemon's own startup error if it left one, else its exit status and log path.
    fn startup_failure(
        &self,
        autostart: &Autostart,
        status: ExitStatus,
        spawned_at: SystemTime,
    ) -> ClientError {
        let log_hint = format!("see {}", autostart.log_file.display());
        // Ignore an error file left by an earlier failed start (allowing for clock granularity).
        let fresh = std::fs::metadata(&autostart.startup_error)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t + Duration::from_secs(1) >= spawned_at);
        let recorded = fresh
            .then(|| std::fs::read(&autostart.startup_error).ok())
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<ErrorBody>(&bytes).ok());
        match recorded {
            Some(mut body) => {
                body.message = format!("the daemon failed to start: {}", body.message);
                if body.hint.is_none() {
                    body.hint = Some(log_hint);
                }
                ClientError::Api(body)
            }
            None => ClientError::DaemonUnavailable {
                socket: self.socket.clone(),
                reason: format!(
                    "the daemon exited with {}",
                    status
                        .code()
                        .map_or_else(|| status.to_string(), |c| format!("status {c}"))
                ),
                hint: Some(log_hint),
            },
        }
    }
}

async fn read_body(resp: Response<Incoming>) -> Result<(StatusCode, Bytes), ClientError> {
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| ClientError::Protocol(e.to_string()))?
        .to_bytes();
    Ok((status, bytes))
}

async fn decode<T: DeserializeOwned>(resp: Response<Incoming>) -> Result<T, ClientError> {
    if !resp.status().is_success() {
        return Err(error_from(resp).await);
    }
    let (_, bytes) = read_body(resp).await?;
    let bytes = if bytes.is_empty() {
        Bytes::from_static(b"null")
    } else {
        bytes
    };
    serde_json::from_slice(&bytes)
        .map_err(|e| ClientError::Protocol(format!("cannot decode response: {e}")))
}

async fn error_from(resp: Response<Incoming>) -> ClientError {
    match read_body(resp).await {
        Ok((status, bytes)) => {
            if let Ok(envelope) = serde_json::from_slice::<ErrorEnvelope>(&bytes) {
                if envelope.error.code == ErrorCode::NotFound
                    && envelope.error.message.starts_with("no such endpoint")
                {
                    return ClientError::DaemonOlder(envelope.error.message);
                }
                return ClientError::Api(envelope.error);
            }
            let code = if status.is_client_error() {
                ErrorCode::Usage
            } else {
                ErrorCode::Internal
            };
            ClientError::Api(ErrorBody::new(
                code,
                String::from_utf8_lossy(&bytes).trim().to_string(),
            ))
        }
        Err(e) => e,
    }
}
