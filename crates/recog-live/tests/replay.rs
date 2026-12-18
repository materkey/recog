//! The golden replay (`recog replay`): its ASR answering from the recording, and the
//! frozen KTalk call of tests/fixtures/golden_ktalk_pcm replayed into the live process
//! in this process, as tests/test_e2e_live_process.py replays it into the binary.
//!
//! The frozen session lasts 22.5 s and is replayed in real time.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use recog_core::install_config::InstallConfig;
use recog_core::pyjson::{self, Map, Value};
use recog_live::asr::{AsrError, Transcription, Word};
use recog_live::clock::{ManualClock, SystemClock};
use recog_live::config::VAD_RMS_THRESHOLD;
use recog_live::golden::{Audio, Event, audio_key};
use recog_live::live::replay::{ReplayAsr, ReplaySettings, replay};
use recog_live::live::speech::SpeechMap;
use recog_live::live::text::rms_f32;
use recog_live::live::{LiveAsr, SpeechDetector};
use recog_live::log::Logger;

/// The frozen sessions' signals are synthetic, not speech: they keep the loudness
/// gate they were recorded with, one speech frame wherever 512 samples reach RMS 0.005.
struct Loud;

impl SpeechDetector for Loud {
    fn speech(&self, chunk: &[f32]) -> SpeechMap {
        let loud = rms_f32(chunk) >= VAD_RMS_THRESHOLD;
        SpeechMap::new(
            512,
            chunk.as_chunks::<512>().0.iter().map(|frame| loud && rms_f32(frame) >= VAD_RMS_THRESHOLD).collect(),
        )
    }
}

fn event(json: &str) -> Event {
    let Value::Object(fields) = pyjson::loads(json).unwrap() else { panic!("{json}") };
    Event { fields, audio: None }
}

fn asr_event(call: &str, inputs: &[String], output: &str) -> Event {
    let inputs = inputs.iter().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(", ");
    event(&format!(r#"{{"kind": "asr", "call": "{call}", "inputs": [{inputs}], "output": {output}}}"#))
}

const CHUNK: [f32; 4] = [0.1, -0.1, 0.2, -0.2];
const FIRST: [i16; 3] = [1, 2, 3];
const SECOND: [i16; 3] = [4, 5, 6];
const REFINED: [i16; 3] = [7, 8, 9];

fn recorded_asr() -> ReplayAsr {
    let chunk = audio_key(Audio::F32(&CHUNK));
    let first = audio_key(Audio::I16(&FIRST));
    let second = audio_key(Audio::I16(&SECOND));
    let refined = audio_key(Audio::I16(&REFINED));
    ReplayAsr::from_events(&[
        event(r#"{"kind": "frame", "client": 1, "data": {}}"#),
        asr_event("transcribe_chunk", std::slice::from_ref(&chunk), r#""привет""#),
        asr_event("transcribe_batch", &[first, second], r#"["раз", "два"]"#),
        asr_event(
            "transcribe_with_timestamps",
            &[refined],
            r#"{"text": "Раз Два", "words": [["Раз", 0, 400], ["Два", 400.9, 800], ["лишнее", 1], 7]}"#,
        ),
    ])
}

#[test]
fn recorded_answers_when_asked_for_the_same_audio_then_the_recorded_answers_and_no_misses() {
    // given
    let asr = recorded_asr();
    // when
    let chunk = asr.transcribe_chunk(&CHUNK).unwrap();
    let batch = asr.transcribe_batch(&[&FIRST, &SECOND]).unwrap();
    let timed = asr.transcribe_with_timestamps(&REFINED, None).unwrap();
    // then: a float ms is truncated as int(), a word that is not [text, start, end] is left out
    assert_eq!(chunk.as_deref(), Some("привет"));
    assert_eq!(batch, ["раз", "два"]);
    assert_eq!(
        timed,
        Transcription {
            text: "Раз Два".into(),
            words: vec![
                Word { text: "Раз".into(), start: 0, end: 400 },
                Word { text: "Два".into(), start: 400, end: 800 },
            ],
        }
    );
    assert!(asr.misses().is_empty());
}

#[test]
fn audio_the_recording_never_saw_when_asked_then_empty_answers_and_each_call_counted_as_a_miss() {
    // given
    let asr = recorded_asr();
    let other = [9_i16; 3];
    // when
    let chunk = asr.transcribe_chunk(&[0.5; 4]).unwrap();
    let batch = asr.transcribe_batch(&[&other, &FIRST]).unwrap();
    let timed = asr.transcribe_with_timestamps(&other, None).unwrap();
    // then
    assert_eq!(chunk, None);
    assert_eq!(batch, ["", "раз"]);
    assert_eq!(timed, Transcription::default());
    assert_eq!(asr.misses(), ["transcribe_chunk", "transcribe_batch", "transcribe_with_timestamps"]);
}

#[test]
fn a_refine_told_to_abort_when_asked_then_aborted_before_any_lookup() {
    // given
    let asr = recorded_asr();
    // when
    let result = asr.transcribe_with_timestamps(&[9; 3], Some(&|| true));
    // then
    assert_eq!(result, Err(AsrError::Aborted));
    assert!(asr.misses().is_empty());
}

#[test]
fn a_refine_answer_without_words_or_of_another_shape_when_asked_then_its_text_or_nothing() {
    // given
    let first = audio_key(Audio::I16(&FIRST));
    let second = audio_key(Audio::I16(&SECOND));
    let asr = ReplayAsr::from_events(&[
        asr_event("transcribe_with_timestamps", std::slice::from_ref(&first), r#"{"text": "только текст"}"#),
        asr_event("transcribe_with_timestamps", std::slice::from_ref(&second), r#""не словарь""#),
        event(r#"{"kind": "asr", "call": "transcribe_chunk", "output": "без входа"}"#),
    ]);
    // when
    let words_missing = asr.transcribe_with_timestamps(&FIRST, None).unwrap();
    let not_a_map = asr.transcribe_with_timestamps(&SECOND, None).unwrap();
    // then
    assert_eq!(words_missing, Transcription { text: "только текст".into(), words: Vec::new() });
    assert_eq!(not_a_map, Transcription::default());
    assert!(asr.misses().is_empty());
}

fn frozen_session(into: &Path) -> PathBuf {
    let frozen = common::repo_root().join("tests/fixtures/golden_ktalk_pcm");
    let session = into.join("session");
    std::fs::create_dir_all(&session).unwrap();
    for name in ["events.jsonl", "audio.bin"] {
        let output =
            std::process::Command::new("gzip").arg("-dc").arg(frozen.join(format!("{name}.gz"))).output().unwrap();
        assert!(output.status.success(), "gzip -dc {name}.gz failed");
        std::fs::write(session.join(name), output.stdout).unwrap();
    }
    session
}

fn rows(data: &Path) -> Vec<Map> {
    let mut rows = Vec::new();
    for entry in std::fs::read_dir(data.join("meetings")).unwrap() {
        let transcript = entry.unwrap().path().join("transcript.jsonl");
        let Ok(text) = std::fs::read_to_string(transcript) else { continue };
        for line in text.lines() {
            if let Value::Object(row) = pyjson::loads(line).unwrap() {
                rows.push(row);
            }
        }
    }
    rows
}

fn str_of<'a>(row: &'a Map, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

struct Utc;

impl recog_core::time::Clock for Utc {
    fn now_micros(&self) -> i64 {
        0
    }
    fn utc_offset(&self, _utc_micros: i64) -> i64 {
        0
    }
}

#[test]
fn the_frozen_ktalk_call_when_replayed_then_every_asr_call_answered_and_both_remote_speakers_refined() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let session = frozen_session(dir.path());
    let out = dir.path().join("out");
    let saved = dir.path().join("saved");
    recog_core::user_profile::UserProfileStore::new(&saved).write("Вера", &[]).unwrap();
    let (log, _stderr) = Logger::capture(ManualClock::new(0.0).shared());
    let stdout = Arc::new(Mutex::new(String::new()));
    let sink = stdout.clone();
    // an installation that records its own sessions
    let mut config = InstallConfig::default();
    config.live.golden_record = true;
    let settings = ReplaySettings {
        config,
        legacy_mic_name: "Me".into(),
        profile: Some(saved.join("user-profile.json")),
        tail_s: 3.0,
        clock: SystemClock::shared(),
        zone: Arc::new(Utc),
        log,
        out: Arc::new(move |text: &str| sink.lock().unwrap().push_str(text)),
        policy: None,
        speech: Arc::new(Loud),
    };
    // when
    let summary = replay(&session, &out, settings).unwrap();
    // then: the summary is the one written, every ASR call found its recorded answer
    let written = pyjson::loads(&std::fs::read_to_string(out.join("replay.json")).unwrap()).unwrap();
    assert_eq!(written, summary);
    let summary = summary.as_object().unwrap().clone();
    assert_eq!(summary.get("asr_misses"), Some(&Value::Int(0)));
    assert_eq!(summary.get("events"), Some(&Value::Int(31)));
    assert_eq!(summary.get("session").and_then(Value::as_str), Some(session.display().to_string().as_str()));
    // and the transcript holds both remote speakers on their PCM, refined
    let rows = rows(&out.join("data"));
    let speakers: Vec<&str> = rows.iter().map(|r| str_of(r, "speaker")).collect();
    assert!(speakers.contains(&"Alice") && speakers.contains(&"Bob"), "{speakers:?}");
    assert!(rows.iter().any(|r| str_of(r, "text").contains("Привет Коллеги")), "{rows:?}");
    assert!(rows.iter().any(|r| r.get("refined") == Some(&Value::Bool(true))), "{rows:?}");
    // and the microphone rows carry the profile replayed with
    assert!(out.join("data/user-profile.json").is_file());
    let local: Vec<&str> =
        rows.iter().filter(|r| r.get("is_local") == Some(&Value::Bool(true))).map(|r| str_of(r, "speaker")).collect();
    assert!(!local.is_empty() && local.iter().all(|s| *s == "Вера"), "{local:?}");
    assert!(stdout.lock().unwrap().contains(" LIVE TRANSCRIPTION\n"));
    // and the replay records no session of its own
    assert!(!out.join("data/golden").exists());
}

#[test]
fn a_session_that_is_missing_or_empty_when_replayed_then_an_error_naming_it() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::write(empty.join("events.jsonl"), "").unwrap();
    std::fs::write(empty.join("audio.bin"), "").unwrap();
    let settings = || ReplaySettings {
        config: InstallConfig::default(),
        legacy_mic_name: "Me".into(),
        profile: None,
        tail_s: 0.0,
        clock: SystemClock::shared(),
        zone: Arc::new(Utc),
        log: Logger::capture(ManualClock::new(0.0).shared()).0,
        out: Arc::new(|_: &str| {}),
        policy: None,
        speech: Arc::new(Loud),
    };
    // when
    let missing = replay(&dir.path().join("missing"), &dir.path().join("out"), settings()).unwrap_err();
    let nothing = replay(&empty, &dir.path().join("out"), settings()).unwrap_err();
    // then
    assert!(missing.starts_with(&format!("{}: ", dir.path().join("missing").display())), "{missing}");
    assert_eq!(nothing, format!("{} holds no events", empty.display()));
}

#[test]
fn missing_capture_window_when_replayed_then_live_misses_stay_separate_and_recorded_words_are_used() {
    let frozen = audio_key(Audio::I16(&REFINED));
    let asr = ReplayAsr::from_events(&[asr_event(
        "transcribe_capture_with_timestamps",
        &[frozen],
        r#"{"text":"Да","words":[["Да",80,120]]}"#,
    )]);
    assert_eq!(asr.transcribe_capture_with_timestamps(&FIRST, None).unwrap(), Transcription::default());
    assert!(asr.misses().is_empty());
    assert_eq!(asr.transcribe_capture_with_timestamps(&REFINED, None).unwrap().words[0].start, 80);
    assert_eq!(asr.transcribe_with_timestamps(&REFINED, None).unwrap(), Transcription::default());
    assert_eq!(asr.misses(), ["transcribe_with_timestamps"]);
}

#[test]
fn given_tagged_inline_and_compact_audio_when_replayed_then_only_the_joined_clients_speech_reaches_storage() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use recog_bridge::hooks::GoldenTap;
    use recog_live::golden::{AsrOutput, GoldenRecorder};
    use recog_live::live::session::GoldenBridgeTap;
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session");
    let clock = ManualClock::new(100.);
    let ticks = clock.clone();
    let recorder = Arc::new(
        GoldenRecorder::with_clocks(
            &session,
            Box::new(move || recog_live::clock::Clock::monotonic(&ticks)),
            Box::new(|| 100.),
            Logger::capture(clock.shared()).0,
        )
        .unwrap(),
    );
    let tap = GoldenBridgeTap(recorder.clone());
    tap.client_connected(1);
    tap.frame(
        1,
        &pyjson::loads(r#"{"type":"meeting_join","url":"https://example.ktalk.ru/room","platform":"ktalk"}"#).unwrap(),
    );
    tap.client_connected(2);
    tap.frame(
        2,
        &pyjson::loads(r#"{"type":"meeting_join","url":"https://example.ktalk.ru/other","platform":"ktalk"}"#).unwrap(),
    );
    let pcm = vec![1200i16; 48000];
    let payload = STANDARD.encode(Audio::I16(&pcm).bytes());
    let frame = |id: &str, pid: &str| {
        pyjson::loads(&format!(r#"{{"type":"pcm_chunk","meeting_id":"{id}","pid":"{pid}","seq":1,"chunk_start_ms":101000,"chunk_end_ms":104000,"sample_rate":16000,"pcm_base64":"{payload}"}}"#)).unwrap()
    };
    clock.advance(1.4);
    tap.frame(2, &frame("foreign", "sibling"));
    tap.pcm_frame(1, &frame("stale", "stale"), Some("old"));
    tap.pcm_frame(1, &frame("old", "current"), Some("old"));
    tap.frame(1, &frame("old", "legacy"));
    recorder.asr("transcribe_batch", &[Audio::I16(&pcm)], AsrOutput::Texts(&["test".into()]));
    recorder.close();
    let out = dir.path().join("out");
    let summary = replay(
        &session,
        &out,
        ReplaySettings {
            config: InstallConfig::default(),
            legacy_mic_name: "Me".into(),
            profile: None,
            tail_s: 1.,
            clock: SystemClock::shared(),
            zone: Arc::new(Utc),
            log: Logger::capture(clock.shared()).0,
            out: Arc::new(|_| {}),
            policy: None,
            speech: Arc::new(Loud),
        },
    )
    .unwrap();
    assert_eq!(summary.get("asr_misses"), Some(&Value::Int(0)));
    let rows = rows(&out.join("data"));
    let mut participants: Vec<_> =
        rows.iter().filter(|r| str_of(r, "text") == "test").map(|r| str_of(r, "speaker_id")).collect();
    participants.sort();
    assert_eq!(participants, ["current", "legacy"]);
}
