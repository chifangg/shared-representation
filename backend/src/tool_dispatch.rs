//! `/__tools/dispatch` — loopback-only endpoint called by the
//! `tool-bridge` subprocess. The bridge authenticates with a per-spawn
//! shared secret (passed to it via its config file at spawn time); the
//! secret must match a currently active spawn in
//! `AppState::active_bridge_secrets` or the request is rejected.
//! Separate from the guest-cookie middleware: bridges aren't browsers
//! and can't carry cookies.

use axum::extract::State as AxumState;
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::chat::send_to_session;
use crate::web_server::{ApiResponse, AppState};

#[derive(Debug, Deserialize)]
pub struct ToolDispatchBody {
    name: String,
    #[serde(default)]
    input: serde_json::Value,
}

pub async fn tools_dispatch(
    AxumState(state): AxumState<AppState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ToolDispatchBody>,
) -> Json<ApiResponse<serde_json::Value>> {
    let presented = match headers
        .get("x-tool-bridge-secret")
        .and_then(|v| v.to_str().ok())
    {
        Some(s) => s.to_string(),
        None => return Json(ApiResponse::error("missing X-Tool-Bridge-Secret".into())),
    };

    // Authorize + resolve the owning WebSocket session. We need the
    // session ID for client-tool calls so we can route the UI request
    // back over the right socket.
    let session_id = {
        let secrets = state.active_bridge_secrets.lock().await;
        match secrets.get(&presented) {
            Some(sid) => sid.clone(),
            None => return Json(ApiResponse::error("unknown bridge secret".into())),
        }
    };

    // Server tool → run the Rust handler inline.
    // Client tool → round-trip through the WebSocket.
    let runtime = state
        .tools
        .specs()
        .iter()
        .find(|s| s.name == body.name)
        .map(|s| s.runtime);
    match runtime {
        Some(crate::core::tools::ToolRuntime::Server) => {
            match state.tools.dispatch(&body.name, body.input).await {
                Ok(v) => Json(ApiResponse::success(v)),
                Err(e) => Json(ApiResponse::error(e.to_string())),
            }
        }
        Some(crate::core::tools::ToolRuntime::Client) => {
            match dispatch_client_tool(&state, &session_id, &body.name, body.input).await {
                Ok(v) => Json(ApiResponse::success(v)),
                Err(e) => Json(ApiResponse::error(e.to_string())),
            }
        }
        None => Json(ApiResponse::error(format!("unknown tool: {}", body.name))),
    }
}

/// Push a `tool_call_for_ui` message to the session's WebSocket, then
/// await the matching `tool_result_from_ui` (delivered via oneshot) with
/// a timeout. Returns the user-supplied result as the tool output.
async fn dispatch_client_tool(
    state: &AppState,
    session_id: &str,
    name: &str,
    input: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let tool_call_id = uuid::Uuid::new_v4().to_string();
    let (tx, mut rx) = tokio::sync::oneshot::channel::<serde_json::Value>();
    state
        .pending_client_tools
        .lock()
        .await
        .insert(tool_call_id.clone(), (session_id.to_string(), tx));

    send_to_session(
        state,
        session_id,
        json!({
            "type": "tool_call_for_ui",
            "tool_call_id": tool_call_id,
            "name": name,
            "input": input,
            "session_id": session_id,
        })
        .to_string(),
    )
    .await;

    // Generous overall budget: a legitimate first test run builds a venv
    // and pip-installs, whose backend worst case is ~720s. The old 120s
    // default fired DURING healthy runs, Claude saw a timeout error and
    // retried, and the browser ended up running the same tool twice.
    let timeout = std::time::Duration::from_secs(
        std::env::var("APP_CLIENT_TOOL_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(840),
    );
    // A frozen or hidden-and-frozen tab keeps the socket open but runs no
    // JS, so the long budget alone would stall for 14 minutes. The
    // frontend sends an application-level heartbeat every 20s (background
    // tabs throttle timers to about once a minute, so the staleness bar
    // must sit above that); once the page has been silent past the bar,
    // fail fast with an error that tells the model NOT to retry.
    const HEARTBEAT_STALE_SECS: u64 = 100;
    let started = std::time::Instant::now();
    let outcome: Result<serde_json::Value, String> = loop {
        match tokio::time::timeout(std::time::Duration::from_secs(10), &mut rx).await {
            Ok(Ok(value)) => break Ok(value),
            Ok(Err(_)) => {
                break Err(
                    "the browser page disconnected before answering this tool call. \
                     It cannot run until the user reloads the page. Do not retry; \
                     tell the user to reload the page and re-open the project folder."
                        .into(),
                )
            }
            Err(_) => {
                if started.elapsed() >= timeout {
                    break Err(format!(
                        "timed out after {}s waiting for the browser to run '{}'. \
                         Do not retry; tell the user something is wrong with the page.",
                        timeout.as_secs(),
                        name
                    ));
                }
                let stale = {
                    let hb = state.last_heartbeat.lock().await;
                    hb.get(session_id)
                        .map(|t| t.elapsed().as_secs() >= HEARTBEAT_STALE_SECS)
                };
                // Only enforce when this session has heartbeated at least
                // once: an older frontend build never sends them, and
                // failing those sessions would be a false positive.
                if stale == Some(true) {
                    break Err(format!(
                        "the browser tab looks frozen or minimized (no heartbeat for \
                         {HEARTBEAT_STALE_SECS}s), so it cannot run '{name}'. Do not \
                         retry; ask the user to bring the Chrome window to the front, \
                         then ask again."
                    ));
                }
            }
        }
    };
    // Always try to clear the pending entry on exit.
    state
        .pending_client_tools
        .lock()
        .await
        .remove(&tool_call_id);

    outcome
}
