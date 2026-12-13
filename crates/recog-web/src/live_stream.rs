//! The two WebSocket endpoints: `/api/live/stream` (the live meeting, the Copilot
//! relay) and `/api/meetings/{id}/watch`.
//!
//! Both are gated by the Origin allowlist before the handshake completes (WebSockets
//! bypass CORS). The live stream sends `init` with the current meeting, then the cached
//! agent-state frame and the shared dialog (`copilot_history`), and relays the
//! browser's Copilot frame types to the bridge verbatim, answering
//! `bridge_disconnected` when the link is down. `init` carries `chat_images`: true
//! when this server and the bridge both relay the parts of images pasted into the
//! Copilot chat, so a panel served after a `git pull` knows the running services are
//! new enough for them. A
//! frame longer than the bridge takes is answered with an error instead of being
//! relayed. Closing a tab sends nothing upstream.

use std::sync::Arc;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use axum::http::HeaderMap;
use futures_util::{SinkExt as _, StreamExt as _};
use recog_core::image_parts::MAX_FRAME_BYTES;
use recog_core::meeting_storage::MeetingStorage;
use recog_core::protocol;
use recog_core::pyjson::{Map, Value};
use recog_core::ws_origin::origin_allowed;
use tokio::sync::{mpsc, oneshot};

use crate::json;
use crate::request::loads_untrusted;
use crate::server::{AppState, INBOUND_COPILOT_TYPES};
use crate::util::Client;

/// Why a WebSocket handshake is refused: duplicate Origin headers or an origin
/// outside the allowlist.
#[must_use]
pub fn origin_rejection(headers: &HeaderMap, extra: &[String]) -> Option<String> {
    let origins: Vec<String> =
        headers.get_all("origin").iter().map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).collect();
    if origins.len() > 1 {
        return Some("duplicate Origin headers".to_owned());
    }
    let origin = origins.first().map(String::as_str);
    if origin_allowed(origin, extra) {
        return None;
    }
    Some(format!("disallowed origin {}", origin.map_or_else(|| "None".to_owned(), recog_core::py::repr)))
}

/// `handle_client_frame`: a whitelisted Copilot frame relayed verbatim; on failure
/// the originating client gets `bridge_disconnected` with its `request_id`.
pub async fn handle_client_frame(state: &AppState, raw: &str, reply: &(dyn Fn(String) -> bool + Sync)) {
    let Some(data) = copilot_frame(raw) else { return };
    if held_back(state, raw, &data, reply) {
        return;
    }
    let sent = match state.subscriber() {
        Some(subscriber) => subscriber.send(raw.to_owned()).await,
        None => false,
    };
    if sent {
        return;
    }
    let frame = json::object([
        ("type", Value::from(protocol::COPILOT_STATUS)),
        ("status", Value::from(protocol::STATUS_BRIDGE_DISCONNECTED)),
        ("request_id", data.get("request_id").cloned().unwrap_or(Value::Null)),
    ]);
    if !reply(json::ascii(&frame)) {
        eprintln!("[live-stream] bridge_disconnected reply failed: connection closed");
    }
}

/// The browser's frame when it is an object of a whitelisted Copilot type; anything
/// else is dropped with a line in the log.
fn copilot_frame(raw: &str) -> Option<Map> {
    let data = match loads_untrusted(raw) {
        Ok(Value::Object(map)) => map,
        Ok(_) => {
            eprintln!("[live-stream] dropped non-object client frame");
            return None;
        }
        Err(_) => {
            eprintln!("[live-stream] dropped malformed client frame");
            return None;
        }
    };
    let kind = data.get("type");
    if !kind.and_then(Value::as_str).is_some_and(|k| INBOUND_COPILOT_TYPES.contains(&k)) {
        let shown = kind.map_or_else(|| "None".to_owned(), Value::py_repr);
        eprintln!("[live-stream] dropped non-copilot client frame type={shown}");
        return None;
    }
    Some(data)
}

/// Whether a frame the bridge must not get goes no further, its request told when it
/// has one: images for a bridge that has not said it relays them, or a frame past the
/// bridge's limit, on which the bridge would close the link of every tab.
fn held_back(state: &AppState, raw: &str, data: &Map, reply: &(dyn Fn(String) -> bool + Sync)) -> bool {
    if !state.chat_images() && carries_images(data) {
        refuse_images(data, reply);
        return true;
    }
    if raw.len() <= MAX_FRAME_BYTES {
        return false;
    }
    eprintln!("[live-stream] dropped a client frame of {} bytes, over the bridge's limit", raw.len());
    let frame = json::object([
        ("type", Value::from(protocol::COPILOT_STATUS)),
        ("status", Value::from("error")),
        ("request_id", data.get("request_id").cloned().unwrap_or(Value::Null)),
        ("message", Value::from("Кадр больше, чем принимает служба Recog.")),
    ]);
    reply(json::ascii(&frame));
    true
}

/// A part of a pasted image, or a question that names images.
fn carries_images(data: &Map) -> bool {
    match data.get("type").and_then(Value::as_str) {
        Some(protocol::COPILOT_CHAT_IMAGE_PART) => true,
        Some(protocol::COPILOT_CHAT_MESSAGE) => data.get("image_count").is_some_and(|n| *n != Value::Null),
        _ => false,
    }
}

/// Images for a bridge that has not said it relays them (an older one would hand the
/// parts to its session recorder): the parts go nowhere, the question gets an error.
fn refuse_images(data: &Map, reply: &(dyn Fn(String) -> bool + Sync)) {
    if data.get("type").and_then(Value::as_str) != Some(protocol::COPILOT_CHAT_MESSAGE) {
        return;
    }
    let frame = json::object([
        ("type", Value::from(protocol::COPILOT_STATUS)),
        ("status", Value::from("error")),
        ("request_id", data.get("request_id").cloned().unwrap_or(Value::Null)),
        (
            "message",
            Value::from(
                "Картинки не отправлены: мост Recog их не принимает. Выполните `cargo setup` и вне звонка `recog service restart`.",
            ),
        ),
    ]);
    reply(json::ascii(&frame));
}

/// How an endpoint's receive loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Closed,
    Crashed,
}

/// Drains a client's queue into its socket until the endpoint says how it ended.
fn spawn_writer(
    mut sink: futures_util::stream::SplitSink<WebSocket, Message>,
    mut rx: mpsc::UnboundedReceiver<String>,
    close: oneshot::Receiver<Ended>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut close = close;
        let ended = loop {
            tokio::select! {
                biased;
                ended = &mut close => break ended.unwrap_or(Ended::Closed),
                message = rx.recv() => match message {
                    Some(text) => {
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            return;
                        }
                    }
                    None => break close.await.unwrap_or(Ended::Closed),
                },
            }
        };
        while let Ok(text) = rx.try_recv() {
            let _ = sink.send(Message::Text(text.into())).await;
        }
        // An endpoint that died (Starlette's receive_text on a binary frame) drops the
        // connection without a closing handshake.
        if ended == Ended::Closed {
            let _ = sink.send(Message::Close(Some(CloseFrame { code: 1000, reason: "".into() }))).await;
            let _ = sink.close().await;
        }
    })
}

/// The `init` frame of a current meeting, which becomes the live watcher's, its
/// rows already sent marked seen.
fn current_init(
    state: &AppState,
    storage: &MeetingStorage,
    current: &Value,
    active: &[Value],
) -> Result<Value, String> {
    let fields = current.as_object().cloned().unwrap_or_default();
    let id = fields.get("id").map(Value::py_str).unwrap_or_default();
    let source = fields.get("source").filter(|v| !v.is_null()).cloned();
    let refine = source.as_ref().and_then(Value::as_str) == Some("ktalk");
    state.live_watcher.set_current_meeting(Some(&id), source);
    let meeting = storage.get_meeting(&id).map_err(|e| e.to_string())?;
    let segments = meeting
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|m| m.get("segments"))
        .cloned()
        .unwrap_or(Value::Array(Vec::new()));
    if let Value::Array(rows) = &segments {
        state.live_watcher.seed_post_init_watermark(rows.iter().filter_map(|s| s.as_object()?.get("id")));
    }
    Ok(json::object([
        ("type", Value::from("init")),
        ("meeting", current.clone()),
        ("segments", segments),
        ("active_meetings", Value::Array(active.to_vec())),
        ("refine_enabled", Value::Bool(refine)),
        ("chat_images", Value::Bool(state.chat_images())),
    ]))
}

/// What the live stream sends right after the handshake.
async fn send_init(state: &Arc<AppState>, client: &Client) -> Result<(), String> {
    let storage = state.config.storage().map_err(|e| e.to_string())?;
    let (guard, active) =
        state.live_watcher.read_active_meetings(state.config.storage().map_err(|e| e.to_string())?).await;
    let active = active.map_err(|e| e.to_string())?;
    let init = match active.first() {
        Some(current) => current_init(state, &storage, current, &active)?,
        None => json::object([
            ("type", Value::from("init")),
            ("meeting", Value::Null),
            ("segments", Value::Array(Vec::new())),
            ("active_meetings", Value::Array(Vec::new())),
            ("refine_enabled", Value::Bool(false)),
            ("chat_images", Value::Bool(state.chat_images())),
        ]),
    };
    drop(guard);
    client.send_text(&json::ascii(&init));
    if let Some(primer) = state.agent_state_primer() {
        client.send_text(&primer);
    }
    if let Some(reset) = state.dialog_reset() {
        client.send_text(&reset);
    }
    if let Some(history) = state.dialog_history() {
        client.send_text(&history);
    }
    Ok(())
}

/// `/api/live/stream` after an accepted handshake.
pub async fn live_stream(state: Arc<AppState>, socket: WebSocket) {
    let (sink, mut stream) = socket.split();
    let (client, rx) = Client::new();
    let (close_tx, close_rx) = oneshot::channel();
    let writer = spawn_writer(sink, rx, close_rx);
    state.live_watcher.register(client.clone());
    if let Err(message) = send_init(&state, &client).await {
        client.send_text(&json::ascii(&json::object([
            ("type", Value::from("error")),
            ("message", Value::from(message)),
        ])));
    }
    let reply_client = client.clone();
    let reply = move |raw: String| reply_client.send_text(&raw);
    let mut close_code = None;
    while let Some(message) = stream.next().await {
        match message {
            Ok(Message::Text(text)) => handle_client_frame(&state, text.as_str(), &reply).await,
            Ok(Message::Binary(_)) => {
                // Starlette's receive_text fails on a binary frame; the handler dies.
                close_code = Some(Ended::Crashed);
                break;
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    state.live_watcher.unregister(&client);
    let _ = close_tx.send(close_code.unwrap_or(Ended::Closed));
    drop(client);
    drop(reply);
    let _ = writer.await;
}

/// `/api/meetings/{meeting_id}/watch`: new transcript rows of one meeting.
pub async fn watch_meeting(state: Arc<AppState>, meeting_id: String, socket: WebSocket) {
    let (sink, mut stream) = socket.split();
    let (client, rx) = Client::new();
    let (close_tx, close_rx) = oneshot::channel();
    let writer = spawn_writer(sink, rx, close_rx);
    state.transcript_watcher.register(&meeting_id, client.clone());
    let mut close_code = None;
    while let Some(message) = stream.next().await {
        match message {
            Ok(Message::Binary(_)) => {
                close_code = Some(Ended::Crashed);
                break;
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }
    state.transcript_watcher.unregister(&meeting_id, &client);
    let _ = close_tx.send(close_code.unwrap_or(Ended::Closed));
    drop(client);
    let _ = writer.await;
}
