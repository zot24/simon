//! HTTP/WS routes. JSON exists only here — the edge adapter (ADR-002).

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use simon_plugin_api::{ActionOutcome, ActionRequest};

use crate::source::{Happening, Hub};

pub struct AppState {
    pub hub: Hub,
    /// When set, every /api/* request must present it (Bearer or ?token=).
    pub token: Option<String>,
}

type Shared = Arc<AppState>;

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/snapshot", get(snapshot))
        .route("/api/actions", get(actions))
        .route("/api/action", post(action))
        .route("/api/ws", get(ws_upgrade))
        .route("/api/ai", get(ai))
        .route("/api/ai/ws", get(ai_ws_upgrade))
        .with_state(state)
}

const INDEX_HTML: &str = include_str!("assets/index.html");

async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

#[derive(serde::Deserialize, Default)]
struct TokenQuery {
    token: Option<String>,
}

/// 401 unless the configured token is presented (header or query).
fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    query: &TokenQuery,
) -> Result<(), Box<Response>> {
    let Some(expected) = &state.token else {
        return Ok(()); // loopback-only mode: no token required
    };
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_string)
        .or_else(|| query.token.clone());
    if presented.as_deref() == Some(expected.as_str()) {
        Ok(())
    } else {
        Err(Box::new(
            (StatusCode::UNAUTHORIZED, "missing or wrong token").into_response(),
        ))
    }
}

async fn snapshot(
    State(state): State<Shared>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(deny) = authorize(&state, &headers, &q) {
        return *deny;
    }
    Json(&*state.hub.latest()).into_response()
}

/// The AI usage report (`Snapshot.extra["ai.usage"]`) on its own.
/// 503 until the first scan of the agent logs finishes.
fn ai_report(state: &AppState) -> Option<serde_json::Value> {
    state.hub.latest().extra.get(simon_plugin_ai::EXTRA_KEY).map(|v| (**v).clone())
}

async fn ai(
    State(state): State<Shared>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(deny) = authorize(&state, &headers, &q) {
        return *deny;
    }
    match ai_report(&state) {
        Some(report) => Json(report).into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "still reading agent logs (first scan)" })),
        )
            .into_response(),
    }
}

async fn ai_ws_upgrade(
    State(state): State<Shared>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Err(deny) = authorize(&state, &headers, &q) {
        return *deny;
    }
    upgrade.on_upgrade(move |socket| ai_ws_session(socket, state))
}

/// Pushes `{"type":"ai","data":<report>}` each time the report is rebuilt
/// (every few seconds), skipping snapshots that carry the same report.
async fn ai_ws_session(mut socket: WebSocket, state: Shared) {
    let mut snapshots = state.hub.snapshots.clone();
    let mut last_sent: Option<i64> = None;
    loop {
        if let Some(report) = ai_report(&state) {
            let generated = report.get("generated_at").and_then(|v| v.as_i64());
            if generated != last_sent {
                last_sent = generated;
                let msg = serde_json::json!({ "type": "ai", "data": report });
                if socket.send(Message::text(msg.to_string())).await.is_err() {
                    return;
                }
            }
        }
        tokio::select! {
            changed = snapshots.changed() => {
                if changed.is_err() {
                    return;
                }
                snapshots.borrow_and_update();
            }
            incoming = socket.recv() => {
                if !matches!(incoming, Some(Ok(_))) {
                    return;
                }
            }
        }
    }
}

async fn actions(
    State(state): State<Shared>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(deny) = authorize(&state, &headers, &q) {
        return *deny;
    }
    Json(state.hub.actions()).into_response()
}

async fn action(
    State(state): State<Shared>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
    Json(req): Json<ActionRequest>,
) -> Response {
    if let Err(deny) = authorize(&state, &headers, &q) {
        return *deny;
    }
    // Actors can block for seconds (osascript) — keep the runtime breathing.
    let hub_state = state.clone();
    let result =
        tokio::task::spawn_blocking(move || hub_state.hub.execute(req)).await;
    match result {
        Ok(Ok(outcome)) => {
            // 403 on Refused (doc 05): refusals are a policy denial, not success.
            let status = match &outcome {
                ActionOutcome::Refused { .. } => StatusCode::FORBIDDEN,
                _ => StatusCode::OK,
            };
            (status, Json(outcome)).into_response()
        }
        Ok(Err(message)) => {
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": message })))
                .into_response()
        }
        Err(join_err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": join_err.to_string() })),
        )
            .into_response(),
    }
}

async fn ws_upgrade(
    State(state): State<Shared>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if let Err(deny) = authorize(&state, &headers, &q) {
        return *deny;
    }
    upgrade.on_upgrade(move |socket| ws_session(socket, state))
}

/// Pushes coalesced snapshots + events. The watch channel IS the coalescing:
/// if the client is slow we only ever see the latest value on resume.
async fn ws_session(mut socket: WebSocket, state: Shared) {
    let mut snapshots = state.hub.snapshots.clone();
    let mut events = state.hub.events.subscribe();

    // Immediate first frame so the page renders without waiting a tick.
    let first = serde_json::json!({ "type": "snapshot", "data": &*state.hub.latest() });
    if socket.send(Message::text(first.to_string())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            changed = snapshots.changed() => {
                if changed.is_err() {
                    return; // hub gone
                }
                let snap = snapshots.borrow_and_update().clone();
                let msg = serde_json::json!({ "type": "snapshot", "data": &*snap });
                if socket.send(Message::text(msg.to_string())).await.is_err() {
                    return;
                }
            }
            event = events.recv() => {
                match event {
                    Ok(happening) => {
                        let (kind, data) = match happening {
                            Happening::PressureChanged(p) =>
                                ("pressure_changed", serde_json::to_value(p).unwrap_or_default()),
                            Happening::AppAppeared(name) =>
                                ("app_appeared", serde_json::Value::String(name)),
                            Happening::AppGone(name) =>
                                ("app_gone", serde_json::Value::String(name)),
                        };
                        let msg = serde_json::json!({ "type": "event", "event": kind, "data": data });
                        if socket.send(Message::text(msg.to_string())).await.is_err() {
                            return;
                        }
                    }
                    // Lagged: fine — events are cosmetic, snapshots self-heal.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(_)) => {} // we accept pings/any client chatter
                    _ => return,      // closed or errored
                }
            }
        }
    }
}
