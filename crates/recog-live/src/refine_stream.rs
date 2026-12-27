//! One source's bounded refine window and non-overlapping audio clock.

use std::collections::VecDeque;

use crate::config::{PCM_CHUNK_DURATION_S, PCM_REFINE_MONOLOG_CAP_S, PCM_REFINE_WINDOW_S, SPEAKER_TURN_GAP};

#[derive(Default)]
pub(crate) struct RefineStream {
    ring: VecDeque<(Vec<i16>, f64)>,
    pub(crate) audio_ms: f64,
    pub(crate) drained_ms: Option<f64>,
    pub(crate) watermark_ms: f64,
    pub(crate) silence_ms: f64,
    /// When the last chunk came, on the monotonic clock: for a source heard only
    /// through its chunks.
    pub(crate) last_chunk_at: f64,
    pub(crate) continuous_speech_ms: f64,
    pub(crate) sample_rate: u32,
}

impl RefineStream {
    pub(crate) fn ring_entries(&self) -> Vec<(usize, f64)> {
        self.ring.iter().map(|(samples, end)| (samples.len(), *end)).collect()
    }

    /// Append only new samples. The returned bounds are on this source's clock.
    pub(crate) fn append(&mut self, samples: Vec<i16>, sample_rate: u32) -> (f64, f64) {
        let start = self.audio_ms;
        self.audio_ms += duration_ms(samples.len(), sample_rate);
        self.sample_rate = sample_rate;
        self.ring.push_back((samples, self.audio_ms));
        self.trim_ring();
        (start, self.audio_ms)
    }

    fn trim_ring(&mut self) {
        let capacity_ms = (PCM_REFINE_WINDOW_S + PCM_CHUNK_DURATION_S + 3.0) * 1000.0;
        let capacity = (capacity_ms * f64::from(self.sample_rate) / 1000.0) as usize;
        let mut total: usize = self.ring.iter().map(|(samples, _)| samples.len()).sum();
        while total > capacity && self.ring.len() > 1 {
            total -= self.ring.pop_front().expect("more than one entry").0.len();
        }
    }

    pub(crate) fn drained(&mut self, end: f64) {
        if end > self.drained_ms.unwrap_or_default() {
            self.drained_ms = Some(end);
        }
    }

    pub(crate) fn speech(&mut self, ms: f64) {
        self.silence_ms = 0.0;
        self.continuous_speech_ms += ms;
    }

    /// The silence at `now` of a source heard only through its chunks. A chunk holds the
    /// audio up to its arrival and the next one is due a stride later, so only the wait
    /// beyond the stride is silence: a chunk some milliseconds late must not cut a turn
    /// as a pause.
    pub(crate) fn wait_for_chunk(&mut self, now: f64) {
        self.silence_ms = 0.0;
        self.silence((now - self.last_chunk_at - PCM_CHUNK_DURATION_S).max(0.0) * 1000.0);
    }

    pub(crate) fn silence(&mut self, ms: f64) {
        self.silence_ms += ms;
        if self.silence_ms >= SPEAKER_TURN_GAP * 1000.0 {
            self.continuous_speech_ms = 0.0;
        }
    }

    /// Take the drained part once, on a pause, a long turn, or a forced boundary.
    pub(crate) fn take_window(&mut self, forced: bool) -> Option<(Vec<i16>, f64)> {
        let monolog = self.continuous_speech_ms >= PCM_REFINE_MONOLOG_CAP_S * 1000.0;
        if !(forced || monolog || self.silence_ms >= SPEAKER_TURN_GAP * 1000.0) {
            return None;
        }
        let end = self.drained_ms?;
        let window_ms = (end - self.watermark_ms).min(PCM_REFINE_WINDOW_S * 1000.0);
        let target = (window_ms * f64::from(self.sample_rate) / 1000.0).round_ties_even() as usize;
        if target == 0 {
            return None;
        }
        let pcm = pull_window(&self.ring, end, self.watermark_ms, target)?;
        let offset = (end - duration_ms(pcm.len(), self.sample_rate)).max(0.0);
        self.watermark_ms = end;
        if monolog {
            self.continuous_speech_ms = 0.0;
        }
        Some((pcm, offset))
    }
}

pub(crate) fn duration_ms(n: usize, sample_rate: u32) -> f64 {
    n as f64 / f64::from(sample_rate) * 1000.0
}

/// The ring's newest drained audio after the watermark, up to `target_samples` (its
/// oldest samples cut); None when there is none.
fn pull_window(
    ring: &VecDeque<(Vec<i16>, f64)>,
    drained_ms: f64,
    watermark: f64,
    target_samples: usize,
) -> Option<Vec<i16>> {
    let mut pulled: Vec<&[i16]> = Vec::new();
    let mut total = 0;
    for (samples, entry_end_ms) in ring.iter().rev() {
        // Audio not yet drained to live has no live segment to refine.
        if *entry_end_ms > drained_ms {
            continue;
        }
        // Older entries were covered by a previous refine.
        if *entry_end_ms <= watermark {
            break;
        }
        pulled.push(samples);
        total += samples.len();
        if total >= target_samples {
            break;
        }
    }
    if pulled.is_empty() {
        return None;
    }
    let mut pcm: Vec<i16> = pulled.iter().rev().flat_map(|s| s.iter().copied()).collect();
    if pcm.len() > target_samples {
        pcm.drain(..pcm.len() - target_samples);
    }
    Some(pcm)
}
