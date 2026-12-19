//! One JSON-RPC connection to a plugin process: request ids, concurrent in-flight calls
//! answered in any order, notifications, and failing every waiting call when it closes.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::codec::{CodecError, FrameReader, FrameWriter};
use crate::protocol::METHOD_NOT_FOUND;

/// Messages queued for the plugin before backpressure applies to callers.
const OUT_QUEUE: usize = 256;

/// How a request failed below the primitive layer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RpcFailure {
    /// The plugin answered with a JSON-RPC error.
    Error {
        code: i64,
        message: String,
        data: Option<Value>,
    },
    /// The connection closed before an answer arrived.
    Closed(String),
    /// No answer within the deadline.
    Timeout(Duration),
    /// The request could not be sent as given (too large for the frame limit).
    Rejected(String),
}

pub(crate) type Reply = Result<Value, RpcFailure>;

enum Out {
    Frame(Vec<u8>),
    Close,
}

struct State {
    pending: HashMap<u64, oneshot::Sender<Reply>>,
    closed: Option<String>,
}

struct Inner {
    plugin: Arc<str>,
    out: mpsc::Sender<Out>,
    max: usize,
    state: Mutex<State>,
    next_id: AtomicU64,
    closed_tx: watch::Sender<bool>,
}

pub(crate) struct Connection {
    inner: Arc<Inner>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
        self.inner.close("connection dropped");
    }
}

impl Connection {
    /// Starts reading `r` and writing `w`. Must be called inside a Tokio runtime.
    pub(crate) fn spawn<R, W>(plugin: Arc<str>, r: R, w: W, max: usize) -> Connection
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, rx) = mpsc::channel(OUT_QUEUE);
        let inner = Arc::new(Inner {
            plugin,
            out,
            max,
            state: Mutex::new(State {
                pending: HashMap::new(),
                closed: None,
            }),
            next_id: AtomicU64::new(1),
            closed_tx: watch::channel(false).0,
        });
        let writer = tokio::spawn(write_loop(
            Arc::downgrade(&inner),
            FrameWriter::new(w, max),
            rx,
        ));
        let reader = tokio::spawn(read_loop(Arc::clone(&inner), FrameReader::new(r, max)));
        Connection {
            inner,
            reader,
            writer,
        }
    }

    /// Sends a request and waits for its answer, at most `timeout`.
    pub(crate) async fn request(&self, method: &str, params: Value, timeout: Duration) -> Reply {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        }))
        .map_err(|e| RpcFailure::Rejected(e.to_string()))?;
        if body.len() > self.inner.max {
            return Err(RpcFailure::Rejected(format!(
                "the request is {} bytes; the limit is {}",
                body.len(),
                self.inner.max
            )));
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.inner.lock();
            if let Some(reason) = &st.closed {
                return Err(RpcFailure::Closed(reason.clone()));
            }
            st.pending.insert(id, tx);
        }
        let mut guard = PendingGuard {
            inner: &self.inner,
            id,
            armed: true,
        };
        if self.inner.out.send(Out::Frame(body)).await.is_err() {
            self.inner.close("the writer stopped");
        }
        let res = tokio::time::timeout(timeout, rx).await;
        match res {
            Ok(Ok(reply)) => {
                guard.armed = false;
                reply
            }
            Ok(Err(_)) => {
                guard.armed = false;
                Err(RpcFailure::Closed(
                    self.close_reason()
                        .unwrap_or_else(|| "connection dropped".into()),
                ))
            }
            Err(_) => Err(RpcFailure::Timeout(timeout)),
        }
    }

    /// Sends a notification. Fails only when the connection is closed.
    pub(crate) async fn notify(&self, method: &str, params: Value) -> Result<(), RpcFailure> {
        if let Some(r) = self.close_reason() {
            return Err(RpcFailure::Closed(r));
        }
        let body = notification(method, &params);
        self.inner
            .out
            .send(Out::Frame(body))
            .await
            .map_err(|_| RpcFailure::Closed("the writer stopped".into()))
    }

    /// Closes the plugin's input after everything queued is written.
    pub(crate) async fn close_input(&self) {
        let _ = self.inner.out.send(Out::Close).await;
    }

    /// Marks the connection closed and fails every waiting request with `reason`.
    pub(crate) fn close(&self, reason: &str) {
        self.inner.close(reason);
    }

    pub(crate) fn close_reason(&self) -> Option<String> {
        self.inner.lock().closed.clone()
    }

    /// Resolves once the connection is closed (end of output, protocol error, `close`).
    pub(crate) async fn closed(&self) {
        let mut rx = self.inner.closed_tx.subscribe();
        let _ = rx.wait_for(|c| *c).await;
    }

    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> usize {
        self.inner.lock().pending.len()
    }
}

/// Removes a request from the pending table when its caller stops waiting, and tells the
/// plugin with a `cancel` notification.
struct PendingGuard<'a> {
    inner: &'a Inner,
    id: u64,
    armed: bool,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let was_pending = self.inner.lock().pending.remove(&self.id).is_some();
        if was_pending {
            // Best effort: a full queue means the plugin is not reading anyway.
            let _ = self
                .inner
                .out
                .try_send(Out::Frame(notification("cancel", &json!({"id": self.id}))));
        }
    }
}

fn notification(method: &str, params: &Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
        .unwrap_or_default()
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn close(&self, reason: &str) {
        let pending = {
            let mut st = self.lock();
            if st.closed.is_some() {
                return;
            }
            st.closed = Some(reason.to_owned());
            std::mem::take(&mut st.pending)
        };
        for (_, tx) in pending {
            let _ = tx.send(Err(RpcFailure::Closed(reason.to_owned())));
        }
        self.closed_tx.send_replace(true);
    }

    /// Handles one message from the plugin. An error is a protocol violation.
    fn dispatch(&self, body: &[u8]) -> Result<(), String> {
        let msg: Value =
            serde_json::from_slice(body).map_err(|e| format!("message is not JSON: {e}"))?;
        let Some(obj) = msg.as_object() else {
            return Err("message is not a JSON object".into());
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err("message lacks `\"jsonrpc\": \"2.0\"`".into());
        }
        if let Some(method) = obj.get("method") {
            let method = method
                .as_str()
                .ok_or_else(|| "`method` is not a string".to_owned())?;
            let params = obj.get("params").unwrap_or(&Value::Null);
            match obj.get("id") {
                Some(id) => self.refuse_request(id, method),
                None => self.notification(method, params),
            }
            return Ok(());
        }
        let id = obj
            .get("id")
            .ok_or_else(|| "response has no `id`".to_owned())?;
        let reply = match (obj.get("result"), obj.get("error")) {
            (Some(r), None) => Ok(r.clone()),
            (None, Some(e)) => Err(parse_error(e)?),
            _ => return Err("response must have exactly one of `result` and `error`".into()),
        };
        if id.is_null() {
            let detail = match &reply {
                Err(RpcFailure::Error { message, .. }) => message.as_str(),
                _ => "",
            };
            tracing::warn!(plugin = %self.plugin, "plugin could not parse a message from vett: {detail}");
            return Ok(());
        }
        let id = id
            .as_u64()
            .ok_or_else(|| format!("response id {id} was never sent"))?;
        let tx = self.lock().pending.remove(&id);
        if let Some(tx) = tx {
            let _ = tx.send(reply);
        } else {
            tracing::debug!(plugin = %self.plugin, id, "late or unknown response ignored");
        }
        Ok(())
    }

    fn refuse_request(&self, id: &Value, method: &str) {
        let body = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": id,
            "error": {"code": METHOD_NOT_FOUND, "message": format!("vett does not answer requests from plugins (`{method}`)")},
        }))
        .unwrap_or_default();
        if self.out.try_send(Out::Frame(body)).is_err() {
            tracing::warn!(plugin = %self.plugin, method, "dropped the refusal of a plugin request: queue full");
        }
    }

    fn notification(&self, method: &str, params: &Value) {
        if method != "log" {
            tracing::debug!(plugin = %self.plugin, method, "unknown notification ignored");
            return;
        }
        let message = params.get("message").and_then(Value::as_str).unwrap_or("");
        let plugin = &*self.plugin;
        match params
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("info")
        {
            "error" => tracing::error!(plugin, "{message}"),
            "warn" | "warning" => tracing::warn!(plugin, "{message}"),
            "debug" => tracing::debug!(plugin, "{message}"),
            "trace" => tracing::trace!(plugin, "{message}"),
            _ => tracing::info!(plugin, "{message}"),
        }
    }
}

fn parse_error(e: &Value) -> Result<RpcFailure, String> {
    let code = e
        .get("code")
        .and_then(Value::as_i64)
        .ok_or_else(|| "error has no integer `code`".to_owned())?;
    let message = e
        .get("message")
        .and_then(Value::as_str)
        .ok_or_else(|| "error has no string `message`".to_owned())?;
    Ok(RpcFailure::Error {
        code,
        message: message.to_owned(),
        data: e.get("data").cloned(),
    })
}

async fn read_loop<R: AsyncRead + Unpin>(inner: Arc<Inner>, mut reader: FrameReader<R>) {
    let reason = loop {
        match reader.read_frame().await {
            Ok(Some(body)) => {
                if let Err(e) = inner.dispatch(&body) {
                    break format!("protocol error: {e}");
                }
            }
            Ok(None) => break "the plugin closed its output".to_owned(),
            Err(CodecError::Io(e)) => break format!("reading from the plugin failed: {e}"),
            Err(e) => break format!("protocol error: {e}"),
        }
    };
    inner.close(&reason);
}

async fn write_loop<W: AsyncWrite + Unpin>(
    inner: Weak<Inner>,
    mut writer: FrameWriter<W>,
    mut rx: mpsc::Receiver<Out>,
) {
    while let Some(out) = rx.recv().await {
        match out {
            Out::Frame(body) => {
                if let Err(e) = writer.write_frame(&body).await {
                    if let Some(i) = inner.upgrade() {
                        i.close(&format!("writing to the plugin failed: {e}"));
                    }
                    return;
                }
            }
            Out::Close => {
                let _ = writer.shutdown().await;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

    use super::*;
    use crate::codec::DEFAULT_MAX_MESSAGE;

    struct Peer {
        r: FrameReader<ReadHalf<DuplexStream>>,
        w: FrameWriter<WriteHalf<DuplexStream>>,
    }

    impl Peer {
        async fn recv(&mut self) -> Value {
            serde_json::from_slice(&self.r.read_frame().await.unwrap().unwrap()).unwrap()
        }
        async fn send(&mut self, v: Value) {
            self.w
                .write_frame(&serde_json::to_vec(&v).unwrap())
                .await
                .unwrap();
        }
        async fn send_raw(&mut self, b: &[u8]) {
            self.w.write_frame(b).await.unwrap();
        }
    }

    fn pair() -> (Arc<Connection>, Peer) {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let conn = Connection::spawn("t".into(), ar, aw, DEFAULT_MAX_MESSAGE);
        let peer = Peer {
            r: FrameReader::new(br, DEFAULT_MAX_MESSAGE),
            w: FrameWriter::new(bw, DEFAULT_MAX_MESSAGE),
        };
        (Arc::new(conn), peer)
    }

    const LONG: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn out_of_order_answers_reach_their_callers() {
        let (conn, mut peer) = pair();
        let c1 = Arc::clone(&conn);
        let c2 = Arc::clone(&conn);
        let a = tokio::spawn(async move { c1.request("call", json!("a"), LONG).await });
        let b = tokio::spawn(async move { c2.request("call", json!("b"), LONG).await });
        let m1 = peer.recv().await;
        let m2 = peer.recv().await;
        assert_eq!(m1["jsonrpc"], "2.0");
        assert_ne!(m1["id"], m2["id"]);
        // Answer in reverse, echoing params.
        for m in [&m2, &m1] {
            peer.send(json!({"jsonrpc":"2.0","id":m["id"],"result":m["params"]}))
                .await;
        }
        assert_eq!(a.await.unwrap().unwrap(), json!("a"));
        assert_eq!(b.await.unwrap().unwrap(), json!("b"));
        assert_eq!(conn.in_flight(), 0);
    }

    #[tokio::test]
    async fn errors_are_returned_typed() {
        let (conn, mut peer) = pair();
        let c = Arc::clone(&conn);
        let t = tokio::spawn(async move { c.request("call", Value::Null, LONG).await });
        let m = peer.recv().await;
        peer.send(json!({"jsonrpc":"2.0","id":m["id"],
            "error":{"code":-32000,"message":"no","data":{"kind":"conflict"}}}))
            .await;
        assert_eq!(
            t.await.unwrap().unwrap_err(),
            RpcFailure::Error {
                code: -32000,
                message: "no".into(),
                data: Some(json!({"kind":"conflict"}))
            }
        );
    }

    #[tokio::test]
    async fn end_of_output_fails_everything_in_flight() {
        let (conn, mut peer) = pair();
        let c = Arc::clone(&conn);
        let t = tokio::spawn(async move { c.request("call", Value::Null, LONG).await });
        let _ = peer.recv().await;
        drop(peer);
        assert!(matches!(t.await.unwrap(), Err(RpcFailure::Closed(_))));
        conn.closed().await;
        assert!(conn.close_reason().unwrap().contains("closed its output"));
        // New requests fail at once.
        assert!(matches!(
            conn.request("call", Value::Null, LONG).await,
            Err(RpcFailure::Closed(_))
        ));
    }

    #[tokio::test]
    async fn protocol_violations_close_the_connection() {
        for bad in [
            &b"not json"[..],
            b"[1]",
            br#"{"id":1,"result":1}"#,
            br#"{"jsonrpc":"2.0","id":1}"#,
            br#"{"jsonrpc":"2.0","id":1,"result":1,"error":{"code":1,"message":"x"}}"#,
            br#"{"jsonrpc":"2.0","id":"x","result":1}"#,
            br#"{"jsonrpc":"2.0","id":1,"error":{"message":"x"}}"#,
            br#"{"jsonrpc":"2.0","method":5}"#,
        ] {
            let (conn, mut peer) = pair();
            peer.send_raw(bad).await;
            tokio::time::timeout(LONG, conn.closed()).await.unwrap();
            assert!(
                conn.close_reason().unwrap().starts_with("protocol error"),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[tokio::test]
    async fn late_and_null_id_responses_are_tolerated() {
        let (conn, mut peer) = pair();
        peer.send(json!({"jsonrpc":"2.0","id":999,"result":1}))
            .await;
        peer.send(json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse"}}))
            .await;
        peer.send(json!({"jsonrpc":"2.0","method":"log","params":{"level":"warn","message":"hi"}}))
            .await;
        peer.send(json!({"jsonrpc":"2.0","method":"whatever"}))
            .await;
        let c = Arc::clone(&conn);
        let t = tokio::spawn(async move { c.request("call", Value::Null, LONG).await });
        let m = peer.recv().await;
        peer.send(json!({"jsonrpc":"2.0","id":m["id"],"result":"ok"}))
            .await;
        assert_eq!(t.await.unwrap().unwrap(), json!("ok"));
        assert!(conn.close_reason().is_none());
    }

    #[tokio::test]
    async fn plugin_requests_are_refused() {
        let (_conn, mut peer) = pair();
        peer.send(json!({"jsonrpc":"2.0","id":"q","method":"fs.read"}))
            .await;
        let m = peer.recv().await;
        assert_eq!(m["id"], "q");
        assert_eq!(m["error"]["code"], METHOD_NOT_FOUND);
    }

    #[tokio::test]
    async fn timeouts_forget_the_request_and_send_cancel() {
        let (conn, mut peer) = pair();
        let r = conn
            .request("call", Value::Null, Duration::from_millis(20))
            .await;
        assert_eq!(r, Err(RpcFailure::Timeout(Duration::from_millis(20))));
        assert_eq!(conn.in_flight(), 0);
        let req = peer.recv().await;
        let cancel = peer.recv().await;
        assert_eq!(cancel["method"], "cancel");
        assert_eq!(cancel["params"]["id"], req["id"]);
        // The late answer is ignored and the connection stays usable.
        peer.send(json!({"jsonrpc":"2.0","id":req["id"],"result":1}))
            .await;
        let c = Arc::clone(&conn);
        let t = tokio::spawn(async move { c.request("call", Value::Null, LONG).await });
        let m = peer.recv().await;
        peer.send(json!({"jsonrpc":"2.0","id":m["id"],"result":2}))
            .await;
        assert_eq!(t.await.unwrap().unwrap(), json!(2));
    }

    #[tokio::test]
    async fn dropped_callers_cancel() {
        let (conn, mut peer) = pair();
        let c = Arc::clone(&conn);
        let t = tokio::spawn(async move { c.request("call", Value::Null, LONG).await });
        let req = peer.recv().await;
        t.abort();
        let _ = t.await;
        let cancel = peer.recv().await;
        assert_eq!(cancel["params"]["id"], req["id"]);
        assert_eq!(conn.in_flight(), 0);
    }

    #[tokio::test]
    async fn oversize_requests_are_rejected_locally() {
        let (a, _b) = tokio::io::duplex(64);
        let (ar, aw) = tokio::io::split(a);
        let conn = Connection::spawn("t".into(), ar, aw, 32);
        assert!(matches!(
            conn.request("call", json!("x".repeat(64)), LONG).await,
            Err(RpcFailure::Rejected(_))
        ));
        assert!(conn.close_reason().is_none());
    }

    #[tokio::test]
    async fn close_input_ends_the_peer_stream() {
        let (conn, mut peer) = pair();
        conn.notify("exit", Value::Null).await.unwrap();
        conn.close_input().await;
        assert_eq!(peer.recv().await["method"], "exit");
        assert!(peer.r.read_frame().await.unwrap().is_none());
    }
}
