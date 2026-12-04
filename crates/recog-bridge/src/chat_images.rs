//! Images pasted into the Copilot chat (docs/plans/2026-12-04-screen-share-snapshot.md,
//! B1).
//!
//! A panel sends a question's images as `copilot_chat_image_part` frames before the
//! `copilot_chat_message` itself. While the Copilot is on, the bridge takes the parts
//! from an extension or a subscriber (the web server), rebuilds each from its checked
//! fields and queues it to every Copilot channel ([`crate::parts_relay`]); the question
//! from the same sender is queued after them, so a channel gets it last. Nobody else
//! gets the pixels: the question and its echo carry only `image_count`.
//!
//! The parts of a question go no further when one is malformed or out of order (the
//! panels send each image's parts in turn, from the first image), when they pass
//! [`MAX_REQUEST_BYTES`], when their sender leaves, or when no question takes them
//! within [`CHAT_PARTS_IDLE`]. A question is refused to its sender unless the bridge
//! took every part of every image it names. A channel that falls behind gets no more
//! of a question's parts; it counts only the images it put together, so the question
//! still reaches that Copilot, with fewer images.
//!
//! A question belongs to the meeting its first part came in: a meeting starting or
//! ending (even the same room reopening, which keeps the meeting id), or the Copilot
//! being switched off, stops its parts; a question that comes after that is refused
//! to its sender. A question already queued behind its parts ([`ChatQuestion`]) is
//! stopped by the same events whoever still holds its record; its sender leaving does
//! not stop it. It is kept until every write of it, queued or straight to a channel
//! that joined after its parts, has ended, and its sender, still waiting after the
//! echo, gets an error when none of them went through.

use std::sync::Arc;
use std::time::Duration;

use recog_core::image_parts::MAX_REQUEST_BYTES;
use recog_core::protocol;
use recog_core::pyjson::Map;

use crate::bridge::Bridge;
use crate::client::{Client, ClientId};
use crate::json;
use crate::parts_relay::{Closing, Part, PartsRelay};

/// Parts that no question took for this long go no further.
pub const CHAT_PARTS_IDLE: Duration = Duration::from_secs(30);
/// Questions whose parts are on their way at once.
const MAX_PENDING: usize = 8;

/// The parts of one question on their way to the channels.
pub(crate) struct ChatImages {
    sender: ClientId,
    /// The meeting the question belongs to ([`Bridge::chat_meeting_id`]).
    meeting: Option<String>,
    /// A meeting started or ended since the first part.
    moved: bool,
    last_part: f64,
    /// Bytes of the parts so far, decoded.
    bytes: usize,
    /// The image and the part within it that come next, in the order panels send them.
    next: (i128, i128),
    /// Images whose every part came, in order.
    whole: i128,
    relays: ChatRelays,
    /// The question goes no further: its later parts are ignored, so that they do not
    /// start it again from the middle.
    dropped: bool,
}

impl ChatImages {
    fn stop(&self) {
        for (_, relay) in &self.relays {
            relay.stop();
        }
    }

    /// Still relaying, for introspection.
    pub(crate) fn relaying(&self) -> bool {
        !self.dropped
    }

    /// The part counted, when it is the one that comes next: a part lost on the way
    /// (the web server drops those it gets while its link to the bridge is down) or
    /// one of an upload whose record expired leaves a gap.
    fn follows(&mut self, part: &Part) -> bool {
        let (index, seq, last) = part.place();
        if (index, seq) != self.next {
            return false;
        }
        self.next = if last { (index + 1, 0) } else { (index, seq + 1) };
        self.whole += i128::from(last);
        true
    }
}

/// The relays that carry a question's parts, by channel; the question goes through
/// them after its parts.
pub(crate) type ChatRelays = Vec<(ClientId, PartsRelay)>;

/// A question queued behind its parts, until every write of it has ended.
pub(crate) struct ChatQuestion {
    request_id: String,
    sender: ClientId,
    relays: ChatRelays,
    /// How far its writes straight to the channels that had none of its parts got:
    /// one that went counts as [`Closing::Sent`].
    direct: Closing,
    /// Stopped by a meeting change or the Copilot switched off: kept until the writes
    /// under way then end, to tell its sender if none went.
    stopped: bool,
}

impl ChatQuestion {
    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    /// How far each copy got: those of its relays, then the direct one.
    fn closings(&self) -> Vec<Closing> {
        self.relays.iter().map(|(_, relay)| relay.closing()).chain([self.direct]).collect()
    }

    /// Nothing more to wait for: no write of it is under way, and its relays have
    /// nothing more to send unless it was stopped.
    fn settled(&self) -> bool {
        !self.closings().contains(&Closing::Sending)
            && (self.stopped || self.relays.iter().all(|(_, relay)| relay.done()))
    }
}

/// What became of a question, from how far each copy got.
#[derive(PartialEq, Eq)]
enum Fate {
    /// A channel has it.
    Delivered,
    /// No channel has it, nor will.
    Unsent,
    /// A write of it is under way.
    Undecided,
}

fn fate(closings: &[Closing]) -> Fate {
    if closings.contains(&Closing::Sent) {
        Fate::Delivered
    } else if closings.contains(&Closing::Sending) {
        Fate::Undecided
    } else {
        Fate::Unsent
    }
}

/// What the sender of a question with images that went nowhere is told.
pub(crate) const MEETING_MOVED: &str = "Вопрос не отправлен: встреча сменилась, пока шли картинки.";
/// What the sender of a question with images that no channel took is told.
pub(crate) const NOT_DELIVERED: &str = "Вопрос не дошёл до Copilot: отправьте его ещё раз.";
/// What the sender of a question naming images none of which came is told.
pub(crate) const IMAGES_LOST: &str = "Картинки не дошли до Copilot: отправьте вопрос ещё раз.";

/// What becomes of a part.
enum Taken {
    /// Queued to these relays.
    Relay(ChatRelays),
    /// Another sender's question, or one dropped before: nothing to do.
    Skip,
    /// The question goes no further, for this reason.
    Drop(&'static str),
}

impl Bridge {
    /// A chat page: an extension or a subscriber.
    fn may_paste(&self, client: &Client) -> bool {
        let st = self.st();
        st.clients.connected.contains(&client.id) || st.clients.subscribers.contains(&client.id)
    }

    pub(crate) fn on_chat_image_part(self: &Arc<Self>, data: &Map, client: Option<&Arc<Client>>) {
        if !self.policy_enabled() {
            return;
        }
        let Some(client) = client.filter(|c| self.may_paste(c)) else { return };
        let Some(request_id) = json::nonempty_str(data.get("request_id")) else { return };
        let part = Part::read(data);
        self.start_chat_images(request_id, client.id);
        match (self.take_part(request_id, client.id, part.as_ref()), part) {
            (Taken::Relay(relays), Some(part)) => self.queue_part(request_id, &part, &relays),
            (Taken::Drop(reason), _) => self.drop_chat_images(request_id, reason),
            _ => {}
        }
    }

    /// A record for the question of a first part; the oldest question makes room.
    fn start_chat_images(self: &Arc<Self>, request_id: &str, sender: ClientId) {
        let now = self.clock.monotonic();
        let meeting = self.chat_meeting_id();
        let evicted = {
            let mut st = self.st();
            if st.chat_images.contains_key(request_id) {
                return;
            }
            let evicted = if st.chat_images.len() >= MAX_PENDING { st.chat_images.shift_remove_index(0) } else { None };
            let channels = st.clients.list(&st.clients.channels);
            let relays = channels.into_iter().map(|c| (c.id, PartsRelay::start(self.clone(), c))).collect();
            let record = ChatImages {
                sender,
                meeting,
                moved: false,
                last_part: now,
                bytes: 0,
                next: (0, 0),
                whole: 0,
                relays,
                dropped: false,
            };
            st.chat_images.insert(request_id.to_owned(), record);
            evicted
        };
        if let Some((id, record)) = evicted {
            record.stop();
            if record.relaying() {
                self.log(&format!("[KTalk Bridge] Chat images {id} dropped: busy"));
            }
        }
    }

    /// The part counted against its question: its relays, or why it goes nowhere.
    fn take_part(&self, request_id: &str, sender: ClientId, part: Option<&Part>) -> Taken {
        let now = self.clock.monotonic();
        let mut st = self.st();
        let Some(record) = st.chat_images.get_mut(request_id).filter(|r| r.sender == sender) else {
            return Taken::Skip;
        };
        record.last_part = now;
        if record.dropped {
            return Taken::Skip;
        }
        let Some(part) = part else { return Taken::Drop("bad_part") };
        if !record.follows(part) {
            return Taken::Drop("out_of_order");
        }
        record.bytes += part.bytes();
        if record.bytes > MAX_REQUEST_BYTES {
            return Taken::Drop("over_limit");
        }
        Taken::Relay(record.relays.clone())
    }

    /// The part queued to every channel; a channel that fell behind or left gets
    /// nothing more of this question.
    fn queue_part(&self, request_id: &str, part: &Part, relays: &ChatRelays) {
        let frame = part.frame(protocol::COPILOT_CHAT_IMAGE_PART, request_id);
        let failed: Vec<ClientId> =
            relays.iter().filter(|(_, relay)| !relay.push(frame.clone())).map(|(channel, _)| *channel).collect();
        if failed.is_empty() {
            return;
        }
        for (_, relay) in relays.iter().filter(|(channel, _)| failed.contains(channel)) {
            relay.stop();
        }
        if let Some(record) = self.st().chat_images.get_mut(request_id) {
            record.relays.retain(|(channel, _)| !failed.contains(channel));
        }
    }

    /// The question's parts go no further; the record stays, so its later parts are
    /// ignored, until its question, its sender's departure or the idle time.
    fn drop_chat_images(&self, request_id: &str, reason: &str) {
        let relays = {
            let mut st = self.st();
            let Some(record) = st.chat_images.get_mut(request_id) else { return };
            record.dropped = true;
            std::mem::take(&mut record.relays)
        };
        for (_, relay) in relays {
            relay.stop();
        }
        self.log(&format!("[KTalk Bridge] Chat images {request_id} dropped: {reason}"));
    }

    /// The record removed; a question still relaying is logged with `reason`.
    fn forget_chat_images(&self, request_id: &str, reason: &str) {
        let Some(record) = self.st().chat_images.shift_remove(request_id) else { return };
        record.stop();
        if record.relaying() {
            self.log(&format!("[KTalk Bridge] Chat images {request_id} dropped: {reason}"));
        }
    }

    /// The question from the sender of its parts, `message`, queued behind them on
    /// each of `channels` that has them; the parts for a channel gone meanwhile stop.
    /// It is kept as a [`ChatQuestion`] until every write of it, these and the ones
    /// straight to the other channels, has ended. The channels that got it so; the
    /// others need it sent. The record stays, closed, until the idle time: a later
    /// part under its id would otherwise start a new relay that a question repeating
    /// the id could claim.
    pub(crate) fn queue_chat_question(
        &self,
        request_id: &str,
        client: Option<&Arc<Client>>,
        channels: &[Arc<Client>],
        message: &str,
    ) -> Vec<ClientId> {
        let now = self.clock.monotonic();
        let Some(sender) = client.map(|c| c.id) else { return Vec::new() };
        let mut st = self.st();
        let Some(record) = st.chat_images.get_mut(request_id).filter(|r| r.sender == sender) else {
            return Vec::new();
        };
        record.dropped = true;
        record.last_part = now;
        let (queued, gone): (ChatRelays, ChatRelays) =
            std::mem::take(&mut record.relays).into_iter().partition(|(id, _)| channels.iter().any(|c| c.id == *id));
        for (_, relay) in &gone {
            relay.stop();
        }
        for (_, relay) in &queued {
            relay.close_with(message.to_owned());
        }
        let relayed: Vec<ClientId> = queued.iter().map(|(id, _)| *id).collect();
        let direct = if channels.iter().any(|c| !relayed.contains(&c.id)) { Closing::Sending } else { Closing::Unsent };
        if !queued.is_empty() || direct == Closing::Sending {
            let question =
                ChatQuestion { request_id: request_id.to_owned(), sender, relays: queued, direct, stopped: false };
            st.chat_questions.push(question);
        }
        relayed
    }

    /// Why a question naming `count` images cannot go, as its sender is told: its
    /// meeting changed after its parts began (its text, title and transcript excerpt
    /// belong to that meeting), or the bridge did not take every part of those images
    /// in order.
    pub(crate) fn chat_images_refusal(
        &self,
        request_id: &str,
        client: Option<&Arc<Client>>,
        count: i128,
    ) -> Option<&'static str> {
        let current = self.chat_meeting_id();
        let sender = client.map(|c| c.id);
        match self.st().chat_images.get(request_id).filter(|r| Some(r.sender) == sender) {
            Some(record) if record.moved || record.meeting != current => Some(MEETING_MOVED),
            Some(record) if !record.dropped && record.whole >= count => None,
            _ => Some(IMAGES_LOST),
        }
    }

    /// Why a question cannot go under its `request_id`: the channel matches images to
    /// a question by that id alone, so it must name one question of one sender.
    pub(crate) fn chat_id_refusal(&self, request_id: &str, client: Option<&Arc<Client>>) -> Option<&'static str> {
        let st = self.st();
        if st.pending.contains_key(request_id) {
            return Some("with a request_id already waiting");
        }
        let sender = client.map(|c| c.id);
        st.chat_images
            .get(request_id)
            .is_some_and(|r| Some(r.sender) != sender)
            .then_some("under another client's request_id")
    }

    /// A meeting started or ended, or the Copilot was switched off: the parts on
    /// their way, and the questions queued behind them, go no further. The questions
    /// that reached no channel, with their senders; one still being written stays,
    /// stopped, until [`Self::check_chat_image_deadlines`] sees how that write ended.
    pub(crate) fn stop_chat_images(&self, reason: &str) -> Vec<(String, ClientId)> {
        let (ids, questions) = {
            let mut st = self.st();
            st.chat_images.values_mut().for_each(|r| r.moved = true);
            let ids: Vec<String> =
                st.chat_images.iter().filter(|(_, r)| r.relaying()).map(|(id, _)| id.clone()).collect();
            (ids, std::mem::take(&mut st.chat_questions))
        };
        for id in ids {
            self.drop_chat_images(&id, reason);
        }
        let mut unsent = Vec::new();
        let mut undecided = Vec::new();
        for mut question in questions {
            let closings: Vec<Closing> =
                question.relays.iter().map(|(_, relay)| relay.stop()).chain([question.direct]).collect();
            match fate(&closings) {
                Fate::Delivered => {}
                Fate::Undecided => {
                    question.stopped = true;
                    undecided.push(question);
                }
                Fate::Unsent => {
                    self.log(&format!("[KTalk Bridge] Chat question {} not sent: {reason}", question.request_id));
                    unsent.push((question.request_id, question.sender));
                }
            }
        }
        self.st().chat_questions.extend(undecided);
        unsent
    }

    /// A meeting started or ended: what [`Self::stop_chat_images`] stopped, and each
    /// question it kept from every channel no longer waits; its sender, if still
    /// here, is told.
    pub(crate) fn stop_chat_images_of_meeting(&self, reason: &str) {
        for (request_id, sender) in self.stop_chat_images(reason) {
            self.tell_not_sent(request_id, sender, MEETING_MOVED);
        }
    }

    /// The writes of a question straight to the channels that had none of its parts
    /// ended; whether one went.
    pub(crate) fn chat_question_sent_directly(&self, request_id: &str, sent: bool) {
        let mut st = self.st();
        let question =
            st.chat_questions.iter_mut().find(|q| q.request_id == request_id && q.direct == Closing::Sending);
        if let Some(question) = question {
            question.direct = if sent { Closing::Sent } else { Closing::Unsent };
        }
    }

    /// A question no channel got no longer waits, and its sender, if still here, is
    /// told why; one no longer waiting (the Copilot switched off fails them all) is
    /// left.
    fn tell_not_sent(&self, request_id: String, sender: ClientId, why: &'static str) {
        let client = {
            let mut st = self.st();
            if st.pending.shift_remove(&request_id).is_none() {
                return;
            }
            st.clients.all.get(&sender).cloned()
        };
        let Some(client) = client else { return };
        let text = json::dumps(&crate::relay::status_frame(&request_id, "error", why));
        let (log, timeout) = (self.log.clone(), self.config.send_timeout);
        tokio::spawn(async move {
            if !matches!(tokio::time::timeout(timeout, client.sink.send(text)).await, Ok(Ok(()))) {
                log(&format!("[KTalk Bridge] Failed to tell {request_id}'s sender it was not sent"));
            }
        });
    }

    /// The questions with nothing more to wait for let go; the sender of one no
    /// channel took is told.
    fn settle_chat_questions(&self) {
        let settled: Vec<ChatQuestion> = {
            let mut st = self.st();
            let (settled, kept) = std::mem::take(&mut st.chat_questions).into_iter().partition(ChatQuestion::settled);
            st.chat_questions = kept;
            settled
        };
        for question in settled.into_iter().filter(|q| fate(&q.closings()) == Fate::Unsent) {
            let why = if question.stopped { MEETING_MOVED } else { NOT_DELIVERED };
            self.log(&format!("[KTalk Bridge] Chat question {} not sent: write_failed", question.request_id));
            self.tell_not_sent(question.request_id, question.sender, why);
        }
    }

    /// The sender left: its questions' parts go no further.
    pub(crate) fn drop_chat_images_of(&self, sender: ClientId) {
        let ids: Vec<String> =
            self.st().chat_images.iter().filter(|(_, r)| r.sender == sender).map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.forget_chat_images(&id, "sender_gone");
        }
    }

    /// Parts no question took in time (from `periodic`, once a second).
    pub(crate) fn check_chat_image_deadlines(&self) {
        self.settle_chat_questions();
        let now = self.clock.monotonic();
        let idle = CHAT_PARTS_IDLE.as_secs_f64();
        let ids: Vec<String> =
            self.st().chat_images.iter().filter(|(_, r)| now - r.last_part > idle).map(|(id, _)| id.clone()).collect();
        for id in ids {
            self.forget_chat_images(&id, "timeout");
        }
    }
}
