//! When a participant's speech goes to a second decode, and where it is cut.
//!
//! The extension sends a chunk every stride whether the participant speaks or not, so a
//! pause is heard in the samples. A turn longer than a window is cut at the quietest of
//! its chunk boundaries: a word cut in two is misheard on both sides. The cuts stay on
//! chunk boundaries because each live row owns the words that start in its chunk.

use std::collections::VecDeque;

use crate::config::{PCM_CHUNK_DURATION_S, PCM_REFINE_WINDOW_S, SPEAKER_TURN_GAP, VAD_RMS_THRESHOLD};
use crate::refine_stream::{RefineStream, duration_ms};

const STRIDE_MS: f64 = PCM_CHUNK_DURATION_S * 1000.0;
const WINDOW_MS: f64 = PCM_REFINE_WINDOW_S * 1000.0;
const TURN_GAP_MS: f64 = SPEAKER_TURN_GAP * 1000.0;

/// A long turn is not cut before this much of it: a short window has little context.
const LEAST_CUT_MS: f64 = 9000.0;

/// Quiet around a boundary beyond which one boundary is as good as another.
const ENOUGH_QUIET_MS: f64 = 600.0;

/// A chunk not refined yet: its end on the stream's clock and the quiet at its edges.
struct Chunk {
    end_ms: f64,
    head_ms: f64,
    tail_ms: f64,
    /// The silence it ends with, the quiet chunks right before it included.
    quiet_ms: f64,
    quiet: bool,
}

#[derive(Default)]
pub(crate) struct ParticipantRefine {
    pub(crate) stream: RefineStream,
    waiting: VecDeque<Chunk>,
    /// The silence the newest chunk ends with.
    quiet_ms: f64,
    last_chunk_at: f64,
}

impl ParticipantRefine {
    /// Append a chunk's new samples, which came `at` on the monotonic clock. The
    /// returned bounds are on the stream's clock.
    pub(crate) fn append(&mut self, samples: Vec<i16>, sample_rate: u32, at: f64) -> (f64, f64) {
        let step = (sample_rate as usize / 10).max(1);
        let loud: Vec<bool> = samples.chunks(step).map(is_loud).collect();
        let ms = duration_ms(samples.len(), sample_rate);
        let edge = |frames: Option<usize>| frames.map_or(ms, |n| duration_ms(n * step, sample_rate).min(ms));
        let head_ms = edge(loud.iter().position(|&l| l));
        let tail_ms = edge(loud.iter().rev().position(|&l| l));
        let bounds = self.stream.append(samples, sample_rate);
        let quiet = !loud.contains(&true);
        self.quiet_ms = if quiet { self.quiet_ms + ms } else { tail_ms };
        self.waiting.push_back(Chunk { end_ms: bounds.1, head_ms, tail_ms, quiet_ms: self.quiet_ms, quiet });
        self.last_chunk_at = at;
        bounds
    }

    /// The next window at `now`: a turn that ended, the best part of a long one, or with
    /// `rest` whatever is left. Silence alone is passed over.
    pub(crate) fn take(&mut self, now: f64, rest: bool) -> Option<(Vec<i16>, f64)> {
        while let Some(count) = self.due(now, rest) {
            let taken: Vec<Chunk> = self.waiting.drain(..count).collect();
            let end = taken.last()?.end_ms;
            if taken.iter().any(|c| !c.quiet)
                && let Some(window) = self.stream.take_until(end)
            {
                return Some(window);
            }
            self.stream.watermark_ms = end;
        }
        None
    }

    /// How many of the waiting chunks make the next window, none while the turn goes on.
    fn due(&self, now: f64, rest: bool) -> Option<usize> {
        let drained = self.stream.drained_ms?;
        let ready = self.waiting.iter().take_while(|c| c.end_ms <= drained).count();
        let over = ready > 0 && (rest || self.turn_is_over(ready, now));
        (1..=ready).find_map(|count| self.completed_by(count)).or(over.then_some(ready))
    }

    /// The window the first `count` chunks complete: they fill it or end in a pause.
    fn completed_by(&self, count: usize) -> Option<usize> {
        if self.length_ms(count) + STRIDE_MS > WINDOW_MS {
            return Some(self.quietest_cut(count));
        }
        (self.waiting[count - 1].quiet_ms >= TURN_GAP_MS).then_some(count)
    }

    /// Whether nothing follows the `ready` chunks and it has been quiet long enough. A
    /// chunk holds the audio up to its arrival and the next one is due a stride later:
    /// only the wait beyond the stride is silence.
    fn turn_is_over(&self, ready: usize, now: f64) -> bool {
        let overdue_ms = ((now - self.last_chunk_at) * 1000.0 - STRIDE_MS).max(0.0);
        ready == self.waiting.len() && self.quiet_ms + overdue_ms >= TURN_GAP_MS
    }

    /// The cut of a turn whose first `count` chunks fill the window: the latest of the
    /// boundaries with the most quiet around.
    fn quietest_cut(&self, count: usize) -> usize {
        let around = |n: usize| {
            let before = self.waiting[n - 1].tail_ms;
            // What follows the newest chunk is not heard yet.
            let after = self.waiting.get(n).map_or(before, |next| next.head_ms);
            (before + after).min(ENOUGH_QUIET_MS)
        };
        let fitting = (1..=count).take_while(|&n| self.length_ms(n) <= WINDOW_MS).count().max(1);
        (1..=fitting)
            .filter(|&n| self.length_ms(n) >= LEAST_CUT_MS)
            .max_by(|&a, &b| around(a).total_cmp(&around(b)))
            .unwrap_or(fitting)
    }

    fn length_ms(&self, count: usize) -> f64 {
        self.waiting[count - 1].end_ms - self.stream.watermark_ms
    }
}

fn is_loud(frame: &[i16]) -> bool {
    let energy: f64 = frame.iter().map(|&s| (f64::from(s) / 32768.0).powi(2)).sum();
    #[allow(clippy::cast_precision_loss)]
    let mean = energy / frame.len() as f64;
    mean.sqrt() >= VAD_RMS_THRESHOLD
}
