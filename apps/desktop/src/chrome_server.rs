//! Loopback HTTP + WebSocket bridge for the React chrome UI.
//!
//! Phase 0 transport: random loopback port + bearer token in the URL. The
//! production path will move the UI to `mankong://` + CEF Message Router.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot};
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

#[derive(RustEmbed)]
#[folder = "../../packages/chrome-ui/dist"]
struct Assets;

#[derive(Clone)]
struct AppState {
    token: String,
    proxy: EventLoopProxy<UserEvent>,
    state_tx: broadcast::Sender<Value>,
    approvals: Arc<ApprovalBroker>,
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

/// Handle used by the desktop app to publish state and address the UI URL.
#[derive(Clone)]
pub struct ChromeBridge {
    pub url: String,
    state_tx: broadcast::Sender<Value>,
    approvals: Arc<ApprovalBroker>,
    agent_history: Arc<Mutex<AgentHistory>>,
}

impl ChromeBridge {
    pub fn publish(&self, value: Value) {
        let _ = self.state_tx.send(value);
    }

    /// Approval gate for agent actions started from the Agent panel.
    pub fn approvals(&self) -> Arc<ApprovalBroker> {
        Arc::clone(&self.approvals)
    }

    /// Deny any pending approval, used when the user stops the run.
    pub fn deny_all_approvals(&self) {
        self.approvals.deny_all();
    }

    /// Append an agent event to the panel session history and broadcast it.
    pub fn record_agent_event(&self, event: Value) {
        let envelope = self
            .agent_history
            .lock()
            .expect("agent history poisoned")
            .push(event);
        let mut payload = envelope;
        payload["type"] = json!("agent.event");
        let _ = self.state_tx.send(payload);
    }

    /// Snapshot of the current panel session, oldest first.
    pub fn agent_history(&self) -> Vec<Value> {
        self.agent_history
            .lock()
            .expect("agent history poisoned")
            .snapshot()
    }
}

/// Bounded, in-memory history for the Agent panel.
///
/// Events carry a monotonic `seq` so a reconnecting panel can merge the
/// snapshot with events it already rendered without duplicates or reordering.
#[derive(Default)]
struct AgentHistory {
    next_seq: u64,
    bytes: usize,
    entries: VecDeque<(usize, Value)>,
}

const MAX_AGENT_HISTORY_EVENTS: usize = 200;
const MAX_AGENT_HISTORY_BYTES: usize = 512 * 1024;

impl AgentHistory {
    fn push(&mut self, event: Value) -> Value {
        self.next_seq += 1;
        let envelope = json!({
            "seq": self.next_seq,
            "event": event,
        });
        let bytes = serde_json::to_string(&envelope)
            .map(|text| text.len())
            .unwrap_or(0);
        self.bytes += bytes;
        self.entries.push_back((bytes, envelope));

        while self.entries.len() > MAX_AGENT_HISTORY_EVENTS
            || (self.bytes > MAX_AGENT_HISTORY_BYTES && self.entries.len() > 1)
        {
            if let Some((bytes, _)) = self.entries.pop_front() {
                self.bytes = self.bytes.saturating_sub(bytes);
            }
        }

        self.entries
            .back()
            .map(|(_, value)| value.clone())
            .unwrap_or(Value::Null)
    }

    fn snapshot(&self) -> Vec<Value> {
        self.entries
            .iter()
            .map(|(_, value)| value.clone())
            .collect()
    }
}

/// Pending user decisions for side-effecting agent tools.
///
/// The agent runs on the tokio runtime; the React panel answers over the
/// loopback WebSocket. Requests are broadcast so any connected UI can answer,
/// and an unanswered request is denied after `APPROVAL_TIMEOUT`.
pub struct ApprovalBroker {
    inner: Mutex<ApprovalState>,
    state_tx: broadcast::Sender<Value>,
}

struct ApprovalState {
    next_id: u64,
    pending: HashMap<String, oneshot::Sender<bool>>,
}

const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

impl ApprovalBroker {
    fn new(state_tx: broadcast::Sender<Value>) -> Self {
        Self {
            inner: Mutex::new(ApprovalState {
                next_id: 1,
                pending: HashMap::new(),
            }),
            state_tx,
        }
    }

    async fn request(&self, tool: &str, arguments: &Value) -> bool {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut inner = self.inner.lock().expect("approval state poisoned");
            let id = format!("approval-{}", inner.next_id);
            inner.next_id += 1;
            inner.pending.insert(id.clone(), tx);
            id
        };

        let _ = self.state_tx.send(json!({
            "type": "approval.request",
            "id": id,
            "tool": tool,
            "arguments": arguments,
        }));

        // If the panel is gone or the user never answers, fail closed.
        match tokio::time::timeout(APPROVAL_TIMEOUT, rx).await {
            Ok(Ok(allow)) => allow,
            _ => {
                self.finish(&id, false);
                false
            }
        }
    }

    fn resolve(&self, id: &str, allow: bool) -> bool {
        self.finish(id, allow)
    }

    /// Fail closed for every outstanding request, e.g. on cancel.
    pub fn deny_all(&self) {
        let ids: Vec<String> = self
            .inner
            .lock()
            .expect("approval state poisoned")
            .pending
            .keys()
            .cloned()
            .collect();
        for id in ids {
            self.finish(&id, false);
        }
    }

    fn finish(&self, id: &str, allow: bool) -> bool {
        let sender = self
            .inner
            .lock()
            .expect("approval state poisoned")
            .pending
            .remove(id);
        let Some(sender) = sender else {
            return false;
        };
        let _ = sender.send(allow);
        let _ = self.state_tx.send(json!({
            "type": "approval.resolved",
            "id": id,
            "allow": allow,
        }));
        true
    }
}

#[async_trait::async_trait]
impl mk_tools::ApprovalGate for ApprovalBroker {
    async fn approve(&self, tool: &str, arguments: &Value) -> mk_tools::ApprovalDecision {
        if self.request(tool, arguments).await {
            mk_tools::ApprovalDecision::Allow
        } else {
            mk_tools::ApprovalDecision::Deny
        }
    }
}

/// Start the loopback server and return the bridge/URL.
pub fn start(
    proxy: EventLoopProxy<UserEvent>,
    runtime: &tokio::runtime::Handle,
) -> Result<ChromeBridge, std::io::Error> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr: SocketAddr = listener.local_addr()?;
    let token = uuid::Uuid::new_v4().to_string();
    let (state_tx, _) = broadcast::channel(64);
    let approvals = Arc::new(ApprovalBroker::new(state_tx.clone()));
    let agent_history = Arc::new(Mutex::new(AgentHistory::default()));

    let state = AppState {
        token: token.clone(),
        proxy,
        state_tx: state_tx.clone(),
        approvals: Arc::clone(&approvals),
    };
    let app = Router::new()
        .route("/", get(index))
        .route("/assets/{*path}", get(asset))
        .route("/ws", get(ws))
        .with_state(state);

    runtime.spawn(async move {
        let Ok(listener) = TcpListener::from_std(listener) else {
            tracing::error!("failed to convert chrome listener to tokio");
            return;
        };
        if let Err(error) = axum::serve(listener, app).await {
            tracing::error!(%error, "chrome server stopped");
        }
    });

    tracing::info!(port = addr.port(), "chrome UI server started");
    Ok(ChromeBridge {
        url: format!("http://127.0.0.1:{}/?token={}", addr.port(), token),
        state_tx,
        approvals,
        agent_history,
    })
}

async fn index() -> Response {
    serve_asset("index.html")
}

async fn asset(Path(path): Path<String>) -> Response {
    serve_asset(&format!("assets/{path}"))
}

fn serve_asset(path: &str) -> Response {
    let Some(file) = Assets::get(path) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    (
        [(header::CONTENT_TYPE, mime.as_ref().to_string())],
        file.data.into_owned(),
    )
        .into_response()
}

async fn ws(
    ws: WebSocketUpgrade,
    Query(query): Query<TokenQuery>,
    State(state): State<AppState>,
) -> Response {
    if query.token.as_deref() != Some(state.token.as_str()) {
        return (StatusCode::UNAUTHORIZED, "invalid token").into_response();
    }
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut state_rx = state.state_tx.subscribe();

    let ready = json!({ "type": "ready" }).to_string();
    let _ = sender.send(Message::Text(ready.into())).await;
    let _ = state.proxy.send_event(UserEvent::ChromeCommand(json!({
        "type": "state.request"
    })));

    loop {
        tokio::select! {
            message = receiver.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<Value>(text.as_str()) {
                            Ok(value) => {
                                if value.get("type").and_then(Value::as_str)
                                    == Some("approval.resolve")
                                {
                                    let id = value
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default();
                                    let allow = value
                                        .get("allow")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false);
                                    if !state.approvals.resolve(id, allow) {
                                        tracing::debug!(id, "approval already resolved");
                                    }
                                    continue;
                                }
                                if let Err(error) = state.proxy.send_event(UserEvent::ChromeCommand(value)) {
                                    tracing::warn!(%error, "failed to forward chrome command");
                                    break;
                                }
                            }
                            Err(error) => tracing::warn!(%error, "invalid chrome command"),
                        }
                    }
                    Some(Ok(_)) => {}
                    _ => break,
                }
            }
            update = state_rx.recv() => {
                match update {
                    Ok(value) => {
                        if sender
                            .send(Message::Text(value.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn approval_allow_round_trip() {
        let (tx, mut rx) = broadcast::channel(8);
        let broker = Arc::new(ApprovalBroker::new(tx));

        let pending = {
            let broker = Arc::clone(&broker);
            tokio::spawn(async move { broker.request("click", &json!({ "ref": "mk-1" })).await })
        };

        let message = rx.recv().await.expect("approval request");
        assert_eq!(message["type"], "approval.request");
        assert_eq!(message["tool"], "click");
        let id = message["id"].as_str().expect("id").to_string();

        assert!(broker.resolve(&id, true));
        assert!(pending.await.expect("join"));

        let resolved = rx.recv().await.expect("resolution");
        assert_eq!(resolved["type"], "approval.resolved");
        assert_eq!(resolved["allow"], true);
    }

    #[tokio::test]
    async fn approval_deny_returns_false() {
        let (tx, mut rx) = broadcast::channel(8);
        let broker = Arc::new(ApprovalBroker::new(tx));

        let pending = {
            let broker = Arc::clone(&broker);
            tokio::spawn(async move { broker.request("navigate", &json!({ "url": "x" })).await })
        };

        let message = rx.recv().await.expect("approval request");
        let id = message["id"].as_str().expect("id").to_string();
        assert!(broker.resolve(&id, false));
        assert!(!pending.await.expect("join"));
    }

    #[tokio::test]
    async fn resolving_unknown_request_is_a_noop() {
        let (tx, _rx) = broadcast::channel(8);
        let broker = ApprovalBroker::new(tx);
        assert!(!broker.resolve("missing", true));
    }

    #[tokio::test]
    async fn deny_all_fails_pending_requests() {
        let (tx, mut rx) = broadcast::channel(8);
        let broker = Arc::new(ApprovalBroker::new(tx));

        let pending = {
            let broker = Arc::clone(&broker);
            tokio::spawn(async move { broker.request("click", &json!({ "ref": "mk-1" })).await })
        };

        let _ = rx.recv().await.expect("approval request");
        broker.deny_all();
        assert!(!pending.await.expect("join"));
    }

    #[test]
    fn agent_history_sequences_and_caps() {
        let mut history = AgentHistory::default();
        for index in 0..MAX_AGENT_HISTORY_EVENTS + 5 {
            history.push(json!({ "kind": "assistant", "index": index }));
        }

        let snapshot = history.snapshot();
        assert_eq!(snapshot.len(), MAX_AGENT_HISTORY_EVENTS);
        assert_eq!(snapshot.first().unwrap()["seq"], 6);
        assert_eq!(
            snapshot.last().unwrap()["seq"],
            (MAX_AGENT_HISTORY_EVENTS + 5) as u64
        );
    }

    #[test]
    fn agent_history_drops_oversized_old_entries() {
        let mut history = AgentHistory::default();
        history.push(json!({ "big": "x".repeat(MAX_AGENT_HISTORY_BYTES + 1) }));
        history.push(json!({ "small": true }));

        let snapshot = history.snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0]["event"]["small"], true);
    }
}
