//! A capture's non-overlapping audio timeline and the storage rows awaiting a rewrite.
use std::path::PathBuf;

use crate::capture::buffer::CAPTURE_OVERLAP_S;
use crate::config::{PCM_REFINE_MONOLOG_CAP_S, SAMPLE_RATE, VAD_RMS_THRESHOLD};
use crate::live::text::rms_f32;
use crate::refine::{CaptureTrack, RefineSource, RefineTarget, RefineTask};
use crate::refine_stream::{RefineStream, duration_ms};

pub(super) struct CaptureRefine {
    stream: RefineStream,
    meeting: PathBuf,
    epoch: u64,
    rows: Vec<(i64, f64, f64)>,
}

impl CaptureRefine {
    pub(super) fn new(meeting: PathBuf, epoch: u64) -> Self {
        Self { meeting, epoch, stream: RefineStream::default(), rows: Vec::new() }
    }

    pub(super) fn continues(&self, meeting: &std::path::Path, epoch: u64) -> bool {
        self.meeting == meeting && self.epoch == epoch
    }

    pub(super) fn append(&mut self, chunk: &[f32], muted: bool, row: Option<i64>) {
        let overlap =
            if self.stream.audio_ms == 0.0 { 0 } else { (CAPTURE_OVERLAP_S * f64::from(SAMPLE_RATE)) as usize };
        let new = &chunk[overlap.min(chunk.len())..];
        for frame in new.chunks(SAMPLE_RATE as usize / 10) {
            let ms = duration_ms(frame.len(), SAMPLE_RATE);
            if muted || rms_f32(frame) < VAD_RMS_THRESHOLD {
                self.stream.silence(ms);
            } else {
                self.stream.speech(ms);
            }
        }
        let pcm = if muted {
            vec![0; new.len()]
        } else {
            new.iter().map(|s| (s.clamp(-1.0, 1.0) * 32768.0) as i16).collect()
        };
        let (start, end) = self.stream.append(pcm, SAMPLE_RATE);
        self.stream.drained(end);
        if let Some(id) = row {
            self.rows.push((id, start, end));
        }
    }

    pub(super) fn take(&mut self, track: CaptureTrack, generation: i64, now: f64, forced: bool) -> Option<RefineTask> {
        // Brief gaps inside a turn still occupy the window: keep its first row in
        // the ring even when 15 seconds of voiced frames span more than 20 seconds.
        let long_turn = self
            .rows
            .first()
            .is_some_and(|&(_, start, _)| self.stream.audio_ms - start >= PCM_REFINE_MONOLOG_CAP_S * 1000.0);
        let (pcm_samples, offset_base_ms) = self.stream.take_window(forced || long_turn)?;
        let segments = std::mem::take(&mut self.rows)
            .into_iter()
            .filter(|&(_, start, _)| start >= offset_base_ms - 1e-6)
            .collect::<Vec<_>>();
        if segments.is_empty() {
            return None;
        }
        Some(RefineTask {
            source: RefineSource::Capture(track),
            pcm_samples,
            offset_base_ms,
            meeting_generation: generation,
            submitted_at: now,
            target: Some(RefineTarget { meeting_path: self.meeting.clone(), segments }),
        })
    }
}
