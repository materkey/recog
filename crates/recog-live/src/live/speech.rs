//! Whether a captured chunk holds speech: Silero VAD's frames and the rule the live
//! gate applies to them (docs/plans/2026-12-04-silero-vad-design.md).

use std::ops::Range;
use std::sync::Arc;

use silero_vad::{FRAME_SAMPLES, SileroVad};

use crate::live::parts::SpeechDetector;

/// A frame is speech from this probability on.
pub const SPEECH_PROBABILITY: f32 = 0.5;

/// A chunk is speech with this many speech frames, anywhere in it. Measured on the
/// recorded calls of 3–4 Dec 2026: every chunk of three or more words passes, 9.7% of
/// the noise GigaAM v4 hears as «Да.» does.
pub const MIN_SPEECH_FRAMES: usize = 3;

/// Which frames of a chunk are speech, and so whether the chunk is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechMap {
    frame_samples: usize,
    frames: Vec<bool>,
}

impl SpeechMap {
    /// Frames of `frame_samples` from the chunk's first sample, one flag each.
    #[must_use]
    pub fn new(frame_samples: usize, frames: Vec<bool>) -> Self {
        Self { frame_samples, frames }
    }

    /// Silero's probabilities of a chunk's frames.
    #[must_use]
    pub fn from_probabilities(probabilities: &[f32]) -> Self {
        Self::new(FRAME_SAMPLES, probabilities.iter().map(|p| *p >= SPEECH_PROBABILITY).collect())
    }

    /// The chunk holds speech.
    #[must_use]
    pub fn is_speech(&self) -> bool {
        self.frames.iter().filter(|speech| **speech).count() >= MIN_SPEECH_FRAMES
    }

    /// A chunk with speech, and speech in a frame overlapping these chunk samples.
    #[must_use]
    pub fn heard_in(&self, samples: Range<usize>) -> bool {
        let first = samples.start / self.frame_samples;
        let end = samples.end.div_ceil(self.frame_samples).min(self.frames.len());
        self.is_speech() && self.frames.get(first..end).is_some_and(|frames| frames.contains(&true))
    }
}

/// The live gate's detector: Silero VAD with the embedded weights.
pub struct SileroSpeech {
    vad: SileroVad,
}

impl SileroSpeech {
    /// # Errors
    /// The embedded weights cannot be read (a broken build).
    pub fn load() -> Result<Arc<Self>, String> {
        let vad = SileroVad::load().map_err(|e| format!("Silero VAD: {e}"))?;
        Ok(Arc::new(Self { vad }))
    }
}

impl SpeechDetector for SileroSpeech {
    fn speech(&self, chunk: &[f32]) -> SpeechMap {
        SpeechMap::from_probabilities(&self.vad.frame_probabilities(chunk))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 3 s reference clip of the silero-vad crate, speech and pauses alternating.
    fn clip() -> Vec<f32> {
        let bytes = include_bytes!("../../../silero-vad/tests/fixtures/clip.i16");
        bytes.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect()
    }

    #[test]
    fn probabilities_of_each_shape_when_judged_then_three_frames_at_0_5_make_speech() {
        let speech = |p: &[f32]| SpeechMap::from_probabilities(p).is_speech();
        assert!(!speech(&[]));
        assert!(!speech(&[0.49; 93]));
        assert!(!speech(&[0.9, 0.9, 0.1]));
        assert!(speech(&[0.5, 0.5, 0.5]));
        assert!(speech(&[0.9, 0.0, 0.0, 0.9, 0.0, 0.9])); // counted, not consecutive
    }

    #[test]
    fn a_speech_map_when_asked_about_sample_ranges_then_only_ranges_over_its_speech_frames_are_heard() {
        let map = SpeechMap::new(512, vec![false, true, true, true, false]);
        assert!(map.heard_in(500..520) && map.heard_in(512..513) && map.heard_in(2047..2048));
        assert!(!map.heard_in(0..512) && !map.heard_in(2048..2600) && !map.heard_in(9000..9100));
        assert!(!SpeechMap::new(512, vec![true, true, false]).heard_in(0..100)); // not speech: nothing heard
    }

    #[test]
    fn digital_silence_when_asked_then_silero_speech_says_no() {
        assert!(!SileroSpeech::load().unwrap().speech(&[0.0; 48_000]).is_speech());
    }

    #[test]
    fn the_silero_reference_clip_when_asked_then_silero_speech_says_yes() {
        assert!(SileroSpeech::load().unwrap().speech(&clip()).is_speech());
    }
}
