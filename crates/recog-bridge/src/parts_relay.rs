//! The frames of one request that carries images, sent to one recipient in order by
//! a task of their own (docs/plans/2026-12-04-screen-share-snapshot.md, «Общая часть»).
//!
//! The bridge is single-threaded and handles one client's frames one after another:
//! a recipient that reads slowly must not hold up the sender's next frames (the call
//! owner's audio among them). So the handler only queues, and the task sends through
//! [`Bridge::send_bounded`]. The queue is bounded by the text of a whole request; one
//! rule for both kinds of parts (a screen share snapshot, images pasted into the
//! Copilot chat): a queue that would go past it, or a recipient whose send failed,
//! ends the relay of this request to this recipient.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use recog_core::image_parts::{MAX_IMAGES, MAX_REQUEST_BYTES, PART_BYTES};
use recog_core::pyjson::{Map, Value};
use tokio::sync::Notify;

use crate::bridge::Bridge;
use crate::client::Client;
use crate::json::dumps;
use crate::obj;

/// The base64 text of one part.
const PART_TEXT: usize = PART_BYTES.div_ceil(3) * 4;

/// A part's fields, checked: what is relayed is rebuilt from these, never the
/// sender's text.
pub(crate) struct Part<'a> {
    index: i128,
    seq: i128,
    last: bool,
    data: &'a str,
}

impl<'a> Part<'a> {
    pub(crate) fn read(data: &'a Map) -> Option<Self> {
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

    /// The part's image, its number within it, and whether it ends the image.
    pub(crate) fn place(&self) -> (i128, i128, bool) {
        (self.index, self.seq, self.last)
    }

    /// Bytes the part carries, decoded: the padding of the last quad carries none, or
    /// images that fill the request exactly would count past its limit.
    pub(crate) fn bytes(&self) -> usize {
        let padding = self.data.bytes().rev().take_while(|&b| b == b'=').count().min(2);
        (self.data.len() / 4 * 3).saturating_sub(padding)
    }

    pub(crate) fn frame(&self, kind: &str, request_id: &str) -> String {
        dumps(&obj! {
            "type" => kind,
            "request_id" => request_id,
            "index" => Value::Int(self.index),
            "seq" => Value::Int(self.seq),
            "last" => self.last,
            "data" => self.data,
        })
    }
}

/// The text of a whole request in base64, with room for the fields around every part
/// and for a closing frame.
pub(crate) const QUEUE_BYTES: usize =
    MAX_REQUEST_BYTES.div_ceil(3) * 4 + (MAX_REQUEST_BYTES / PART_BYTES + 8) * 1024 + 64 * 1024;

#[derive(Default)]
struct Queue {
    frames: VecDeque<String>,
    bytes: usize,
    /// No frame comes after the queued ones.
    closed: bool,
    /// The recipient's send failed: nothing more goes to it.
    dead: bool,
    closing: Closing,
}

/// How far the closing frame of a relay got.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Closing {
    /// Not handed to the recipient: still queued, never queued, or its send failed.
    #[default]
    Unsent,
    /// Being written to the recipient's socket: it can no longer be held back, and
    /// may still fail.
    Sending,
    /// Written.
    Sent,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Notify,
}

impl Shared {
    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One request's frames on their way to one recipient.
#[derive(Clone)]
pub(crate) struct PartsRelay {
    shared: Arc<Shared>,
}

impl PartsRelay {
    /// Starts the task that sends to `recipient`.
    pub(crate) fn start(bridge: Arc<Bridge>, recipient: Arc<Client>) -> Self {
        let shared = Arc::new(Shared::default());
        tokio::spawn(run(bridge, recipient, shared.clone()));
        Self { shared }
    }

    /// Queues a frame. False, with nothing queued, when the recipient is gone, the
    /// relay closed, or the frame would take the queue past [`QUEUE_BYTES`].
    pub(crate) fn push(&self, frame: String) -> bool {
        let mut q = self.shared.queue();
        if q.dead || q.closed || q.bytes + frame.len() > QUEUE_BYTES {
            return false;
        }
        q.bytes += frame.len();
        q.frames.push_back(frame);
        drop(q);
        self.shared.wake.notify_one();
        true
    }

    /// Queues `frame` after what is queued as the last one.
    pub(crate) fn close_with(&self, frame: String) {
        self.end(frame, false);
    }

    /// Drops what is queued and sends `frame` alone as the last one.
    pub(crate) fn abort_with(&self, frame: String) {
        self.end(frame, true);
    }

    /// Ends the relay without another frame; how far its closing frame got by then
    /// (one being written cannot be called back).
    pub(crate) fn stop(&self) -> Closing {
        let mut q = self.shared.queue();
        q.frames.clear();
        q.bytes = 0;
        q.closed = true;
        let closing = q.closing;
        drop(q);
        self.shared.wake.notify_one();
        closing
    }

    /// How far its closing frame got.
    pub(crate) fn closing(&self) -> Closing {
        self.shared.queue().closing
    }

    /// Nothing more to send: the last frame is on its way, or the recipient is gone.
    pub(crate) fn done(&self) -> bool {
        let q = self.shared.queue();
        q.dead || (q.closed && q.frames.is_empty())
    }

    fn end(&self, frame: String, clear: bool) {
        let mut q = self.shared.queue();
        if q.closed {
            return;
        }
        if clear {
            q.frames.clear();
            q.bytes = 0;
        }
        q.bytes += frame.len();
        q.frames.push_back(frame);
        q.closed = true;
        drop(q);
        self.shared.wake.notify_one();
    }
}

enum Next {
    Send(String),
    Wait,
    Done,
}

fn next(shared: &Shared) -> Next {
    let mut q = shared.queue();
    match q.frames.pop_front() {
        Some(frame) => {
            q.bytes -= frame.len();
            if q.closed && q.frames.is_empty() {
                q.closing = Closing::Sending;
            }
            Next::Send(frame)
        }
        None if q.closed || q.dead => Next::Done,
        None => Next::Wait,
    }
}

async fn run(bridge: Arc<Bridge>, recipient: Arc<Client>, shared: Arc<Shared>) {
    loop {
        match next(&shared) {
            Next::Send(frame) => {
                let sent = matches!(bridge.send_bounded(&recipient, &frame).await, Ok(true));
                let mut q = shared.queue();
                if q.closing == Closing::Sending {
                    q.closing = if sent { Closing::Sent } else { Closing::Unsent };
                }
                if !sent {
                    q.dead = true;
                    q.frames.clear();
                    q.bytes = 0;
                    return;
                }
            }
            Next::Wait => shared.wake.notified().await,
            Next::Done => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use recog_core::pyjson;

    use super::*;

    fn bytes_of(data: &str) -> usize {
        let frame = pyjson::loads(&format!(r#"{{"index": 0, "seq": 0, "last": true, "data": "{data}"}}"#)).unwrap();
        Part::read(frame.as_object().unwrap()).unwrap().bytes()
    }

    #[test]
    fn given_parts_with_and_without_padding_when_counted_then_their_decoded_length() {
        assert_eq!(bytes_of("YQ=="), 1);
        assert_eq!(bytes_of("YWI="), 2);
        assert_eq!(bytes_of("YWJj"), 3);
        assert_eq!(bytes_of(""), 0);
    }
}
