//! Chat boundaries belong to the bridge. The web server keeps one replayable
//! dialog and the channel keeps the corresponding backlog for polling agents.
use std::sync::Arc;
use std::time::Duration;

use recog_core::protocol;
use recog_core::pyjson::{Map, Value};
use tokio::sync::watch;

use crate::bridge::Bridge;
use crate::client::Client;
use crate::obj;

const MANUAL_DIALOG_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const FRESH_AGENT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct Dialog {
    pub last_activity: Option<f64>,
    pub conference: Option<String>,
    pub waiting: Option<watch::Sender<()>>,
    generation: u64,
}

impl Bridge {
    pub(crate) async fn conference_dialog(&self, id: Option<&str>) {
        if id.is_some() && self.st().dialog.conference.as_deref() == id {
            return;
        }
        self.reset_dialog(None).await;
        self.st().dialog.conference = id.map(str::to_owned);
    }

    /// A timeout keeps the first new question (including its already uploaded images).
    pub(crate) async fn reset_dialog(&self, question: Option<&str>) {
        let generation = {
            let mut st = self.st();
            st.dialog.conference = None;
            st.dialog.generation += 1;
            st.dialog.generation
        };
        let frame = obj! {
            "type" => protocol::COPILOT_DIALOG_RESET,
            "generation" => Value::Int(i128::from(generation)),
            "request_id" => Value::from(question),
        };
        self.broadcast_to_subscribers(&frame).await;
        self.broadcast_to_channel_clients(&frame).await;
    }

    /// An already connected agent cannot confirm its own replacement.
    pub(crate) fn dialog_ready(&self, data: &Map, client: Option<&Arc<Client>>) {
        let mut st = self.st();
        if client.is_some_and(|c| st.clients.channels.contains(&c.id))
            && data.get("generation") == Some(&Value::Int(i128::from(st.dialog.generation)))
            && let Some(waiter) = st.dialog.waiting.take()
        {
            st.dialog.last_activity = None;
            waiter.send_replace(());
        }
    }

    pub(crate) fn manual_dialog_expired(&self) -> bool {
        let st = self.st();
        st.manual_copilot_active
            && (st.dialog.waiting.is_some()
                || st
                    .dialog
                    .last_activity
                    .is_some_and(|last| self.clock.time() - last >= MANUAL_DIALOG_IDLE_TIMEOUT.as_secs_f64()))
    }

    fn manual_dialog_allowed(&self) -> bool {
        self.manual_copilot_active() && !self.is_conference_active() && self.policy_enabled()
    }

    /// Recheck ownership after Stop: a conference may have started during the send.
    async fn restart_manual_agent(&self) -> bool {
        let stop = obj! {"type" => protocol::COPILOT_STOP_REQUEST, "request_id" => "manual-idle"};
        let start = obj! {"type" => protocol::COPILOT_SPAWN_REQUEST, "request_id" => "manual-idle"};
        self.manual_copilot_active()
            && self.relay_to_supervisors(&stop).await
            && self.manual_copilot_active()
            && self.relay_to_supervisors(&start).await
    }

    /// Check only on interaction. A reader can leave a panel open indefinitely.
    pub(crate) async fn prepare_dialog(&self, client: Option<&Arc<Client>>, request: &str) -> bool {
        if !self.manual_dialog_expired() {
            return true;
        }
        let _guard = self.manual_lock.lock().await;
        if !self.manual_dialog_allowed() {
            return false;
        }
        if !self.manual_dialog_expired() || self.st().dialog.waiting.is_some() {
            return true;
        }
        self.mark_stale(Some(""), true);
        self.st().dialog.waiting = Some(watch::channel(()).0);
        self.reset_dialog(Some(request)).await;
        if self.restart_manual_agent().await {
            return true;
        }
        self.st().dialog.waiting = None;
        self.reply_copilot_status(client, request, "error", "Не удалось запустить новый диалог Copilot.").await;
        false
    }

    /// Wait off the shared subscriber's read loop. A question timing out does
    /// not cancel startup: a retry joins the same generation. Stop or a join
    /// drops the sender, cancelling every question waiting for this agent.
    pub(crate) fn hold_for_agent(self: &Arc<Self>, data: &Map, client: Option<&Arc<Client>>, id: &str) -> bool {
        let (generation, mut ready) = {
            let st = self.st();
            let Some(waiting) = &st.dialog.waiting else { return false };
            (st.dialog.generation, waiting.subscribe())
        };
        let Some(client) = client.cloned() else { return true };
        let bridge = self.clone();
        let data = data.clone();
        let id = id.to_owned();
        self.spawn_background(async move {
            bridge.notify_agent_wait(&client, &id).await;
            let started = tokio::time::timeout(FRESH_AGENT_TIMEOUT, ready.changed()).await;
            {
                let st = bridge.st();
                if !st.clients.registered(client.id) || st.dialog.generation != generation {
                    return;
                }
            }
            if matches!(started, Ok(Ok(()))) && bridge.manual_dialog_allowed() {
                if let Err(e) = bridge.forward_chat(&data, Some(&client)).await {
                    bridge.log(&format!("[KTalk Bridge] Failed to forward question: {e}"));
                }
            } else {
                bridge
                    .reply_copilot_status(
                        Some(&client),
                        &id,
                        "error",
                        "Новый диалог Copilot не готов. Повторите запрос.",
                    )
                    .await;
            }
        });
        true
    }

    async fn notify_agent_wait(&self, client: &Arc<Client>, id: &str) {
        let status = obj! {
            "type" => protocol::COPILOT_STATUS, "status" => "waiting_for_agent", "request_id" => id,
            "ready_timeout_ms" => Value::Int(i128::from(FRESH_AGENT_TIMEOUT.as_secs()) * 1000),
        };
        let _ = self.send_bounded(client, &crate::json::dumps(&status)).await;
    }
}
