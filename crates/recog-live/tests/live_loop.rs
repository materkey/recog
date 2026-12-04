//! The mixed path of the main loop (`_process_chunk` and its handlers), ported from
//! tests/test_live_decomposed.py, test_live_buffering.py and
//! test_live_speaker_attribution.py: the ASR gate and retry slot, capture times,
//! dedup, the microphone handler, the silence split, the attribution chain of system
//! audio and the retroactive correction.

mod live_support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use live_support::{FakeCapture, Rig, RigOptions, T0, field, quiet, rig, silence, speech, text};
use recog_core::pyjson::Value;
use recog_live::asr::AsrError;
use recog_live::live::LiveOptions;

fn mic_rig() -> Rig {
    rig(RigOptions { system: false, ..RigOptions::default() })
}

fn mic(r: &Rig) -> &Arc<FakeCapture> {
    r.mic.as_ref().unwrap()
}

fn system(r: &Rig) -> &Arc<FakeCapture> {
    r.system.as_ref().unwrap()
}

#[test]
fn asr_unavailable_processing_a_chunk_leaves_the_buffer_unread() {
    // given
    let r = mic_rig();
    r.asr.available.store(false, Ordering::SeqCst);
    mic(&r).push(speech(3.0), T0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    assert_eq!(mic(&r).reads.load(Ordering::SeqCst), 0);
}

#[test]
fn asr_lost_between_gate_and_call_processing_keeps_the_chunk_in_the_retry_slot() {
    // given
    let r = mic_rig();
    r.asr.fails(AsrError::TemporarilyUnavailable);
    mic(&r).push(speech(3.0), 1000.0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    let (chunk, ts, generation, _) = r.live.source_state(true).unwrap().pending_chunk.unwrap();
    assert_eq!(chunk.len(), 48_000);
    assert!((ts - 1000.0).abs() < 1e-9);
    assert_eq!(generation, r.live.generation());
}

#[test]
fn a_held_chunk_asr_back_transcribes_it_without_rereading_or_rewriting_the_wav() {
    // given
    let r = rig(RigOptions {
        system: false,
        options: LiveOptions { save_audio: true, ..LiveOptions::default() },
        ..RigOptions::default()
    });
    let storage = r.storage();
    r.asr.fails(AsrError::TemporarilyUnavailable);
    mic(&r).push(speech(3.0), T0);
    r.live.process_chunk(true).unwrap();
    let written = r.live.wav_offsets_ms().0.unwrap();
    // when
    r.asr.says("привет мир");
    r.live.process_chunk(true).unwrap();
    // then
    assert_eq!(mic(&r).reads.load(Ordering::SeqCst), 1);
    assert_eq!(r.live.wav_offsets_ms().0.unwrap(), written);
    assert!(r.live.source_state(true).unwrap().pending_chunk.is_none());
    let rows = storage.get_current_transcript().unwrap();
    assert_eq!(text(&rows[0], "text"), "привет мир");
    let captured_at = recog_core::time::fromisoformat(&text(&rows[0], "ts")).unwrap();
    assert_eq!(captured_at.utc_micros(), Some(((T0 + 3.0) * 1e6) as i64));
}

#[test]
fn a_held_chunk_of_an_old_meeting_processing_drops_it_and_reads_the_buffer() {
    // given
    let r = mic_rig();
    let mut state = r.live.source_state(true).unwrap();
    state.pending_chunk = Some((speech(3.0), 1000.0, r.live.generation(), 0));
    r.live.set_source_state(true, state);
    r.live.invalidate_pending_chunks();
    let mut state = r.live.source_state(true).unwrap();
    state.pending_chunk = Some((speech(3.0), 1000.0, r.live.generation() - 1, 0));
    r.live.set_source_state(true, state);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    assert!(r.live.source_state(true).unwrap().pending_chunk.is_none());
    assert_eq!(mic(&r).reads.load(Ordering::SeqCst), 1);
    assert_eq!(r.asr.chunk_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn a_backlog_chunk_an_hour_old_processing_stamps_the_segment_with_its_capture_time() {
    // given
    let r = mic_rig();
    let storage = r.storage();
    r.asr.says("привет мир");
    mic(&r).push(speech(3.0), T0 - 3600.0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    let rows = storage.get_current_transcript().unwrap();
    let ts = recog_core::time::fromisoformat(&text(&rows[0], "ts")).unwrap();
    assert_eq!(ts.utc_micros(), Some(((T0 - 3600.0 + 3.0) * 1e6) as i64));
}

#[test]
fn a_short_chunk_processing_skips_it() {
    // given
    let r = mic_rig();
    mic(&r).push(speech(0.05), T0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    assert_eq!(r.asr.chunk_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn adjacent_chunks_with_the_same_words_processing_deduplicates_the_second() {
    // given
    let r = mic_rig();
    let storage = r.storage();
    r.asr.says("привет мир как дела");
    r.asr.says("как дела");
    mic(&r).push(speech(3.0), T0);
    mic(&r).push(speech(3.0), T0 + 2.5);
    // when
    r.live.process_chunk(true).unwrap();
    r.live.process_chunk(true).unwrap();
    // then
    assert_eq!(storage.get_current_transcript().unwrap().len(), 1);
}

#[test]
fn the_same_phrase_after_the_dedup_window_processing_keeps_it() {
    // given
    let r = mic_rig();
    let storage = r.storage();
    r.asr.says("да");
    r.asr.says("да");
    mic(&r).push(speech(3.0), T0);
    mic(&r).push(speech(3.0), T0 + 3.0 + 2.5);
    // when
    r.live.process_chunk(true).unwrap();
    r.live.process_chunk(true).unwrap();
    // then
    let rows = storage.get_current_transcript().unwrap();
    assert_eq!(rows.iter().map(|r| text(r, "text")).collect::<Vec<_>>(), ["да", "да"]);
}

#[test]
fn a_mic_chunk_handling_names_it_after_the_profile_and_marks_it_local() {
    // given
    let r = rig(RigOptions { system: false, legacy_name: "Тестер".into(), ..RigOptions::default() });
    let storage = r.storage();
    let conference = r.conference();
    // when
    r.live.handle_mic_chunk("hello", "12:00:00", T0, 0).unwrap();
    // then
    let rows = storage.get_current_transcript().unwrap();
    assert_eq!(text(&rows[0], "speaker"), "Тестер");
    assert_eq!(text(&rows[0], "speaker_id"), "local");
    assert_eq!(field(&rows[0], "is_local"), &Value::Bool(true));
    assert!(r.live.transcript_lines()[0].contains("**Тестер**"));
    let sent = conference.sent();
    assert!(sent[0].is_local);
    assert_eq!(sent[0].segment_id, 1);
}

#[test]
fn the_same_speaker_a_second_later_handling_a_mic_chunk_continues_the_segment() {
    // given
    let r = mic_rig();
    let storage = r.storage();
    let mut state = r.live.source_state(true).unwrap();
    state.last_speaker = Some("Me".into());
    state.last_speech_time = T0 - 1.0;
    state.segment_start_time = T0 - 5.0;
    r.live.set_source_state(true, state);
    // when
    r.live.handle_mic_chunk("hello", "12:00:00", T0, 0).unwrap();
    // then
    assert_eq!(field(&storage.get_current_transcript().unwrap()[0], "cont"), &Value::Bool(true));
}

#[test]
fn a_pause_longer_than_the_turn_gap_handling_a_mic_chunk_starts_a_new_segment() {
    // given
    let r = mic_rig();
    let storage = r.storage();
    let mut state = r.live.source_state(true).unwrap();
    state.last_speaker = Some("Me".into());
    state.last_speech_time = T0 - 4.0;
    state.segment_start_time = T0 - 4.0;
    r.live.set_source_state(true, state);
    // when
    r.live.handle_mic_chunk("hello", "12:00:00", T0, 0).unwrap();
    // then
    assert_eq!(field(&storage.get_current_transcript().unwrap()[0], "cont"), &Value::Bool(false));
}

#[test]
fn the_local_mic_muted_in_the_call_processing_skips_asr() {
    // given
    let r = mic_rig();
    let conference = r.conference();
    conference.local_muted.store(true, Ordering::SeqCst);
    mic(&r).push(speech(3.0), T0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    assert_eq!(r.asr.chunk_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn a_silent_chunk_processing_neither_transcribes_nor_writes_it() {
    // given
    let r = rig(RigOptions {
        system: false,
        options: LiveOptions { save_audio: true, ..LiveOptions::default() },
        ..RigOptions::default()
    });
    r.storage();
    mic(&r).push(silence(3.0), T0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    assert_eq!(r.asr.chunk_calls.load(Ordering::SeqCst), 0);
    assert_eq!(r.live.wav_offsets_ms().0, Some(0));
}

fn mic_rig_saving_audio() -> Rig {
    rig(RigOptions {
        system: false,
        options: LiveOptions { save_audio: true, ..LiveOptions::default() },
        ..RigOptions::default()
    })
}

#[test]
fn a_quiet_microphone_chunk_the_detector_hears_as_speech_when_processed_then_transcribed_and_written() {
    // given
    let r = mic_rig_saving_audio();
    r.storage();
    r.speech.answer(Some(true));
    r.asr.says("тихо сказал");
    mic(&r).push(quiet(3.0), T0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    let rows = r.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(text(&rows[0], "text"), "тихо сказал");
    assert_eq!(r.live.wav_offsets_ms().0, Some(3000));
}

#[test]
fn a_loud_chunk_the_detector_calls_silence_when_processed_then_neither_transcribed_nor_written() {
    // given
    let r = mic_rig_saving_audio();
    r.storage();
    r.speech.answer(Some(false));
    mic(&r).push(speech(3.0), T0);
    // when
    r.live.process_chunk(true).unwrap();
    // then
    assert_eq!(r.asr.chunk_calls.load(Ordering::SeqCst), 0);
    assert!(r.rows().is_empty());
    assert_eq!(r.live.wav_offsets_ms().0, Some(0));
}

#[test]
fn ten_minutes_without_text_checking_the_silence_split_opens_a_new_meeting_and_rotates_the_wav() {
    // given
    // (an orphan meeting: a run with conference signals; a plain local recording is
    // never split)
    let r = rig(RigOptions {
        system: false,
        options: LiveOptions { save_audio: true, use_ktalk: true, ..LiveOptions::default() },
        ..RigOptions::default()
    });
    let storage = r.storage();
    storage
        .append_segment(&recog_core::meeting_storage::NewSegment {
            speaker: "Me".into(),
            speaker_id: "local".into(),
            text: "раньше".into(),
            ..Default::default()
        })
        .unwrap();
    let old = storage.current_meeting_path().unwrap();
    let mut state = r.live.source_state(true).unwrap();
    state.last_text_time = T0 - 700.0;
    state.last_speaker = Some("Me".into());
    r.live.set_source_state(true, state);
    let chunk = speech(3.0);
    // when
    r.live.check_silence_split(true, T0, Some(&chunk)).unwrap();
    // then
    let new = storage.current_meeting_path().unwrap();
    assert_ne!(new, old);
    let (mic_path, _) = r.live.wav_paths();
    assert_eq!(mic_path.unwrap(), new.join("audio_mic.wav"));
    // The triggering chunk is written again into the new file, without the 0.5 s the
    // capture repeats (continuation: the buffers kept flowing).
    assert_eq!(r.live.wav_offsets_ms().0, Some(2500));
    let state = r.live.source_state(true).unwrap();
    assert_eq!(state.last_speaker, None);
    assert!((state.last_text_time - T0).abs() < 1e-9);
    let old_meta = recog_core::pyjson::loads(&std::fs::read_to_string(old.join("meta.json")).unwrap()).unwrap();
    assert_eq!(text(&old_meta, "end_reason"), "silence_timeout");
}

#[test]
fn a_short_silence_checking_the_silence_split_keeps_the_meeting_and_moves_the_last_text_time() {
    // given
    let r = mic_rig();
    let storage = r.storage();
    let before = storage.current_meeting_path();
    let mut state = r.live.source_state(true).unwrap();
    state.last_text_time = T0 - 10.0;
    r.live.set_source_state(true, state);
    // when
    r.live.check_silence_split(true, T0, None).unwrap();
    // then
    assert_eq!(storage.current_meeting_path(), before);
    assert!((r.live.source_state(true).unwrap().last_text_time - T0).abs() < 1e-9);
}

#[test]
fn no_storage_checking_the_silence_split_changes_nothing() {
    // given
    let r = mic_rig();
    let mut state = r.live.source_state(true).unwrap();
    state.last_text_time = T0 - 700.0;
    r.live.set_source_state(true, state);
    // when
    r.live.check_silence_split(true, T0, None).unwrap();
    // then
    assert!((r.live.source_state(true).unwrap().last_text_time - (T0 - 700.0)).abs() < 1e-9);
}

fn system_rig() -> (Rig, Arc<live_support::FakeConference>) {
    let r = rig(RigOptions {
        mic: false,
        options: LiveOptions { use_ktalk: true, ..LiveOptions::default() },
        ..RigOptions::default()
    });
    r.storage();
    let conference = r.conference();
    (r, conference)
}

fn system_row(r: &Rig, text_: &str) -> Value {
    r.live.handle_ktalk_chunk(text_, "12:00:00", T0 - 3.0, T0, T0, r.live.generation(), false).unwrap();
    r.rows().last().unwrap().clone()
}

#[test]
fn a_dominant_speaker_handling_system_audio_attributes_to_them_and_not_local() {
    // given
    let (r, conference) = system_rig();
    *conference.dominant.lock().unwrap() = Some("Alice".into());
    // when
    let row = system_row(&r, "добрый день");
    // then
    assert_eq!(text(&row, "speaker"), "Alice");
    assert_eq!(field(&row, "is_local"), &Value::Bool(false));
    assert_eq!(field(&row, "uncertain"), &Value::Bool(false));
    assert_ne!(text(&row, "uncertain_reason"), "local");
    assert!(!conference.sent()[0].is_local);
}

#[test]
fn no_dominant_speaker_handling_system_audio_takes_the_current_one() {
    // given
    let (r, conference) = system_rig();
    *conference.current.lock().unwrap() = Some("Bob".into());
    // when / then
    assert_eq!(text(&system_row(&r, "да"), "speaker"), "Bob");
}

#[test]
fn no_signal_within_the_ttl_handling_system_audio_reuses_the_last_speaker_unless_muted() {
    // given
    let (r, conference) = system_rig();
    let mut state = r.live.source_state(false).unwrap();
    state.last_speaker = Some("Alice".into());
    state.last_speech_time = T0 - 5.0;
    r.live.set_source_state(false, state.clone());
    // when / then
    assert_eq!(text(&system_row(&r, "раз"), "speaker"), "Alice");
    conference.muted.lock().unwrap().insert("Alice".into());
    r.live.set_source_state(false, state);
    assert_eq!(text(&system_row(&r, "два"), "speaker"), "Unknown");
}

#[test]
fn only_one_remote_mic_open_handling_system_audio_takes_them_as_uncertain_and_keeps_no_ttl() {
    // given
    let (r, conference) = system_rig();
    *conference.sole_unmuted.lock().unwrap() = Some("Carol".into());
    // when
    let row = system_row(&r, "вопрос");
    // then
    assert_eq!(text(&row, "speaker"), "Carol");
    assert_eq!(field(&row, "uncertain"), &Value::Bool(true));
    assert_eq!(text(&row, "uncertain_reason"), "sole_unmuted_fallback");
    assert_eq!(r.live.source_state(false).unwrap().last_speaker, None);
}

#[test]
fn nobody_remote_in_the_call_handling_system_audio_names_the_system_audio() {
    // given
    let (r, conference) = system_rig();
    conference.has_remote.store(false, Ordering::SeqCst);
    // when
    let row = system_row(&r, "подкаст");
    // then
    assert_eq!(text(&row, "speaker"), "Системный звук");
    assert_eq!(field(&row, "uncertain"), &Value::Bool(false));
    assert_eq!(r.live.source_state(false).unwrap().last_speaker, None);
}

#[test]
fn no_attribution_at_all_handling_system_audio_writes_unknown_with_no_speaker() {
    // given
    let (r, _conference) = system_rig();
    // when
    let row = system_row(&r, "кто это");
    // then
    assert_eq!(text(&row, "speaker"), "Unknown");
    assert_eq!(text(&row, "uncertain_reason"), "no_speaker");
}

#[test]
fn every_mic_muted_handling_system_audio_marks_mics_off() {
    // given
    let (r, conference) = system_rig();
    *conference.dominant.lock().unwrap() = Some("Alice".into());
    conference.all_muted.store(true, Ordering::SeqCst);
    // when / then
    assert_eq!(text(&system_row(&r, "тихо"), "uncertain_reason"), "mics_off");
}

#[test]
fn the_mixed_fallback_handling_system_audio_tags_the_persisted_reason_only() {
    // given
    let (r, conference) = system_rig();
    *conference.dominant.lock().unwrap() = Some("Alice".into());
    // when
    r.live.handle_ktalk_chunk("раз", "12:00:00", T0 - 3.0, T0, T0, 0, true).unwrap();
    *conference.dominant.lock().unwrap() = None;
    r.live.handle_ktalk_chunk("два", "12:00:03", T0, T0 + 3.0, T0 + 30.0, 0, true).unwrap();
    // then
    let rows = r.rows();
    assert_eq!(text(&rows[0], "uncertain_reason"), "fallback_mixed");
    assert_eq!(text(&rows[1], "uncertain_reason"), "fallback_mixed/no_speaker");
    assert_eq!(conference.sent()[1].uncertain_reason, "no_speaker");
}

#[test]
fn unknown_rows_then_a_speaker_handling_system_audio_corrects_the_run_backwards() {
    // given
    let (r, conference) = system_rig();
    r.live.handle_ktalk_chunk("один", "12:00:00", T0 - 6.0, T0 - 3.0, T0 - 3.0, 0, false).unwrap();
    r.live.handle_ktalk_chunk("два", "12:00:03", T0 - 3.0, T0, T0, 0, false).unwrap();
    *conference.dominant.lock().unwrap() = Some("Alice".into());
    // when
    r.live.handle_ktalk_chunk("три", "12:00:06", T0, T0 + 3.0, T0 + 3.0, 0, false).unwrap();
    // then
    let rows = r.rows();
    assert!(rows.iter().all(|row| text(row, "speaker") == "Alice"), "{rows:?}");
    assert!(rows.iter().all(|row| field(row, "uncertain") == &Value::Bool(false)));
    let corrections: Vec<_> = conference.sent().into_iter().filter(|l| l.correction).collect();
    assert_eq!(corrections.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["два", "один"]);
    assert!(r.live.transcript_lines().iter().all(|l| !l.contains("**Unknown**")));
}

#[test]
fn an_unknown_run_older_than_a_minute_handling_system_audio_leaves_it() {
    // given
    let (r, conference) = system_rig();
    r.live.handle_ktalk_chunk("давно", "11:58:00", T0 - 120.0, T0 - 117.0, T0 - 117.0, 0, false).unwrap();
    r.live.handle_ktalk_chunk("недавно", "11:59:57", T0 - 6.0, T0 - 3.0, T0 - 3.0, 0, false).unwrap();
    *conference.dominant.lock().unwrap() = Some("Alice".into());
    // when
    r.live.handle_ktalk_chunk("сейчас", "12:00:00", T0 - 3.0, T0, T0, 0, false).unwrap();
    // then
    let speakers: Vec<String> = r.rows().iter().map(|row| text(row, "speaker")).collect();
    assert_eq!(speakers, ["Unknown", "Alice", "Alice"]);
}

#[test]
fn no_conference_processing_system_audio_writes_an_unattributed_speaker() {
    // given
    let r = rig(RigOptions { mic: false, ..RigOptions::default() });
    let storage = r.storage();
    r.asr.says("что-то играет");
    system(&r).push(speech(3.0), T0);
    // when
    r.live.process_chunk(false).unwrap();
    // then
    let row = &storage.get_current_transcript().unwrap()[0];
    assert_eq!(text(row, "speaker"), "speaker");
    assert_eq!(text(row, "uncertain_reason"), "no_conference_identity");
    assert_eq!(field(row, "uncertain"), &Value::Bool(true));
}

#[test]
fn a_ktalk_run_without_pcm_processing_system_audio_asks_for_the_dominant_speaker() {
    // given
    let (r, conference) = system_rig();
    r.asr.says("слово");
    system(&r).push(speech(3.0), T0);
    // when
    r.live.process_chunk(false).unwrap();
    // then
    assert_eq!(conference.dominant_queries.load(Ordering::SeqCst), 1);
}

#[test]
fn asr_failing_transcribing_directly_logs_once_and_gives_nothing() {
    // given
    let r = mic_rig();
    r.asr.fails(AsrError::Failed("boom".into()));
    // when
    let text_ = r.live.transcribe_direct(&speech(3.0)).unwrap();
    // then
    assert_eq!(text_, None);
    assert_eq!(r.stderr.lines(), ["[LiveTranscriber] _transcribe_direct failed: RuntimeError: boom"]);
}

#[test]
fn storage_that_cannot_start_setting_it_up_aborts_with_the_fatal_line() {
    // given
    let r = mic_rig();
    std::fs::create_dir_all(r.data_dir()).unwrap();
    std::fs::write(r.data_dir().join("meetings"), "a file").unwrap();
    let mut options = recog_core::meeting_storage::StorageOptions::new(r.dir.path());
    options.log = Arc::new(|_, _| {});
    // when
    let result = recog_live::live::session::setup_meeting_storage(&r.live, options);
    // then
    assert!(result.is_err());
    assert!(r.stderr.lines()[0].starts_with("[FATAL ERROR] MeetingStorage init failed: "), "{:?}", r.stderr.lines());
}

#[test]
fn nothing_to_capture_building_the_transcriber_fails() {
    let dir = tempfile::tempdir().unwrap();
    let clock = recog_live::clock::ManualClock::new(T0);
    let env = recog_live::live::LiveEnv {
        data_dir: dir.path().to_path_buf(),
        dedup_max_gap_s: 2.0,
        legacy_mic_name: "Me".into(),
        clock: clock.shared(),
        zone: Arc::new(live_support::Utc),
        log: recog_live::log::Logger::capture(clock.shared()).0,
        out: Arc::new(|_: &str| {}),
    };
    let asr = live_support::FakeAsr::new();
    let err =
        recog_live::live::Live::new(LiveOptions::default(), env, asr, live_support::FakeSpeech::new(), None, None)
            .err()
            .unwrap();
    assert!(err.starts_with("нечего захватывать"), "{err}");
}

#[test]
fn each_backend_the_system_audio_label_names_it() {
    for (spec, label) in [
        ("screencapture", "ScreenCaptureKit"),
        ("pulse", "PulseAudio/PipeWire (parec)"),
        ("device:3", "3"),
        ("none", "none"),
    ] {
        let r = rig(RigOptions {
            options: LiveOptions { system_audio: spec.into(), ..LiveOptions::default() },
            ..RigOptions::default()
        });
        assert_eq!(r.live.system_audio_label(), label);
    }
}

#[test]
fn chunk_end_time_processing_a_mic_chunk_prints_the_line_and_stamps_hh_mm_ss() {
    // given
    let r = mic_rig();
    r.storage();
    r.asr.says("строка");
    mic(&r).push(speech(3.0), 1_790_000_000.0);
    // when
    r.live.process_chunk(true).unwrap();
    // then: 1790000003 is 2026-09-21 14:13:23 UTC.
    assert!(r.stdout().ends_with("\n**Me** *[14:13:23]*: строка\n"), "{}", r.stdout());
}

#[test]
fn overlapping_microphone_chunks_when_speech_pauses_then_the_meeting_contains_the_phrase_once() {
    use recog_live::asr::{Transcription, Word};
    use std::time::{Duration, Instant};

    let r = mic_rig();
    let storage = r.storage();
    r.asr.says("Выбегает прямо зайчик.");
    r.asr.says("Прямо в зайчика стреляет.");
    *r.asr.refine_answer.lock().unwrap() = Transcription {
        text: "Выбегает прямо в зайчика стреляет.".into(),
        words: [("Выбегает", 300), ("прямо", 2600), ("в", 3000), ("зайчика", 3200), ("стреляет.", 3900)]
            .map(|(text, start)| Word { text: text.into(), start, end: start + 200 })
            .to_vec(),
    };
    recog_live::live::session::setup_per_speaker_ingest(&r.live);
    let second = [speech(2.5), silence(0.5)].concat();
    for (audio, start) in [(speech(3.0), T0), (second, T0 + 2.5), (silence(3.0), T0 + 5.0)] {
        mic(&r).push(audio, start);
        r.live.process_chunk(true).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let rows = storage.get_current_transcript().unwrap();
        if rows.iter().all(|row| field(row, "refined") == &Value::Bool(true)) || Instant::now() >= deadline {
            assert_eq!(
                rows.iter().map(|row| text(row, "text")).collect::<Vec<_>>(),
                ["Выбегает прямо", "в зайчика стреляет."]
            );
            assert!(rows.iter().all(|row| text(row, "speaker_id") == "local"));
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    r.live.stop_audio();
}

fn queued_worker(r: &Rig) -> Arc<recog_live::refine::RefineWorker> {
    use recog_live::refine::{RefineOptions, RefineWorker, new_model_lock};
    let worker = Arc::new(RefineWorker::new(
        new_model_lock(),
        Arc::new(|_, _| unreachable!()),
        Arc::new(|_| unreachable!()),
        RefineOptions::default(),
    ));
    r.live.set_refine_worker(Some(worker.clone()));
    worker
}

#[test]
fn microphone_chunks_when_processed_then_the_detector_is_asked_once_each() {
    // given: quiet speech, so the WAV, the row and the refine pauses all ask
    let r = mic_rig_saving_audio();
    r.storage();
    queued_worker(&r);
    r.speech.answer(Some(true));
    // when
    for (i, word) in ["раз", "два", "три"].iter().enumerate() {
        r.asr.says(word);
        mic(&r).push(quiet(3.0), T0 + i as f64 * 2.5);
        r.live.process_chunk(true).unwrap();
    }
    // then
    assert_eq!(r.rows().len(), 3);
    assert_eq!(r.speech.calls(), 3);
}

#[test]
fn two_quiet_microphone_chunks_the_detector_hears_as_speech_when_a_pause_follows_then_one_refine_covers_both_rows() {
    // given
    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    r.speech.answer(Some(true));
    for (i, phrase) in ["тихая", "фраза"].iter().enumerate() {
        r.asr.says(phrase);
        mic(&r).push(quiet(3.0), T0 + i as f64 * 2.5);
        r.live.process_chunk(true).unwrap();
    }
    assert!(worker.take_queued().is_none(), "refined before the pause");
    // when
    r.speech.answer(Some(false));
    for start in [T0 + 5.0, T0 + 7.5] {
        mic(&r).push(silence(3.0), start);
        r.live.process_chunk(true).unwrap();
    }
    // then
    let task = worker.take_queued().expect("one window after the pause");
    assert_eq!(task.target.as_ref().unwrap().segments.len(), 2);
    assert!(worker.take_queued().is_none());
}

#[test]
fn words_all_belong_to_the_first_mic_row_when_a_meeting_ends_then_the_overlap_only_row_is_cleared() {
    use recog_live::asr::Word;
    let r = mic_rig();
    let storage = r.storage();
    let worker = queued_worker(&r);
    for (i, phrase) in ["В зайчика.", "Зайчик."].iter().enumerate() {
        r.asr.says(phrase);
        mic(&r).push(speech(3.0), T0 + i as f64 * 2.5);
        r.live.process_chunk(true).unwrap();
    }
    let saved = storage.current_meeting_path().unwrap();
    assert!(r.rows().iter().all(|row| field(row, "refinable") == &Value::Bool(true)));
    r.live.before_meeting_switch();
    let task = worker.take_queued().expect("last mic utterance");
    assert_eq!(task.pcm_samples.len(), 88_000);
    assert_eq!(task.target.as_ref().unwrap().meeting_path, saved);
    let words = vec![
        Word { text: "В".into(), start: 2500, end: 2620 },
        Word { text: "зайчика.".into(), start: 2780, end: 3200 },
    ];
    r.live.apply_refine(&recog_live::refine::RefineResult { task, text: "В зайчика.".into(), words }).unwrap();
    assert_eq!(r.rows().iter().map(|row| text(row, "text")).collect::<Vec<_>>(), ["В зайчика.", ""]);
    assert!(r.rows().iter().all(|row| field(row, "refined") == &Value::Bool(true)));
}

#[test]
fn short_microphone_turn_when_the_process_stops_then_its_last_row_is_refined() {
    use recog_live::asr::{Transcription, Word};
    let r = mic_rig();
    let storage = r.storage();
    let meeting = storage.current_meeting_path().unwrap();
    r.asr.says("черновик");
    *r.asr.refine_answer.lock().unwrap() = Transcription {
        text: "Фраза.".into(),
        words: vec![Word { text: "Фраза.".into(), start: 100, end: 480 }],
    };
    recog_live::live::session::setup_per_speaker_ingest(&r.live);
    mic(&r).push(speech(3.0), T0);
    r.live.process_chunk(true).unwrap();
    recog_live::live::session::teardown(&r.live, None);
    let stored = std::fs::read_to_string(meeting.join("transcript.jsonl")).unwrap();
    assert!(stored.contains("Фраза."), "{stored}");
}

#[test]
fn unavailable_model_then_muted_microphone_when_refining_then_retry_audio_occurs_once_and_muted_audio_is_zero() {
    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    let conference = r.conference();
    r.asr.fails(AsrError::TemporarilyUnavailable);
    r.asr.says("слово");
    mic(&r).push(speech(3.0), T0);
    r.live.process_chunk(true).unwrap();
    r.live.process_chunk(true).unwrap();
    conference.local_muted.store(true, Ordering::SeqCst);
    for start in [T0 + 2.5, T0 + 5.0] {
        mic(&r).push(speech(3.0), start);
        r.live.process_chunk(true).unwrap();
    }
    let task = worker.take_queued().unwrap();
    assert_eq!(task.pcm_samples.len(), 8 * 16000);
    assert!(task.pcm_samples[..48000].iter().all(|&s| s != 0));
    assert!(task.pcm_samples[48000..].iter().all(|&s| s == 0));
    assert_eq!(task.target.as_ref().unwrap().segments, [(1, 0.0, 3000.0)]);
}

#[test]
fn system_capture_outside_a_call_when_a_turn_ends_then_both_system_paths_refine_their_own_rows() {
    for use_ktalk in [false, true] {
        let r =
            rig(RigOptions { options: LiveOptions { use_ktalk, ..LiveOptions::default() }, ..RigOptions::default() });
        r.storage();
        let _conference = use_ktalk.then(|| r.conference());
        let worker = queued_worker(&r);
        r.asr.says("с микрофона");
        mic(&r).push(speech(3.0), T0);
        r.live.process_chunk(true).unwrap();
        r.asr.says("с выхода");
        system(&r).push(speech(3.0), T0);
        r.live.process_chunk(false).unwrap();
        for start in [T0 + 2.5, T0 + 5.0] {
            system(&r).push(silence(3.0), start);
            r.live.process_chunk(false).unwrap();
        }
        let queued = worker.take_queued().expect("system window after the pause");
        assert_eq!(queued.target.as_ref().unwrap().segments, [(2, 0.0, 3000.0)]);
        assert_eq!(field(&r.rows()[1], "refinable"), &Value::Bool(true));
        let previous_speaker = text(&r.rows()[1], "speaker");
        r.live
            .apply_refine(&recog_live::refine::RefineResult {
                task: queued,
                text: "С выхода.".into(),
                words: vec![recog_live::asr::Word { text: "С выхода.".into(), start: 0, end: 1000 }],
            })
            .unwrap();
        assert_eq!(text(&r.rows()[0], "text"), "с микрофона");
        assert_eq!(text(&r.rows()[1], "text"), "С выхода.");
        assert_eq!(text(&r.rows()[1], "speaker"), previous_speaker);
    }
}

#[test]
fn mixed_audio_in_an_active_conference_when_speech_stops_then_the_row_stays_final() {
    let r =
        rig(RigOptions { options: LiveOptions { use_ktalk: true, ..LiveOptions::default() }, ..RigOptions::default() });
    r.storage();
    let c = r.conference();
    c.active.store(true, Ordering::SeqCst);
    let worker = queued_worker(&r);
    r.asr.says("разговор");
    system(&r).push(speech(3.0), T0);
    r.live.process_chunk(false).unwrap();
    r.live.before_meeting_switch();
    assert_eq!(field(&r.rows()[0], "refinable"), &Value::Null);
    assert!(worker.take_queued().is_none());
}

#[test]
fn output_switch_and_a_retry_without_wav_when_refined_then_each_device_keeps_its_whole_first_chunk() {
    let r = rig(RigOptions::default());
    r.storage();
    let worker = queued_worker(&r);
    r.asr.says("старый выход");
    system(&r).push(vec![0.25; 48000], T0);
    r.live.process_chunk(false).unwrap();
    system(&r).epoch.store(1, Ordering::SeqCst);
    system(&r).push(vec![0.5; 48000], T0 + 3.0);
    r.asr.fails(AsrError::TemporarilyUnavailable);
    r.live.process_chunk(false).unwrap();
    r.asr.says("новый выход");
    r.live.process_chunk(false).unwrap();
    r.live.before_meeting_switch();
    for (id, value) in [(1, 8192), (2, 16384)] {
        let task = worker.take_queued().expect("one window for each device");
        assert_eq!(task.target.as_ref().unwrap().segments, [(id, 0.0, 3000.0)]);
        assert_eq!(task.pcm_samples, vec![value; 48000]);
    }
}

#[test]
fn long_capture_chunks_when_the_next_would_clip_a_pending_row_then_both_rows_get_complete_windows() {
    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    for (i, phrase) in ["первая", "вторая"].iter().enumerate() {
        r.asr.says(phrase);
        mic(&r).push(speech(12.0), T0 + i as f64 * 11.5);
        r.live.process_chunk(true).unwrap();
    }
    r.live.before_meeting_switch();
    let first = worker.take_queued().unwrap();
    assert_eq!(first.target.as_ref().unwrap().segments, [(1, 0.0, 12000.0)]);
    assert_eq!(first.pcm_samples.len(), 192000);
    let second = worker.take_queued().unwrap();
    assert_eq!(second.target.as_ref().unwrap().segments, [(2, 12000.0, 23500.0)]);
    assert_eq!(second.pcm_samples.len(), 184000);
}

#[test]
fn entirely_overlapping_or_oversized_audio_when_live_writes_a_row_then_only_replaceable_rows_are_preliminary() {
    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    for (duration, phrase) in [(0.5, "первая"), (0.5, "вторая"), (22.0, "третья")] {
        r.asr.says(phrase);
        mic(&r).push(speech(duration), T0);
        r.live.process_chunk(true).unwrap();
    }
    let rows = r.rows();
    assert_eq!(field(&rows[0], "refinable"), &Value::Bool(true));
    assert_eq!(field(&rows[1], "refinable"), &Value::Null);
    assert_eq!(field(&rows[2], "refinable"), &Value::Null);
    r.live.before_meeting_switch();
    assert_eq!(worker.take_queued().unwrap().target.as_ref().unwrap().segments, [(1, 0.0, 500.0)]);
    assert!(worker.take_queued().is_none());
}

#[test]
fn intermittent_speech_across_exactly_twenty_seconds_when_flushed_then_both_rows_share_the_full_window() {
    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    // The window starts partway through the source clock, after a long quiet stretch.
    mic(&r).push(silence(10.5), T0);
    r.live.process_chunk(true).unwrap();
    for (i, phrase) in ["раз", "два"].iter().enumerate() {
        let mut audio = silence(if i == 0 { 10.0 } else { 10.5 });
        for frame in audio.chunks_mut(16000) {
            frame[..1600].fill(0.25);
        }
        r.asr.says(phrase);
        mic(&r).push(audio, T0 + 10.0 + i as f64 * 9.5);
        r.live.process_chunk(true).unwrap();
    }
    assert!(worker.take_queued().is_none(), "the complete window still fits");
    r.live.before_meeting_switch();
    let task = worker.take_queued().unwrap();
    assert_eq!(task.target.as_ref().unwrap().segments, [(1, 10000.0, 20000.0), (2, 20000.0, 30000.0)]);
}

#[test]
fn rowless_microphone_chunk_when_the_next_phrase_starts_in_its_tail_then_refine_keeps_the_first_word() {
    use recog_live::asr::Word;
    use recog_live::refine::RefineResult;

    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    // The live gate skips the quiet chunk, although a word starts in its last 250 ms.
    let tail = vec![0.012; 4000];
    let quiet = [silence(2.75), tail.clone()].concat();
    mic(&r).push(quiet, T0);
    r.live.process_chunk(true).unwrap();
    assert!(r.rows().is_empty());

    r.asr.says("первое второе");
    mic(&r).push([silence(0.25), tail, speech(2.5)].concat(), T0 + 2.5);
    r.live.process_chunk(true).unwrap();
    r.live.before_meeting_switch();
    let task = worker.take_queued().unwrap();
    assert_eq!(task.offset_base_ms, 0.0);
    let words = vec![
        Word { text: "Первое".into(), start: 2760, end: 3040 },
        Word { text: "второе.".into(), start: 3200, end: 3600 },
    ];
    r.live.apply_refine(&RefineResult { task, words, text: "Первое второе.".into() }).unwrap();
    assert_eq!(text(&r.rows()[0], "text"), "Первое второе.");
}

#[test]
fn long_silence_when_a_turn_is_refined_then_its_unclaimed_overlap_is_in_both_the_audio_and_the_row() {
    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    let quiet = vec![0.003; 48000];
    mic(&r).push(quiet, T0);
    r.live.process_chunk(true).unwrap();
    r.asr.says("начало");
    mic(&r).push([vec![0.003; 8000], speech(2.5)].concat(), T0 + 2.5);
    r.live.process_chunk(true).unwrap();
    r.live.before_meeting_switch();
    let task = worker.take_queued().unwrap();
    assert_eq!(task.offset_base_ms, 2500.0);
    assert_eq!(task.pcm_samples.len(), 48000);
    assert!(task.pcm_samples[..8000].iter().all(|&s| s == 98));
    assert_eq!(task.target.as_ref().unwrap().segments, [(1, 2500.0, 5500.0)]);
}

#[test]
fn unclaimed_overlap_exceeds_the_window_when_storing_a_long_row_then_it_stays_final_and_owns_its_tail() {
    let r = mic_rig();
    r.storage();
    let worker = queued_worker(&r);
    mic(&r).push(silence(3.0), T0);
    r.live.process_chunk(true).unwrap();
    r.asr.says("длинная строка");
    mic(&r).push(speech(20.25), T0 + 2.5);
    r.live.process_chunk(true).unwrap();
    r.asr.says("следующая строка");
    mic(&r).push(speech(3.0), T0 + 22.25);
    r.live.process_chunk(true).unwrap();
    r.live.before_meeting_switch();
    assert_eq!(field(&r.rows()[0], "refinable"), &Value::Null);
    let task = worker.take_queued().unwrap();
    assert_eq!(task.target.as_ref().unwrap().segments, [(2, 22750.0, 25250.0)]);
    assert_eq!(task.offset_base_ms, 22750.0);
    assert!(worker.take_queued().is_none());
}
