//! A capture's non-overlapping audio timeline and the storage rows awaiting a rewrite.
use std::ops::Range;
use std::path::PathBuf;

use crate::capture::buffer::CAPTURE_OVERLAP_S;
use crate::config::{PCM_REFINE_WINDOW_S, SAMPLE_RATE, VAD_RMS_THRESHOLD};
use crate::live::text::rms_f32;
use crate::refine::{CaptureTrack, RefineSource, RefineTarget, RefineTask};
use crate::refine_stream::{RefineStream, duration_ms};

pub(super) struct CaptureRefine {
    stream: RefineStream,
    meeting: PathBuf,
    epoch: u64,
    rows: Vec<(i64, f64, f64)>,
    /// Earliest sample the next row can claim, even after pending rows have been submitted.
    next_row_start_ms: f64,
}

impl CaptureRefine {
    pub(super) fn new(meeting: PathBuf, epoch: u64) -> Self {
        Self { meeting, epoch, stream: RefineStream::default(), rows: Vec::new(), next_row_start_ms: 0.0 }
    }

    pub(super) fn continues(&self, meeting: &std::path::Path, epoch: u64) -> bool {
        self.meeting == meeting && self.epoch == epoch
    }

    pub(super) fn new_samples<'a>(&self, chunk: &'a [f32]) -> &'a [f32] {
        let overlap =
            if self.stream.audio_ms == 0.0 { 0 } else { (CAPTURE_OVERLAP_S * f64::from(SAMPLE_RATE)) as usize };
        &chunk[overlap.min(chunk.len())..]
    }

    pub(super) fn would_clip_row(&self, samples: usize) -> bool {
        let end = self.stream.audio_ms + duration_ms(samples, SAMPLE_RATE);
        self.rows.first().is_some_and(|&(_, start, _)| end - start > PCM_REFINE_WINDOW_S * 1000.0)
    }

    pub(super) fn row_fits(&self, samples: usize) -> bool {
        let end = self.stream.audio_ms + duration_ms(samples, SAMPLE_RATE);
        samples != 0 && end - self.next_row_start_ms <= PCM_REFINE_WINDOW_S * 1000.0
    }

    /// The chunk's new samples into the timeline, and its row. `heard` says whether
    /// the detector heard speech over a range of the chunk's samples; it is asked only
    /// about a frame quieter than the loudness threshold.
    pub(super) fn append(
        &mut self,
        chunk: &[f32],
        muted: bool,
        heard: &dyn Fn(Range<usize>) -> bool,
        row: Option<i64>,
        refinable: bool,
    ) {
        let start = chunk.len() - self.new_samples(chunk).len();
        if start < chunk.len() {
            self.append_audio(chunk, start, muted, heard);
        }
        let end = self.stream.audio_ms;
        if let Some(id) = row {
            if refinable {
                self.rows.push((id, self.next_row_start_ms, end));
            }
            self.next_row_start_ms = end;
        } else {
            self.next_row_start_ms = self.next_row_start_ms.max(end - CAPTURE_OVERLAP_S * 1000.0);
        }
    }

    /// Each 100 ms frame of `chunk[start..]` counts as speech when it is loud, or when
    /// the detector heard speech in it.
    fn append_audio(&mut self, chunk: &[f32], start: usize, muted: bool, heard: &dyn Fn(Range<usize>) -> bool) {
        let new = &chunk[start..];
        let step = SAMPLE_RATE as usize / 10;
        for (i, frame) in new.chunks(step).enumerate() {
            let ms = duration_ms(frame.len(), SAMPLE_RATE);
            let at = start + i * step;
            if muted || (rms_f32(frame) < VAD_RMS_THRESHOLD && !heard(at..at + frame.len())) {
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
        let (_, end) = self.stream.append(pcm, SAMPLE_RATE);
        self.stream.drained(end);
    }

    pub(super) fn take(&mut self, track: CaptureTrack, generation: i64, now: f64, forced: bool) -> Option<RefineTask> {
        let (pcm_samples, offset_base_ms) = self.stream.take_window(forced)?;
        // The next live chunk reuses these samples. If no row owns them yet, its
        // refine window must still be able to hear them after this turn was flushed.
        self.stream.watermark_ms = self.next_row_start_ms;
        if self.rows.is_empty() {
            return None;
        }
        let segments = std::mem::take(&mut self.rows);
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
