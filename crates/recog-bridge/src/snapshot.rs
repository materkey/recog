//! A frame of each screen share for `recog context screenshot`
//! (docs/plans/2026-12-04-screen-share-snapshot.md, A1).
//!
//! The command connects to [`SNAPSHOT_PATH`] and becomes a requester: it is never an
//! extension, gets no primers or broadcasts, and the bridge sends it nothing it did
//! not ask for. Its `screen_share_snapshot_request {request_id, meeting_id}` goes to
//! the call's owner only, and only when the owner's `meeting_join` advertised
//! [`protocol::CAPABILITY_SCREEN_SNAPSHOT`]. The owner answers with parts
//! (`screen_share_snapshot_part`) and one closing `screen_share_snapshot`; the bridge
//! takes them from that owner only, while it still owns the call, rebuilds each from
//! its checked fields and queues it to the requester ([`crate::parts_relay`]).
//!
//! A request ends with an error when the meeting starts or ends under it, the owner
//! leaves, [`SNAPSHOT_IDLE`] passes without a frame or [`SNAPSHOT_TOTAL`] in all, or
//! the parts go past [`MAX_REQUEST_BYTES`]; the error is queued after the parts
//! already sent, so it is always the requester's last frame.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use recog_core::image_parts::{MAX_IMAGES, MAX_REQUEST_BYTES, PART_BYTES};
use recog_core::protocol;
use recog_core::pyjson::{Map, Value};

use crate::bridge::Bridge;
use crate::client::{Client, ClientId, Connection};
use crate::json::{self, dumps};
use crate::obj;
use crate::parts_relay::PartsRelay;

/// The path a requester connects to.
pub const SNAPSHOT_PATH: &str = "/snapshot";
/// A request with no frame from the owner for this long ends.
pub const SNAPSHOT_IDLE: Duration = Duration::from_secs(8);
/// A request ends this long after it was asked, frames or not.
pub const SNAPSHOT_TOTAL: Duration = Duration::from_secs(20);
/// Requests waiting at once.
const MAX_PENDING: usize = 4;
/// The base64 text of one part.
const PART_TEXT: usize = PART_BYTES.div_ceil(3) * 4;
/// Shares an answer may list.
pub const MAX_SHARES: usize = 32;
/// Characters kept of a text field of an answer.
const MAX_TEXT: usize = 200;
/// How long the id of an ended request stays refused: longer than the owner can take
/// to answer it.
const ENDED_ID_KEPT: Duration = Duration::from_secs(60);
/// Ended ids remembered at most.
const MAX_ENDED_IDS: usize = 64;

/// One request on its way.
pub(crate) struct Snapshot {
    requester: ClientId,
    owner: ClientId,
    started: f64,
    last_frame: f64,
    /// Bytes of the parts so far, decoded.
    bytes: usize,
    relay: PartsRelay,
}

fn error_frame(request_id: &str, reason: &str) -> String {
    dumps(&obj! {
        "type" => protocol::SCREEN_SHARE_SNAPSHOT,
        "request_id" => request_id,
        "status" => "error",
        "reason" => reason,
    })
}

/// A part's fields, checked.
struct Part<'a> {
    index: i128,
    seq: i128,
    last: bool,
    data: &'a str,
}

impl<'a> Part<'a> {
    fn read(data: &'a Map) -> Option<Self> {
        let index = match data.get("index") {
            Some(Value::Int(i)) if (0..MAX_IMAGES as i128).contains(i) => *i,
            _ => return None,
        };
        let seq = match data.get("seq") {
            Some(Value::Int(s)) if (0..=MAX_REQUEST_BYTES as i128).contains(s) => *s,
            _ => return None,
        };
        let Some(Value::Bool(last)) = data.get("last") else { return None };
        let text = data.get("data").and_then(Value::as_str).filter(|t| t.len() <= PART_TEXT)?;
        Some(Self { index, seq, last: *last, data: text })
    }

    fn frame(&self, request_id: &str) -> String {
        dumps(&obj! {
            "type" => protocol::SCREEN_SHARE_SNAPSHOT_PART,
            "request_id" => request_id,
            "index" => Value::Int(self.index),
            "seq" => Value::Int(self.seq),
            "last" => self.last,
            "data" => self.data,
        })
    }
}

fn short_text(value: &str) -> Value {
    Value::from(value.chars().take(MAX_TEXT).collect::<String>())
}

/// One share of an answer, its known fields of the right type only.
fn share_of(value: &Value) -> Option<Value> {
    let share = value.as_object()?;
    let mut out = Map::new();
    for (key, field) in share.iter() {
        let kept = match (key.as_str(), field) {
            ("index" | "width" | "height" | "bytes" | "parts", Value::Int(n)) => Value::Int(*n),
            ("name", Value::Null) => Value::Null,
            ("name" | "status" | "mime_type", Value::Str(s)) => short_text(s),
            _ => continue,
        };
        out.insert(key.clone(), kept);
    }
    Some(Value::Object(out))
}

/// The owner's closing frame rebuilt from its checked fields; None when its status is
/// neither `ok` nor `error`.
fn answer_frame(request_id: &str, data: &Map) -> Option<String> {
    let status = data.get("status").and_then(Value::as_str).filter(|s| matches!(*s, "ok" | "error"))?;
    let mut frame = Map::new();
    frame.insert("type", Value::from(protocol::SCREEN_SHARE_SNAPSHOT));
    frame.insert("request_id", Value::from(request_id));
    frame.insert("status", Value::from(status));
    if let Some(Value::Str(reason)) = data.get("reason") {
        frame.insert("reason", short_text(reason));
    }
    if let Some(Value::Bool(own)) = data.get("own_sharing") {
        frame.insert("own_sharing", Value::Bool(*own));
    }
    if let Some(Value::Array(shares)) = data.get("shares") {
        frame.insert("shares", Value::Array(shares.iter().filter_map(share_of).take(MAX_SHARES).collect()));
    }
    Some(dumps(&Value::Object(frame)))
}

fn advertises_snapshot(data: &Map) -> bool {
    data.get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|words| words.iter().any(|w| w.as_str() == Some(protocol::CAPABILITY_SCREEN_SNAPSHOT)))
}

impl Bridge {
    /// A requester's connection, from the handshake to its departure.
    pub(crate) async fn serve_requester(self: &Arc<Self>, connection: Connection) {
        let Connection { sink, mut inbound, remote_address, origins, .. } = connection;
        // A browser page always sends an Origin; the command never does.
        if let Some(origin) = origins.as_deref().and_then(<[String]>::first) {
            self.log(&format!(
                "[KTalk Bridge] Rejected snapshot connection: Origin {} ({remote_address})",
                recog_core::py::repr(origin)
            ));
            let _ = sink.close(1008, "origin not allowed".to_owned()).await;
            return;
        }
        let client = Client::new(self.next_client_id(), sink, remote_address);
        {
            let mut st = self.st();
            st.clients.all.insert(client.id, client.clone());
            st.clients.requesters.insert(client.id);
        }
        self.log(&format!("[KTalk Bridge] Snapshot requester connected from {}", client.remote_address));
        while let Some(message) = inbound.next().await {
            let Ok(message) = message else { break };
            if let Some(Value::Object(data)) = self.parse_inbound(&message)
                && data.get("type").and_then(Value::as_str) == Some(protocol::SCREEN_SHARE_SNAPSHOT_REQUEST)
            {
                self.on_snapshot_request(&client, &data).await;
            }
        }
        self.disconnect(&client).await;
    }

    /// A `meeting_join` that advertises the snapshot puts its client in the set the
    /// requests check (the owner's own word, not a field the next join overwrites).
    pub(crate) fn note_capabilities(&self, data: &Map, client: Option<&Arc<Client>>) {
        if let Some(client) = client
            && advertises_snapshot(data)
        {
            self.st().snapshot_capable.insert(client.id);
        }
    }

    async fn on_snapshot_request(self: &Arc<Self>, requester: &Arc<Client>, data: &Map) {
        let Some(request_id) = json::nonempty_str(data.get("request_id")) else {
            self.log("[KTalk Bridge] screen_share_snapshot_request missing/invalid request_id — ignored");
            return;
        };
        let owner = match self.snapshot_owner(request_id, json::nonempty_str(data.get("meeting_id"))) {
            Ok(owner) => owner,
            Err(reason) => {
                self.log(&format!("[KTalk Bridge] Screen share snapshot {request_id} refused: {reason}"));
                let _ = self.send_bounded(requester, &error_frame(request_id, reason)).await;
                return;
            }
        };
        let relay = PartsRelay::start(self.clone(), requester.clone());
        let now = self.clock.monotonic();
        let record =
            Snapshot { requester: requester.id, owner: owner.id, started: now, last_frame: now, bytes: 0, relay };
        self.st().snapshots.insert(request_id.to_owned(), record);
        self.log(&format!("[KTalk Bridge] Screen share snapshot {request_id} asked of {}", owner.remote_address));
        let frame = obj! {"type" => protocol::SCREEN_SHARE_SNAPSHOT_REQUEST, "request_id" => request_id};
        if !matches!(self.send_bounded(&owner, &dumps(&frame)).await, Ok(true)) {
            self.fail_snapshot(request_id, "owner_unreachable");
        }
    }

    /// The owner a request goes to, or why it is refused.
    fn snapshot_owner(&self, request_id: &str, meeting_id: Option<&str>) -> Result<Arc<Client>, &'static str> {
        let meeting_id = meeting_id.ok_or("bad_request")?;
        if self.snapshot_id_taken(request_id) {
            return Err("duplicate");
        }
        self.policy_source.screens_allowed()?;
        if !self.is_conference_active() {
            return Err("no_meeting");
        }
        if self.current_meeting_id().as_deref() != Some(meeting_id) {
            return Err("meeting_changed");
        }
        let st = self.st();
        let owner = st
            .meeting_owner
            .filter(|o| st.clients.connected.contains(o))
            .and_then(|o| st.clients.all.get(&o).cloned())
            .ok_or("no_meeting")?;
        if !st.snapshot_capable.contains(&owner.id) {
            return Err("unsupported");
        }
        if st.snapshots.len() >= MAX_PENDING {
            return Err("busy");
        }
        Ok(owner)
    }

    /// A request under `request_id` is on its way or ended lately.
    fn snapshot_id_taken(&self, request_id: &str) -> bool {
        let kept = self.clock.monotonic() - ENDED_ID_KEPT.as_secs_f64();
        let mut st = self.st();
        while st.snapshots_ended.front().is_some_and(|(_, ended)| *ended < kept) {
            st.snapshots_ended.pop_front();
        }
        st.snapshots.contains_key(request_id) || st.snapshots_ended.iter().any(|(id, _)| id == request_id)
    }

    /// Takes a request out of the pending ones, its id kept for a while.
    fn end_snapshot(&self, request_id: &str) -> Option<Snapshot> {
        let now = self.clock.monotonic();
        let mut st = self.st();
        let record = st.snapshots.shift_remove(request_id)?;
        if st.snapshots_ended.len() >= MAX_ENDED_IDS {
            st.snapshots_ended.pop_front();
        }
        st.snapshots_ended.push_back((request_id.to_owned(), now));
        Some(record)
    }

    /// The snapshot frames an extension sends (and a request from one, refused).
    pub(crate) fn process_snapshot_frame(&self, msg_type: &str, data: &Map, client: Option<&Arc<Client>>) {
        match msg_type {
            protocol::SCREEN_SHARE_SNAPSHOT_PART => self.on_snapshot_part(data, client),
            protocol::SCREEN_SHARE_SNAPSHOT => self.on_snapshot_answer(data, client),
            _ => self.log(
                "[KTalk Bridge] screen_share_snapshot_request from a client that is not a snapshot requester — ignored",
            ),
        }
    }

    /// The request a frame answers, when it came from that request's owner while it
    /// still owns the call; a request whose owner lost the call ends.
    fn snapshot_of_owner<'a>(&self, msg_type: &str, data: &'a Map, client: Option<&Arc<Client>>) -> Option<&'a str> {
        let Some(request_id) = json::nonempty_str(data.get("request_id")) else {
            self.log(&format!("[KTalk Bridge] {msg_type} missing/invalid request_id — ignored"));
            return None;
        };
        let (owner, owns_call) = {
            let st = self.st();
            let Some(record) = st.snapshots.get(request_id) else {
                drop(st);
                self.log_rate_limited(
                    "bridge-snapshot-unknown",
                    &format!("[KTalk Bridge] {msg_type} for an unknown request — dropped"),
                );
                return None;
            };
            (record.owner, st.meeting_owner == Some(record.owner))
        };
        if client.map(|c| c.id) != Some(owner) {
            self.log_rate_limited(
                "bridge-snapshot-foreign",
                &format!("[KTalk Bridge] {msg_type} from a client the request was not asked of — ignored"),
            );
            return None;
        }
        if !owns_call {
            self.fail_snapshot(request_id, "owner_changed");
            return None;
        }
        Some(request_id)
    }

    fn on_snapshot_part(&self, data: &Map, client: Option<&Arc<Client>>) {
        let Some(request_id) = self.snapshot_of_owner(protocol::SCREEN_SHARE_SNAPSHOT_PART, data, client) else {
            return;
        };
        let Some(part) = Part::read(data) else { return self.fail_snapshot(request_id, "bad_part") };
        let now = self.clock.monotonic();
        let relay = {
            let mut st = self.st();
            let Some(record) = st.snapshots.get_mut(request_id) else { return };
            record.bytes += part.data.len() / 4 * 3;
            record.last_frame = now;
            (record.bytes <= MAX_REQUEST_BYTES).then(|| record.relay.clone())
        };
        match relay {
            None => self.fail_snapshot(request_id, "over_limit"),
            Some(relay) if !relay.push(part.frame(request_id)) => self.fail_snapshot(request_id, "overflow"),
            Some(_) => {}
        }
    }

    fn on_snapshot_answer(&self, data: &Map, client: Option<&Arc<Client>>) {
        let Some(request_id) = self.snapshot_of_owner(protocol::SCREEN_SHARE_SNAPSHOT, data, client) else {
            return;
        };
        let Some(frame) = answer_frame(request_id, data) else { return self.fail_snapshot(request_id, "bad_answer") };
        let Some(record) = self.end_snapshot(request_id) else { return };
        record.relay.close_with(frame);
        self.log(&format!("[KTalk Bridge] Screen share snapshot {request_id} answered ({} bytes)", record.bytes));
    }

    /// Ends a request with an error queued after what was already sent.
    fn fail_snapshot(&self, request_id: &str, reason: &str) {
        let Some(record) = self.end_snapshot(request_id) else { return };
        record.relay.abort_with(error_frame(request_id, reason));
        self.log(&format!("[KTalk Bridge] Screen share snapshot {request_id} failed: {reason}"));
    }

    fn fail_snapshots_where(&self, reason: &str, matches: impl Fn(&Snapshot) -> bool) {
        let ids: Vec<String> =
            self.st().snapshots.iter().filter(|(_, r)| matches(r)).map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.fail_snapshot(&id, reason);
        }
    }

    /// A meeting started or ended: no request may answer from the next one, even in
    /// the same room (which keeps the meeting id).
    pub(crate) fn fail_snapshots_of_meeting(&self, reason: &str) {
        self.fail_snapshots_where(reason, |_| true);
    }

    /// The owner left: its requests end.
    pub(crate) fn fail_snapshots_of_owner(&self, owner: ClientId) {
        self.fail_snapshots_where("owner_gone", |r| r.owner == owner);
    }

    /// The requester left: its requests go without a word; the owner's late parts
    /// find no request.
    pub(crate) fn drop_snapshots_of_requester(&self, requester: ClientId) {
        let ids: Vec<String> =
            self.st().snapshots.iter().filter(|(_, r)| r.requester == requester).map(|(id, _)| id.clone()).collect();
        for id in ids {
            if let Some(record) = self.end_snapshot(&id) {
                record.relay.stop();
            }
        }
    }

    /// The deadlines, on the monotonic clock (from `periodic`, once a second).
    pub(crate) fn check_snapshot_deadlines(&self) {
        let now = self.clock.monotonic();
        let (idle, total) = (SNAPSHOT_IDLE.as_secs_f64(), SNAPSHOT_TOTAL.as_secs_f64());
        self.fail_snapshots_where("timeout", |r| now - r.last_frame > idle || now - r.started > total);
    }
}
