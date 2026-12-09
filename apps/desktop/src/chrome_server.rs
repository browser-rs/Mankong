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
use serde_json::Value;
use tokio::net::TcpListener;
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

#[derive(RustEmbed)]
#[folder = "../../packages/chrome-ui/dist"]
struct Assets;

#[derive(Clone)]
struct AppState {
    token: String,
    proxy: EventLoopProxy<UserEvent>,
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

/// Start the loopback server and return the URL the chrome browser should load.
pub fn start(
    proxy: EventLoopProxy<UserEvent>,
    runtime: &tokio::runtime::Handle,
) -> Result<String, std::io::Error> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr: SocketAddr = listener.local_addr()?;
    let token = uuid::Uuid::new_v4().to_string();

    let state = AppState {
        token: token.clone(),
        proxy,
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
    Ok(format!("http://127.0.0.1:{}/?token={}", addr.port(), token))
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

    let ready = serde_json::json!({ "type": "ready" }).to_string();
    let _ = sender.send(Message::Text(ready.into())).await;

    while let Some(Ok(message)) = receiver.next().await {
        let Message::Text(text) = message else {
            continue;
        };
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
}
