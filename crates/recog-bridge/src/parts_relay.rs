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

use recog_core::image_parts::{MAX_REQUEST_BYTES, PART_BYTES};
use tokio::sync::Notify;

use crate::bridge::Bridge;
use crate::client::Client;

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

    /// Ends the relay without another frame.
    pub(crate) fn stop(&self) {
        let mut q = self.shared.queue();
        q.frames.clear();
        q.bytes = 0;
        q.closed = true;
        drop(q);
        self.shared.wake.notify_one();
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
                if !matches!(bridge.send_bounded(&recipient, &frame).await, Ok(true)) {
                    let mut q = shared.queue();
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
