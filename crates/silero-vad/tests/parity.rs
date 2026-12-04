//! The port against onnxruntime on Silero's own model, and the framing it promises.

use std::path::PathBuf;

use silero_vad::SileroVad;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

/// The 3 s clip as float samples, the way the live captures deliver them.
fn clip() -> Vec<f32> {
    let bytes = std::fs::read(fixture("clip.i16")).unwrap();
    bytes.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0).collect()
}

/// onnxruntime's probabilities for the clip (`make_reference.py`).
fn reference() -> Vec<f32> {
    let text = std::fs::read_to_string(fixture("reference.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    #[allow(clippy::cast_possible_truncation)]
    json["probabilities"].as_array().unwrap().iter().map(|p| p.as_f64().unwrap() as f32).collect()
}

#[test]
fn the_reference_clip_when_scored_then_every_frame_matches_onnxruntime_within_1e_4() {
    let vad = SileroVad::load().unwrap();
    let probs = vad.frame_probabilities(&clip());
    let reference = reference();
    assert_eq!(probs.len(), 93);
    assert_eq!(probs.len(), reference.len());
    let worst = probs.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(worst <= 1e-4, "worst difference {worst}");
    // 25 frames at 0.5 or more in onnxruntime: enough for the rule, so a port stuck at "silence" fails here
    assert!(reference.iter().filter(|p| **p >= 0.5).count() >= 3 && reference.iter().any(|p| *p < 0.5));
}

#[test]
fn the_same_clip_scored_twice_then_the_same_probabilities() {
    let vad = SileroVad::load().unwrap();
    let clip = clip();
    assert_eq!(vad.frame_probabilities(&clip), vad.frame_probabilities(&clip));
}

#[test]
fn fewer_samples_than_one_frame_when_scored_then_no_probabilities() {
    assert!(SileroVad::load().unwrap().frame_probabilities(&[0.0; 511]).is_empty());
}

#[test]
fn digital_silence_when_scored_then_every_frame_below_0_1() {
    let probs = SileroVad::load().unwrap().frame_probabilities(&[0.0; 48_000]);
    assert_eq!(probs.len(), 93);
    assert!(probs.iter().all(|p| *p < 0.1), "{probs:?}");
}
