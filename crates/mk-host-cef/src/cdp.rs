//! Chrome DevTools Protocol session over CEF's `DevToolsMessageObserver`.
//!
//! CEF sends protocol results/events on the browser process UI thread. The
//! observer only copies bytes into a tokio channel; a single actor owns the
//! pending-request map and broadcasts events. Sending a request is posted back
//! to the CEF UI thread with `cef::post_task`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cef::*;
use serde_json::{json, Value};
use tokio::runtime::Handle;
use tokio::sync::{broadcast, mpsc, oneshot};

/// Errors surfaced by the CDP layer.
#[derive(Debug, thiserror::Error)]
pub enum CdpError {
    #[error("browser is not ready")]
    NotReady,
    #[error("request timed out: {method}")]
    Timeout { method: String },
    #[error("failed to enqueue a CDP message")]
    SendFailed,
    #[error("tab or target has been detached")]
    Detached,
    #[error("protocol error {code}: {message}")]
    Protocol { code: i64, message: String },
    #[error("navigation aborted")]
    NavigationAborted,
    #[error("page operation failed: {0}")]
    Page(String),
    #[error("too many in-flight requests")]
    Busy,
    #[error("session closed")]
    Closed,
}

/// A CDP event (`method` + JSON `params`).
#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
}

/// A cloneable handle to one tab's CDP session.
#[derive(Clone)]
pub struct CdpSession {
    tx: mpsc::UnboundedSender<CdpCommand>,
    next_id: Arc<AtomicU64>,
    events: broadcast::Sender<CdpEvent>,
    tab: Option<usize>,
}

impl CdpSession {
    /// Register an observer on `browser` and start the session actor.
    ///
    /// Must be called on the CEF UI thread (e.g. `on_after_created`).
    pub fn attach(
        browser: &Browser,
        runtime: &Handle,
        tab: Option<usize>,
    ) -> Result<CdpBinding, CdpError> {
        let (tx, cmd_rx) = mpsc::unbounded_channel();
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(256);

        let mut observer = CdpObserver::new(in_tx.clone());
        let Some(host) = browser.host() else {
            return Err(CdpError::NotReady);
        };
        let Some(registration) = host.add_dev_tools_message_observer(Some(&mut observer)) else {
            return Err(CdpError::NotReady);
        };

        let session = CdpSession {
            tx,
            next_id: Arc::new(AtomicU64::new(1)),
            events: events.clone(),
            tab,
        };

        runtime.spawn(run_actor(browser.clone(), cmd_rx, in_rx, events, in_tx));

        Ok(CdpBinding {
            session,
            _observer: observer,
            _registration: registration,
        })
    }

    /// Send one CDP method call and await its result.
    pub async fn send(&self, method: &str, params: Value) -> Result<Value, CdpError> {
        self.send_with_timeout(method, params, Duration::from_secs(10))
            .await
    }

    /// Send one CDP method call with an explicit timeout.
    pub async fn send_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();

        self.tx
            .send(CdpCommand::Send {
                id,
                method: method.to_string(),
                params,
                reply: reply_tx,
            })
            .map_err(|_| CdpError::Closed)?;

        match tokio::time::timeout(timeout, reply_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CdpError::Closed),
            Err(_) => {
                let _ = self.tx.send(CdpCommand::Cancel { id });
                Err(CdpError::Timeout {
                    method: method.to_string(),
                })
            }
        }
    }

    /// Enable the domains the agent needs by default.
    pub async fn enable_default_domains(&self) {
        for method in [
            "Page.enable",
            "Runtime.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Network.enable",
            "Log.enable",
        ] {
            if let Err(error) = self.send(method, json!({})).await {
                tracing::warn!(method, %error, "CDP domain enable failed");
            }
        }
    }

    pub fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }

    pub fn tab(&self) -> Option<usize> {
        self.tab
    }

    pub async fn close(&self) {
        let _ = self.tx.send(CdpCommand::Close);
    }
}

/// Keeps the native observer/registration alive on the UI side.
pub struct CdpBinding {
    pub session: CdpSession,
    _observer: DevToolsMessageObserver,
    _registration: Registration,
}

enum CdpCommand {
    Send {
        id: u64,
        method: String,
        params: Value,
        reply: oneshot::Sender<Result<Value, CdpError>>,
    },
    Cancel {
        id: u64,
    },
    Close,
}

enum CdpInbound {
    Result {
        id: u64,
        success: bool,
        body: Vec<u8>,
    },
    Event {
        method: String,
        body: Vec<u8>,
    },
    SendFailed {
        id: u64,
    },
    Detached,
}

async fn run_actor(
    browser: Browser,
    mut cmd_rx: mpsc::UnboundedReceiver<CdpCommand>,
    mut inbound_rx: mpsc::UnboundedReceiver<CdpInbound>,
    events: broadcast::Sender<CdpEvent>,
    inbound_tx: mpsc::UnboundedSender<CdpInbound>,
) {
    let mut pending: HashMap<u64, oneshot::Sender<Result<Value, CdpError>>> = HashMap::new();

    loop {
        tokio::select! {
            command = cmd_rx.recv() => {
                match command {
                    Some(CdpCommand::Send { id, method, params, reply }) => {
                        let message = json!({
                            "id": id,
                            "method": method,
                            "params": params,
                        })
                        .to_string()
                        .into_bytes();
                        pending.insert(id, reply);
                        post_send(browser.clone(), id, message, inbound_tx.clone());
                    }
                    Some(CdpCommand::Cancel { id }) => {
                        pending.remove(&id);
                    }
                    Some(CdpCommand::Close) | None => break,
                }
            }
            inbound = inbound_rx.recv() => {
                match inbound {
                    Some(CdpInbound::Result { id, success, body }) => {
                        let Some(reply) = pending.remove(&id) else {
                            continue;
                        };
                        let value = parse_body(&body);
                        if success {
                            let _ = reply.send(Ok(value));
                        } else {
                            let code = value
                                .get("code")
                                .and_then(Value::as_i64)
                                .unwrap_or(-1);
                            let message = value
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("CDP method failed")
                                .to_string();
                            let _ = reply.send(Err(CdpError::Protocol { code, message }));
                        }
                    }
                    Some(CdpInbound::Event { method, body }) => {
                        let _ = events.send(CdpEvent {
                            method,
                            params: parse_body(&body),
                        });
                    }
                    Some(CdpInbound::SendFailed { id }) => {
                        if let Some(reply) = pending.remove(&id) {
                            let _ = reply.send(Err(CdpError::SendFailed));
                        }
                    }
                    Some(CdpInbound::Detached) | None => break,
                }
            }
        }
    }

    for (_, reply) in pending.drain() {
        let _ = reply.send(Err(CdpError::Closed));
    }
}

fn parse_body(body: &[u8]) -> Value {
    if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(body).unwrap_or(Value::Null)
    }
}

fn post_send(
    browser: Browser,
    id: u64,
    message: Vec<u8>,
    inbound: mpsc::UnboundedSender<CdpInbound>,
) {
    let mut task = SendCdpTask::new(browser, id, message, inbound);
    post_task(ThreadId::UI, Some(&mut task));
}

wrap_task! {
    struct SendCdpTask {
        browser: Browser,
        id: u64,
        message: Vec<u8>,
        inbound: mpsc::UnboundedSender<CdpInbound>,
    }

    impl Task {
        fn execute(&self) {
            let ok = self
                .browser
                .host()
                .map(|host| host.send_dev_tools_message(Some(&self.message)) == 1)
                .unwrap_or(false);

            if !ok {
                let _ = self.inbound.send(CdpInbound::SendFailed { id: self.id });
            }
        }
    }
}

wrap_dev_tools_message_observer! {
    struct CdpObserver {
        inbound: mpsc::UnboundedSender<CdpInbound>,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_message(
            &self,
            _browser: Option<&mut Browser>,
            _message: Option<&[u8]>,
        ) -> i32 {
            // Parsed callbacks below do the actual routing. Returning 0 lets
            // other observers see the raw message as well.
            0
        }

        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: i32,
            success: i32,
            result: Option<&[u8]>,
        ) {
            let _ = self.inbound.send(CdpInbound::Result {
                id: message_id as u64,
                success: success != 0,
                body: result.map(<[u8]>::to_vec).unwrap_or_default(),
            });
        }

        fn on_dev_tools_event(
            &self,
            _browser: Option<&mut Browser>,
            method: Option<&CefString>,
            params: Option<&[u8]>,
        ) {
            let method = method.map(CefString::to_string).unwrap_or_default();
            let body = params.map(<[u8]>::to_vec).unwrap_or_default();
            let _ = self.inbound.send(CdpInbound::Event { method, body });
        }

        fn on_dev_tools_agent_detached(&self, _browser: Option<&mut Browser>) {
            let _ = self.inbound.send(CdpInbound::Detached);
        }
    }
}
