//! Loopback HTTP + WebSocket bridge for the React chrome UI.
//!
//! Phase 0 transport: random loopback port + bearer token in the URL. The
//! production path will move the UI to `mankong://` + CEF Message Router.

use std::net::SocketAddr;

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
use tokio::sync::broadcast;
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
}

impl ChromeBridge {
    pub fn publish(&self, value: Value) {
        let _ = self.state_tx.send(value);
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

    let state = AppState {
        token: token.clone(),
        proxy,
        state_tx: state_tx.clone(),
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
