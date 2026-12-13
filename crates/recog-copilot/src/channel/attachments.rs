//! The images pasted into the Copilot chat, kept in memory by request id until the
//! Copilot fetches them with `get_chat_images`.
//!
//! The bridge relays a question's `copilot_chat_image_part` frames ahead of its
//! `copilot_user_message`. The parts go only here, never into an event, the long-poll
//! queue or the log: the log gets the sizes of what was dropped and why. Parts are
//! taken only while the bridge has said the Copilot is on. The question takes its
//! images: they are put together and checked then, at most as many as it names, and
//! its `image_count` becomes the number that arrived (`images_missing` the number that
//! did not).
//!
//! Parts wait for their question 2 minutes, images stay 10 minutes after it; the
//! reply to the question, a meeting's start or end, the Copilot being switched off and
//! a lost bridge link remove them. After a lost link the parts wait for the next
//! bridge to say again that the Copilot is on. A full store makes room by dropping its
//! oldest request.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use recog_core::image_parts::{Image, ImageAssembler, MAX_IMAGES};
use recog_core::protocol;
use recog_core::pyjson::{Map, Value};
use tokio::time::Instant;

use super::log;

/// How long parts wait for their question.
pub const PENDING_TTL: Duration = Duration::from_secs(120);
/// How long a question's images stay after it.
pub const READY_TTL: Duration = Duration::from_secs(600);
/// Requests kept at once: with the limit of a request, at most about 64 MiB.
pub const CAPACITY: usize = 4;

/// One image as the Copilot gets it.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatImage {
    pub index: usize,
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
    /// The image, base64: encoded once, when its question came.
    pub data: String,
}

impl std::fmt::Debug for ChatImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatImage")
            .field("index", &self.index)
            .field("mime_type", &self.mime_type)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("data_len", &self.data.len())
            .finish()
    }
}

impl ChatImage {
    fn of(image: &Image) -> Self {
        ChatImage {
            index: image.index,
            mime_type: image.format.mime_type(),
            width: image.width,
            height: image.height,
            data: base64::engine::general_purpose::STANDARD.encode(&image.bytes),
        }
    }
}

enum State {
    /// Parts waiting for their question.
    Pending(ImageAssembler),
    /// A request whose parts failed: its later parts are ignored until its question.
    Dropped,
    /// The question came: its images.
    Ready(Arc<Vec<ChatImage>>),
}

struct Entry {
    request_id: String,
    since: Instant,
    state: State,
}

impl Entry {
    fn expired(&self, now: Instant) -> bool {
        let ttl = if matches!(self.state, State::Ready(_)) { READY_TTL } else { PENDING_TTL };
        now.duration_since(self.since) > ttl
    }
}

/// The fields of one part, checked for their types.
struct Part<'a> {
    index: usize,
    seq: usize,
    last: bool,
    data: &'a str,
}

impl<'a> Part<'a> {
    fn read(frame: &'a Map) -> Option<Self> {
        let count = |key| match frame.get(key) {
            Some(Value::Int(n)) => usize::try_from(*n).ok(),
            _ => None,
        };
        let last = match frame.get("last") {
            Some(Value::Bool(last)) => *last,
            _ => return None,
        };
        Some(Part { index: count("index")?, seq: count("seq")?, last, data: frame.get("data")?.as_str()? })
    }
}

/// The store; every method first forgets what has expired.
#[derive(Default)]
pub struct Attachments {
    entries: Mutex<VecDeque<Entry>>,
    /// The bridge of this link said the Copilot is on.
    copilot_on: AtomicBool,
}

impl Attachments {
    fn entries(&self) -> MutexGuard<'_, VecDeque<Entry>> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        entries.retain(|e| !e.expired(now));
        entries
    }

    /// The requests kept, oldest first.
    pub fn request_ids(&self) -> Vec<String> {
        self.entries().iter().map(|e| e.request_id.clone()).collect()
    }

    /// One `copilot_chat_image_part` frame.
    pub fn push_part(&self, frame: &Map) {
        let Some(request_id) = frame.get("request_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            return;
        };
        if !self.copilot_on.load(Ordering::SeqCst) {
            return;
        }
        let dropped = {
            let mut entries = self.entries();
            let evicted = make_room(&mut entries, request_id);
            let entry = entry_for(&mut entries, request_id);
            evicted.into_iter().map(|id| (id, "evicted".to_owned())).chain(push_into(entry, frame)).collect::<Vec<_>>()
        };
        for (id, reason) in dropped {
            log::line(&format!("{} chat images {id} dropped: {reason}", log::PREFIX));
        }
    }

    /// What the store does on a bridge event before it is queued: a question takes its
    /// images, a meeting's start or end and the Copilot being switched off remove them
    /// all.
    pub fn on_event(&self, event: &mut Map) {
        match event.get("type").and_then(Value::as_str) {
            Some(protocol::COPILOT_USER_MESSAGE) => self.take_question(event),
            Some(protocol::MEETING_STARTED | protocol::MEETING_ENDED) => self.clear(),
            Some(protocol::COPILOT_POLICY_UPDATED) => {
                let Some(enabled) = event.get("copilot_enabled").map(Value::truthy) else { return };
                self.copilot_on.store(enabled, Ordering::SeqCst);
                if !enabled {
                    self.clear();
                }
            }
            _ => {}
        }
    }

    /// The question's images put together; its `image_count` becomes the number that
    /// arrived, and `images_missing` the number it named beyond that.
    fn take_question(&self, event: &mut Map) {
        let request_id = event.get("request_id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let declared = match event.get("image_count") {
            Some(Value::Int(n)) if (1..=MAX_IMAGES as i128).contains(n) => usize::try_from(*n).unwrap_or(0),
            _ => 0,
        };
        let (arrived, failure) = self.finish(&request_id, declared);
        if let Some(reason) = failure {
            log::line(&format!("{} chat images {request_id} dropped: {reason}", log::PREFIX));
        }
        if arrived > 0 {
            event.insert("image_count", Value::Int(arrived as i128));
        } else {
            event.remove("image_count");
        }
        if declared > arrived {
            event.insert("images_missing", Value::Int((declared - arrived) as i128));
        }
    }

    /// The request's parts as images, at most `declared` of them: how many, and why
    /// they failed. A request whose parts failed earlier goes without a word: its
    /// failure was logged then. A question naming no images takes none.
    fn finish(&self, request_id: &str, declared: usize) -> (usize, Option<String>) {
        let mut entries = self.entries();
        let Some(at) = entries.iter().position(|e| e.request_id == request_id) else { return (0, None) };
        if declared == 0 {
            entries.remove(at);
            return (0, None);
        }
        match std::mem::replace(&mut entries[at].state, State::Dropped) {
            State::Pending(assembler) => {
                let bytes = assembler.total_bytes();
                match assembler.finish() {
                    Ok(images) => {
                        let images: Vec<ChatImage> = images.iter().take(declared).map(ChatImage::of).collect();
                        let count = images.len();
                        entries[at] = Entry {
                            request_id: request_id.to_owned(),
                            since: Instant::now(),
                            state: State::Ready(Arc::new(images)),
                        };
                        (count, None)
                    }
                    Err(reason) => {
                        entries.remove(at);
                        (0, Some(format!("{reason} ({bytes} bytes)")))
                    }
                }
            }
            // The same question again: it keeps what the first one took.
            State::Ready(images) => {
                let count = images.len().min(declared);
                entries[at].state = State::Ready(images);
                (count, None)
            }
            State::Dropped => {
                entries.remove(at);
                (0, None)
            }
        }
    }

    /// The question's images, while kept.
    pub fn images(&self, request_id: &str) -> Option<Arc<Vec<ChatImage>>> {
        self.entries().iter().find(|e| e.request_id == request_id).and_then(|e| match &e.state {
            State::Ready(images) => Some(images.clone()),
            _ => None,
        })
    }

    /// The question was answered: its images go.
    pub fn remove(&self, request_id: &str) {
        self.entries().retain(|e| e.request_id != request_id);
    }

    pub(super) fn reset_dialog(&self, keep: Option<&str>) {
        self.entries().retain(|entry| Some(entry.request_id.as_str()) == keep);
    }

    pub fn clear(&self) {
        self.entries().clear();
    }

    /// The bridge link is lost: parts still waiting can no longer get their question,
    /// and the next bridge may be another one, which says again whether the Copilot is
    /// on.
    pub fn link_lost(&self) {
        self.copilot_on.store(false, Ordering::SeqCst);
        self.clear();
    }
}

/// Room for a new request: the oldest one goes when the store is full.
fn make_room(entries: &mut VecDeque<Entry>, request_id: &str) -> Option<String> {
    if entries.len() < CAPACITY || entries.iter().any(|e| e.request_id == request_id) {
        return None;
    }
    entries.pop_front().map(|e| e.request_id)
}

/// The request's entry, started on its first part.
fn entry_for<'a>(entries: &'a mut VecDeque<Entry>, request_id: &str) -> &'a mut Entry {
    let at = entries.iter().position(|e| e.request_id == request_id).unwrap_or_else(|| {
        let state = State::Pending(ImageAssembler::new());
        entries.push_back(Entry { request_id: request_id.to_owned(), since: Instant::now(), state });
        entries.len() - 1
    });
    &mut entries[at]
}

/// The part added to its request; the request and the reason when it fails.
fn push_into(entry: &mut Entry, frame: &Map) -> Option<(String, String)> {
    let State::Pending(assembler) = &mut entry.state else { return None };
    let pushed = match Part::read(frame) {
        Some(part) => assembler.push(part.index, part.seq, part.last, part.data),
        None => Err("bad_part".to_owned()),
    };
    let reason = pushed.err()?;
    let reason = format!("{reason} ({} bytes before it)", assembler.total_bytes());
    entry.state = State::Dropped;
    Some((entry.request_id.clone(), reason))
}
