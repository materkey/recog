//! The cases of tests/test_per_speaker.py against the Rust ingest.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use recog_live::asr::AsrError;
use recog_live::clock::ManualClock;
use recog_live::config::{
    PCM_BATCH_INTERVAL_MS, PCM_CHUNK_DURATION_S, PCM_CHUNK_OVERLAP_MS, PCM_CHUNK_PAYLOAD_S, PCM_REFINE_WINDOW_S,
    PCM_SILENCE_WATCHDOG_S, SPEAKER_TURN_GAP,
};
use recog_live::log::{Captured, Logger};
use recog_live::per_speaker::{BatchedChunk, IngestOptions, PcmChunk, PerSpeakerIngest, TranscribeCallback};

const SR: u32 = 16_000;

fn chunk(pid: &str, seq: i64) -> PcmChunk {
    PcmChunk {
        pid: pid.into(),
        speaker_name: "Alice".into(),
        is_local: false,
        seq,
        chunk_start_ts: 1000.0,
        chunk_end_ts: 1003.3,
        sample_rate: SR,
        pcm: vec![0, 0, 1, 0],
    }
}

fn timed(pid: &str, seq: i64, start: f64, end: f64) -> PcmChunk {
    PcmChunk { chunk_start_ts: start, chunk_end_ts: end, ..chunk(pid, seq) }
}

/// Samples of one level; 3000 is speech, 0 is silence.
fn level(seconds: f64, value: i16) -> Vec<u8> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let samples = (seconds * f64::from(SR)) as usize;
    value.to_le_bytes().repeat(samples)
}

fn second(pid: &str, seq: i64) -> PcmChunk {
    PcmChunk { pcm: level(1.0, 3000), ..chunk(pid, seq) }
}

/// A chunk of one stride made of (seconds, level) pieces.
fn stride(seq: i64, pieces: &[(f64, i16)]) -> PcmChunk {
    PcmChunk { pcm: pieces.iter().flat_map(|&(seconds, value)| level(seconds, value)).collect(), ..chunk("p1", seq) }
}

const SPEECH: &[(f64, i16)] = &[(3.0, 3000)];
const SILENCE: &[(f64, i16)] = &[(3.0, 0)];

/// The windows p1 gives after `chunks` came on time, each as (start, end) in seconds.
fn windows(chunks: &[&[(f64, i16)]]) -> (PerSpeakerIngest, Vec<(f64, f64)>) {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    let mut taken = Vec::new();
    for (seq, pieces) in (1..).zip(chunks) {
        ingest.enqueue(stride(seq, pieces));
        ingest.tick(now(&clock));
        taken.extend(ingest.get_refine_candidate("p1").as_ref().map(span));
        clock.advance(PCM_CHUNK_DURATION_S);
    }
    (ingest, taken)
}

fn span(task: &recog_live::refine::RefineTask) -> (f64, f64) {
    let start = task.offset_base_ms / 1000.0;
    #[allow(clippy::cast_precision_loss)]
    let seconds = task.pcm_samples.len() as f64 / f64::from(SR);
    (start, start + seconds)
}

type Received = Arc<Mutex<Vec<Vec<BatchedChunk>>>>;

fn collector() -> (TranscribeCallback, Received) {
    let received: Received = Arc::default();
    let sink = received.clone();
    (
        Arc::new(move |batch: &[BatchedChunk]| {
            sink.lock().unwrap().push(batch.to_vec());
            Ok(())
        }),
        received,
    )
}

fn quiet() -> (Logger, Captured) {
    Logger::capture(ManualClock::new(0.0).shared())
}

fn options(max_batch_size: usize, max_chunks_per_pid: usize) -> IngestOptions {
    IngestOptions { max_batch_size, max_chunks_per_pid, logger: quiet().0, ..IngestOptions::default() }
}

fn with_clock(clock: &ManualClock) -> IngestOptions {
    IngestOptions { clock: clock.shared(), ..options(1000, 1000) }
}

/// `_Clock(start=100.0)`: wall 100 at monotonic 0.
fn clock100() -> ManualClock {
    ManualClock::new(100.0)
}

fn now(clock: &ManualClock) -> Option<f64> {
    use recog_live::clock::Clock as _;
    Some(clock.wall())
}

fn wait_for(received: &Received, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while received.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    !received.lock().unwrap().is_empty()
}

/// The wait for a chunk that never comes, then the pause.
fn advance_silence_past_turn_gap(ingest: &PerSpeakerIngest, clock: &ManualClock) {
    clock.advance(PCM_CHUNK_DURATION_S + SPEAKER_TURN_GAP + 0.1);
    ingest.tick(now(clock));
}

#[test]
fn five_chunks_over_a_capacity_of_three_enqueued_then_the_three_latest_seqs_remain() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, options(100, 3));
    for s in 1..=5 {
        #[allow(clippy::cast_precision_loss)]
        ingest.enqueue(timed("p1", s, s as f64, s as f64 + 0.1));
    }
    ingest.tick(Some(0.0));
    let batches = received.lock().unwrap();
    assert_eq!(batches.len(), 1);
    #[allow(clippy::cast_possible_truncation)]
    let seqs: Vec<i64> = batches[0].iter().map(|b| (b.chunk_start_ms / 1000.0) as i64).collect();
    assert_eq!(seqs, vec![3, 4, 5]);
    assert!(batches[0].iter().all(|b| b.pid == "p1"));
}

#[test]
fn max_batch_size_chunks_enqueued_when_ticking_then_one_full_batch_is_dispatched() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, options(4, 100));
    for s in 1..=4 {
        ingest.enqueue(chunk("p1", s));
    }
    ingest.tick(Some(0.0));
    let batches = received.lock().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].len(), 4);
}

#[test]
fn worker_running_with_a_long_interval_when_a_full_batch_arrives_then_the_wake_dispatches_it() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, IngestOptions { batch_interval_ms: 2000, ..options(3, 100) });
    ingest.start();
    for s in 1..=3 {
        ingest.enqueue(chunk("p1", s));
    }
    assert!(wait_for(&received, Duration::from_secs(1)), "batch should have fired via the wake event");
    assert_eq!(received.lock().unwrap()[0].len(), 3);
    ingest.stop(Duration::from_secs(2));
}

#[test]
fn worker_running_with_one_chunk_when_the_interval_passes_then_it_is_dispatched() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, IngestOptions { batch_interval_ms: 50, ..options(100, 100) });
    ingest.start();
    ingest.enqueue(chunk("p1", 1));
    assert!(wait_for(&received, Duration::from_secs(1)), "batch should have fired on timeout");
    assert_eq!(received.lock().unwrap()[0].len(), 1);
    ingest.stop(Duration::from_secs(2));
}

#[test]
fn chunks_out_of_seq_order_when_drained_then_they_come_in_seq_order() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, options(100, 100));
    ingest.enqueue(timed("p1", 3, 3.0, 3.1));
    ingest.enqueue(timed("p1", 1, 1.0, 1.1));
    ingest.enqueue(timed("p1", 2, 2.0, 2.1));
    ingest.tick(Some(0.0));
    let starts: Vec<f64> = received.lock().unwrap()[0].iter().map(|b| b.chunk_start_ms).collect();
    assert_eq!(starts, vec![1000.0, 2000.0, 3000.0]);
}

#[test]
fn chunk_of_an_old_generation_when_drained_then_nothing_is_dispatched() {
    let (cb, received) = collector();
    let generation = Arc::new(AtomicI64::new(0));
    let g = generation.clone();
    let ingest = PerSpeakerIngest::new(
        cb,
        IngestOptions { generation_getter: Some(Arc::new(move || g.load(Ordering::SeqCst))), ..options(100, 100) },
    );
    ingest.enqueue(chunk("p1", 1));
    generation.store(1, Ordering::SeqCst);
    ingest.tick(Some(0.0));
    assert!(received.lock().unwrap().is_empty());
}

#[test]
fn generation_bumped_while_enqueue_waited_for_the_lock_when_it_resumes_then_nothing_is_recorded() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let ingest = PerSpeakerIngest::new(
        Arc::new(|_| Ok(())),
        IngestOptions {
            generation_getter: Some(Arc::new(move || i64::from(c.fetch_add(1, Ordering::SeqCst) != 0))),
            ..options(100, 100)
        },
    );
    ingest.enqueue(second("p1", 1));
    assert!(ingest.buffered().is_empty());
    assert!(ingest.get_stats().per_pid.is_empty());
    assert!(ingest.refine_pids().is_empty());
    assert!(!ingest.pcm_ever_seen());
}

#[test]
fn chunks_of_two_pids_when_drain_is_called_then_buffers_are_empty_and_tick_dispatches_nothing() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, options(100, 100));
    for (pid, seq) in [("p1", 1), ("p1", 2), ("p2", 1), ("p2", 2), ("p2", 3)] {
        ingest.enqueue(chunk(pid, seq));
    }
    ingest.drain();
    assert!(ingest.buffered().is_empty());
    let stats = ingest.get_stats();
    assert_eq!(stats.last_chunk_ts, None);
    assert!(!stats.degraded);
    ingest.tick(Some(0.0));
    assert!(received.lock().unwrap().is_empty());
}

fn active() -> Option<recog_live::per_speaker::FlagGetter> {
    Some(Arc::new(|| true))
}

#[test]
fn meeting_active_and_silence_past_the_threshold_when_ticking_then_degraded() {
    let clock = clock100();
    let (cb, _received) = collector();
    let ingest = PerSpeakerIngest::new(
        cb,
        IngestOptions { meeting_active_getter: active(), clock: clock.shared(), ..options(100, 100) },
    );
    ingest.enqueue(chunk("p1", 1));
    clock.advance(PCM_SILENCE_WATCHDOG_S + 1.0);
    ingest.tick(now(&clock));
    assert!(ingest.degraded());
}

#[test]
fn meeting_inactive_and_silence_past_the_threshold_when_ticking_then_not_degraded() {
    let clock = clock100();
    let (cb, _received) = collector();
    let ingest = PerSpeakerIngest::new(
        cb,
        IngestOptions { meeting_active_getter: Some(Arc::new(|| false)), clock: clock.shared(), ..options(100, 100) },
    );
    ingest.enqueue(chunk("p1", 1));
    clock.advance(PCM_SILENCE_WATCHDOG_S + 5.0);
    ingest.tick(now(&clock));
    assert!(!ingest.degraded());
}

#[test]
fn degraded_ingest_when_a_new_chunk_arrives_then_it_recovers_and_says_so() {
    let clock = clock100();
    let (cb, _received) = collector();
    let (logger, captured) = quiet();
    let ingest = PerSpeakerIngest::new(
        cb,
        IngestOptions { meeting_active_getter: active(), clock: clock.shared(), logger, ..options(100, 100) },
    );
    ingest.enqueue(chunk("p1", 1));
    clock.advance(PCM_SILENCE_WATCHDOG_S + 1.0);
    ingest.tick(now(&clock));
    assert!(ingest.degraded());
    ingest.enqueue(chunk("p1", 2));
    assert!(!ingest.degraded());
    assert_eq!(
        captured.lines(),
        vec![
            "[PerSpeakerIngest] pcm silence watchdog fired (31.0s since last chunk); falling back to mixed-path",
            "[PerSpeakerIngest] pcm recovered; exiting degraded mode",
        ]
    );
}

#[test]
fn two_threads_enqueuing_at_once_when_both_finish_then_every_chunk_is_buffered() {
    let (cb, _received) = collector();
    let ingest = Arc::new(PerSpeakerIngest::new(cb, options(1000, 1000)));
    let threads: Vec<_> = ["p1", "p2"]
        .into_iter()
        .map(|pid| {
            let ingest = ingest.clone();
            std::thread::spawn(move || {
                for i in 0..50 {
                    ingest.enqueue(chunk(pid, 1 + i));
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let buffered = ingest.buffered();
    assert_eq!(buffered.values().sum::<usize>(), 100);
    assert_eq!(buffered["p1"], 50);
    assert_eq!(buffered["p2"], 50);
}

#[test]
fn int16le_bytes_when_drained_then_the_batch_carries_the_samples() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, options(100, 100));
    let pcm: Vec<u8> = [1i16, -1, 32767, -32768].iter().flat_map(|v| v.to_le_bytes()).collect();
    ingest.enqueue(PcmChunk { pcm, ..chunk("p1", 1) });
    ingest.tick(Some(0.0));
    let batches = received.lock().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].len(), 1);
    assert_eq!(batches[0][0].pcm, vec![1, -1, 32767, -32768]);
}

#[test]
fn nine_chunks_of_three_pids_with_batches_of_four_when_ticking_thrice_then_four_four_one() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, options(4, 100));
    for pid in ["pa", "pb", "pc"] {
        for s in 1..=3 {
            ingest.enqueue(chunk(pid, s));
        }
    }
    for _ in 0..3 {
        ingest.tick(Some(0.0));
    }
    let sizes: Vec<usize> = received.lock().unwrap().iter().map(Vec::len).collect();
    assert_eq!(sizes, vec![4, 4, 1]);
}

#[test]
fn meeting_active_and_no_pcm_ever_when_the_threshold_passes_then_degraded() {
    let clock = clock100();
    let (logger, captured) = quiet();
    let ingest = PerSpeakerIngest::new(
        Arc::new(|_| Ok(())),
        IngestOptions { meeting_active_getter: active(), clock: clock.shared(), logger, ..options(100, 100) },
    );
    ingest.tick(now(&clock));
    assert!(!ingest.degraded());
    clock.advance(PCM_SILENCE_WATCHDOG_S + 1.0);
    ingest.tick(now(&clock));
    assert!(ingest.degraded());
    assert!(captured.text().contains("31.0s since meeting start with no pcm ever"));
}

#[test]
fn generation_bumped_after_a_drain_when_reading_last_drain_generation_then_the_drain_time_value_stays() {
    let (cb, received) = collector();
    let generation = Arc::new(AtomicI64::new(5));
    let g = generation.clone();
    let ingest = PerSpeakerIngest::new(
        cb,
        IngestOptions { generation_getter: Some(Arc::new(move || g.load(Ordering::SeqCst))), ..options(100, 100) },
    );
    ingest.enqueue(chunk("p1", 1));
    ingest.tick(Some(0.0));
    assert_eq!(received.lock().unwrap().len(), 1);
    assert_eq!(ingest.last_drain_generation(), Some(5));
    generation.store(6, Ordering::SeqCst);
    assert_eq!(ingest.last_drain_generation(), Some(5));
    ingest.drain();
    assert_eq!(ingest.last_drain_generation(), Some(5));
}

#[test]
fn enqueue_drain_enqueue_when_reading_pcm_ever_seen_then_false_true_false_true() {
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), options(100, 100));
    assert!(!ingest.pcm_ever_seen());
    ingest.enqueue(chunk("p1", 1));
    assert!(ingest.pcm_ever_seen());
    ingest.drain();
    assert!(!ingest.pcm_ever_seen());
    ingest.enqueue(chunk("p1", 2));
    assert!(ingest.pcm_ever_seen());
}

#[test]
fn started_worker_when_stopped_then_the_thread_is_gone() {
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), IngestOptions { batch_interval_ms: 20, ..options(8, 24) });
    ingest.start();
    assert!(ingest.is_running());
    ingest.stop(Duration::from_secs(1));
    assert!(!ingest.is_running());
}

#[test]
fn thirty_one_second_chunks_when_enqueued_then_the_ring_holds_the_capacity_and_the_clock_counts_all() {
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), options(1000, 1000));
    for s in 1..=30 {
        ingest.enqueue(second("p1", s));
    }
    let cap_seconds = PCM_REFINE_WINDOW_S + PCM_CHUNK_DURATION_S + 3.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cap_samples = (cap_seconds * f64::from(SR)) as usize;
    let total: usize = ingest.refine_state("p1").unwrap().ring.iter().map(|(n, _)| n).sum();
    assert!(total <= cap_samples);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let floor = ((cap_seconds - 1.0) * f64::from(SR)) as usize;
    assert!(total >= floor);
    assert!((ingest.get_pid_audio_ms("p1") - 30_000.0).abs() < 1e-9);
}

#[test]
fn two_pids_with_different_audio_when_reading_their_clocks_then_each_counts_its_own() {
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), options(1000, 1000));
    assert_eq!(ingest.get_pid_audio_ms("p1"), 0.0);
    for s in 1..=5 {
        ingest.enqueue(second("p1", s));
    }
    for s in 1..=3 {
        ingest.enqueue(second("p2", s));
    }
    assert!((ingest.get_pid_audio_ms("p1") - 5000.0).abs() < 1e-9);
    assert!((ingest.get_pid_audio_ms("p2") - 3000.0).abs() < 1e-9);
    assert_eq!(ingest.get_pid_audio_ms("never_seen"), 0.0);
}

#[test]
fn production_payloads_when_enqueued_then_the_overlap_is_stripped_from_the_second_on() {
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), options(1000, 1000));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let payload = (PCM_CHUNK_PAYLOAD_S * f64::from(SR)) as usize;
    #[allow(clippy::cast_possible_truncation)]
    let overlap = (PCM_CHUNK_OVERLAP_MS * u64::from(SR) / 1000) as usize;
    let stride = payload - overlap;
    for seq in 1..=3 {
        ingest.enqueue(PcmChunk { pcm: vec![0; 2 * payload], ..chunk("p1", seq) });
    }
    let expected_ms = (PCM_CHUNK_PAYLOAD_S + 2.0 * PCM_CHUNK_DURATION_S) * 1000.0;
    assert!((ingest.get_pid_audio_ms("p1") - expected_ms).abs() < 1e-6);
    let ring = ingest.refine_state("p1").unwrap().ring;
    assert_eq!(ring.iter().map(|(n, _)| *n).collect::<Vec<_>>(), vec![payload, stride, stride]);
    assert!((ring[0].1 - PCM_CHUNK_PAYLOAD_S * 1000.0).abs() < 1e-6);
    assert!((ring[1].1 - (PCM_CHUNK_PAYLOAD_S + PCM_CHUNK_DURATION_S) * 1000.0).abs() < 1e-6);
    assert!((ring[2].1 - expected_ms).abs() < 1e-6);
}

#[test]
fn populated_refine_state_when_drained_then_every_counter_is_gone() {
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), options(1000, 1000));
    ingest.enqueue(second("p1", 1));
    assert!(ingest.get_pid_audio_ms("p1") > 0.0);
    ingest.drain();
    assert!(ingest.refine_pids().is_empty());
    assert_eq!(ingest.refine_state("p1"), None);
    assert_eq!(ingest.get_pid_audio_ms("p1"), 0.0);
}

#[test]
fn five_seconds_then_a_turn_gap_when_asking_for_a_candidate_then_the_whole_window_comes_once() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    for s in 1..=5 {
        ingest.enqueue(second("p1", s));
    }
    advance_silence_past_turn_gap(&ingest, &clock);
    let task = ingest.get_refine_candidate("p1").unwrap();
    assert_eq!(task.source, recog_live::refine::RefineSource::Participant("p1".into()));
    assert_eq!(task.pcm_samples.len(), 5 * SR as usize);
    assert_eq!(task.offset_base_ms, 0.0);
    assert_eq!(task.submitted_at, now(&clock).unwrap());
    assert_eq!(ingest.refine_state("p1").unwrap().watermark_ms, Some(5000.0));
    assert!(ingest.get_refine_candidate("p1").is_none());
}

#[test]
fn chunks_a_tick_late_mid_turn_when_ticking_then_the_turn_is_cut_only_after_they_stop() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    #[allow(clippy::cast_precision_loss)]
    let interval = PCM_BATCH_INTERVAL_MS as f64 / 1000.0;
    let tick_for = |seconds: f64| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        for _ in 0..(seconds / interval).round() as usize {
            clock.advance(interval);
            ingest.tick(now(&clock));
            assert!(ingest.get_refine_candidate("p1").is_none());
        }
    };
    for seq in 1..=3 {
        ingest.enqueue(stride(seq, SPEECH));
        ingest.tick(now(&clock));
        if seq < 3 {
            tick_for(PCM_CHUNK_DURATION_S + interval);
        }
    }
    tick_for(PCM_CHUNK_DURATION_S + SPEAKER_TURN_GAP - interval);
    clock.advance(interval + 0.001);
    ingest.tick(now(&clock));
    assert_eq!(ingest.get_refine_candidate("p1").unwrap().pcm_samples.len(), 9 * SR as usize);
}

#[test]
fn a_tick_held_up_past_the_pause_when_the_next_one_runs_then_the_whole_wait_counts() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    ingest.enqueue(stride(1, SPEECH));
    ingest.tick(now(&clock));
    clock.advance(PCM_CHUNK_DURATION_S + SPEAKER_TURN_GAP);
    ingest.tick(now(&clock));
    assert!(ingest.get_refine_candidate("p1").is_some());
}

#[test]
fn a_pause_heard_in_the_samples_when_chunks_keep_coming_then_the_turn_is_taken_with_it() {
    let (_ingest, taken) = windows(&[SPEECH, SPEECH, SILENCE, SPEECH]);
    assert_eq!(taken, [(0.0, 9.0)]);
}

#[test]
fn quiet_with_speech_after_it_when_no_chunk_ends_in_a_full_pause_then_the_turn_goes_on() {
    let ends_quiet: &[(f64, i16)] = &[(1.0, 3000), (2.0, 0)];
    let starts_quiet: &[(f64, i16)] = &[(1.0, 0), (2.0, 3000)];
    assert_eq!(windows(&[ends_quiet, starts_quiet, SPEECH]).1, []);
    assert_eq!(windows(&[ends_quiet, SILENCE, SPEECH]).1, [(0.0, 6.0)]);
}

#[test]
fn silence_alone_when_chunks_keep_coming_or_the_meeting_ends_then_no_window() {
    let (ingest, taken) = windows(&[SILENCE; 9]);
    assert_eq!(taken, []);
    assert!(ingest.take_unrefined_speech().is_empty());
}

#[test]
fn a_turn_longer_than_a_window_when_it_has_a_short_pause_then_it_is_cut_there_and_goes_on_from_there() {
    let before: &[(f64, i16)] = &[(2.8, 3000), (0.2, 0)];
    let after: &[(f64, i16)] = &[(0.2, 0), (2.8, 3000)];
    // the pause is at 12 s, the window fills at 18 s
    let (ingest, taken) = windows(&[SPEECH, SPEECH, SPEECH, before, after, SPEECH, SPEECH]);
    assert_eq!(taken, [(0.0, 12.0)]);
    assert_eq!(ingest.take_unrefined_speech().iter().map(span).collect::<Vec<_>>(), [(12.0, 21.0)]);
}

#[test]
fn a_chunk_that_would_overfill_the_window_when_it_comes_then_the_turn_is_cut_before_it() {
    let two: &[(f64, i16)] = &[(2.0, 3000)];
    for four in [&[(4.0, 3000)], &[(4.0, 0)]] {
        // 17 s wait when four more come
        let (_ingest, taken) = windows(&[SPEECH, SPEECH, SPEECH, SPEECH, SPEECH, two, four]);
        assert_eq!(taken, [(0.0, 17.0)]);
    }
    let (ingest, taken) = windows(&[&[(8.0, 3000)], &[(13.0, 3000)]]);
    assert_eq!(taken, [(0.0, 8.0)]);
    assert_eq!(ingest.take_unrefined_speech().iter().map(span).collect::<Vec<_>>(), [(8.0, 21.0)]);
}

#[test]
fn a_backlog_with_speech_right_after_the_window_when_cut_then_the_quieter_boundary_is_taken() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    let half_quiet: &[(f64, i16)] = &[(2.5, 3000), (0.5, 0)];
    let less_quiet: &[(f64, i16)] = &[(2.7, 3000), (0.3, 0)];
    for (seq, pieces) in (1..).zip([SPEECH, SPEECH, SPEECH, SPEECH, half_quiet, less_quiet, SPEECH]) {
        ingest.enqueue(stride(seq, pieces));
    }
    ingest.tick(now(&clock));
    assert_eq!(ingest.get_refine_candidate("p1").as_ref().map(span), Some((0.0, 15.0)));
}

#[test]
fn a_turn_longer_than_a_window_when_its_only_pause_is_early_then_the_window_keeps_its_context() {
    let before: &[(f64, i16)] = &[(2.5, 3000), (0.5, 0)];
    let (_ingest, taken) = windows(&[SPEECH, before, SPEECH, SPEECH, SPEECH, SPEECH, SPEECH]);
    assert_eq!(taken, [(0.0, 18.0)]);
}

#[test]
fn unknown_pid_or_everything_refined_when_asking_for_a_candidate_then_none() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    assert!(ingest.get_refine_candidate("never_seen").is_none());
    ingest.enqueue(second("p1", 1));
    advance_silence_past_turn_gap(&ingest, &clock);
    assert!(ingest.get_refine_candidate("p1").is_some());
    for _ in 0..3 {
        ingest.tick(now(&clock));
    }
    assert!(ingest.get_refine_candidate("p1").is_none());
}

#[test]
fn speech_under_the_monolog_cap_without_a_gap_when_a_meeting_ends_then_only_the_boundary_takes_it() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    for s in 1..=3 {
        ingest.enqueue(second("p1", s));
    }
    ingest.tick(now(&clock));
    assert!(ingest.get_refine_candidate("p1").is_none());
    let tasks = ingest.take_unrefined_speech();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].pcm_samples.len(), 3 * SR as usize);
    assert_eq!(ingest.refine_state("p1").unwrap().watermark_ms, Some(3000.0));
    assert!(ingest.take_unrefined_speech().is_empty());
}

#[test]
fn a_candidate_taken_when_asking_again_without_new_audio_then_none() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    for s in 1..=3 {
        ingest.enqueue(second("p1", s));
    }
    advance_silence_past_turn_gap(&ingest, &clock);
    assert!(ingest.get_refine_candidate("p1").is_some());
    assert!(ingest.get_refine_candidate("p1").is_none());
}

#[test]
fn a_backlog_drained_at_once_when_asking_for_candidates_then_no_window_is_too_long_and_none_is_lost() {
    let clock = clock100();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), with_clock(&clock));
    for s in 1..=26 {
        ingest.enqueue(second("p1", s));
    }
    ingest.tick(now(&clock));
    assert_eq!(ingest.get_refine_candidate("p1").as_ref().map(span), Some((0.0, 18.0)));
    assert!(ingest.get_refine_candidate("p1").is_none());
    assert_eq!(ingest.take_unrefined_speech().iter().map(span).collect::<Vec<_>>(), [(18.0, 26.0)]);
}

#[test]
fn asr_unavailable_when_ticking_then_nothing_is_drained_until_it_returns() {
    let (cb, received) = collector();
    let available = Arc::new(AtomicBool::new(false));
    let a = available.clone();
    let ingest = PerSpeakerIngest::new(
        cb,
        IngestOptions {
            meeting_active_getter: active(),
            asr_available_getter: Some(Arc::new(move || a.load(Ordering::SeqCst))),
            logger: quiet().0,
            ..IngestOptions::default()
        },
    );
    ingest.enqueue(chunk("p1", 0));
    ingest.tick(None);
    assert!(received.lock().unwrap().is_empty());
    available.store(true, Ordering::SeqCst);
    ingest.tick(None);
    let batches = received.lock().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].len(), 1);
    assert_eq!(batches[0][0].pid, "p1");
}

#[test]
fn callback_finding_asr_unavailable_when_ticking_again_then_the_same_batch_is_dispatched() {
    let calls: Received = Arc::default();
    let fail_first = Arc::new(AtomicBool::new(true));
    let sink = calls.clone();
    let (logger, captured) = quiet();
    let ingest = PerSpeakerIngest::new(
        Arc::new(move |batch: &[BatchedChunk]| {
            sink.lock().unwrap().push(batch.to_vec());
            if fail_first.swap(false, Ordering::SeqCst) { Err(AsrError::TemporarilyUnavailable) } else { Ok(()) }
        }),
        IngestOptions { meeting_active_getter: active(), logger, ..IngestOptions::default() },
    );
    ingest.enqueue(chunk("p1", 0));
    ingest.tick(None);
    ingest.tick(None);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], calls[1]);
    assert_eq!(captured.lines(), vec!["[PerSpeakerIngest] ASR unavailable — holding batch for retry"]);
}

#[test]
fn a_batch_held_for_a_retry_when_its_turn_has_ended_then_it_is_refined_only_after_its_first_pass() {
    let fail_first = Arc::new(AtomicBool::new(true));
    let clock = clock100();
    let ingest =
        PerSpeakerIngest::new(
            Arc::new(move |_: &[BatchedChunk]| {
                if fail_first.swap(false, Ordering::SeqCst) { Err(AsrError::TemporarilyUnavailable) } else { Ok(()) }
            }),
            with_clock(&clock),
        );
    ingest.enqueue(stride(1, SPEECH));
    ingest.enqueue(stride(2, SILENCE));
    ingest.tick(now(&clock));
    assert!(ingest.get_refine_candidate("p1").is_none(), "its rows are not written yet");
    ingest.tick(now(&clock));
    assert_eq!(ingest.get_refine_candidate("p1").as_ref().map(span), Some((0.0, 6.0)));
}

#[test]
fn no_asr_available_getter_when_ticking_then_drain_works_as_before() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(
        cb,
        IngestOptions { meeting_active_getter: active(), logger: quiet().0, ..IngestOptions::default() },
    );
    ingest.enqueue(chunk("p1", 0));
    ingest.tick(None);
    assert_eq!(received.lock().unwrap().len(), 1);
}

#[test]
fn early_participant_with_high_seq_and_late_one_from_zero_when_draining_then_the_oldest_audio_goes_first() {
    let (cb, received) = collector();
    let ingest = PerSpeakerIngest::new(cb, options(2, 100));
    ingest.enqueue(timed("early", 700, 10.0, 13.0));
    ingest.enqueue(timed("early", 701, 13.0, 16.0));
    ingest.enqueue(timed("late", 0, 14.0, 17.0));
    ingest.enqueue(timed("late", 1, 17.0, 20.0));
    ingest.tick(Some(0.0));
    let first: Vec<(String, f64)> =
        received.lock().unwrap()[0].iter().map(|b| (b.pid.clone(), b.chunk_start_ms)).collect();
    assert_eq!(first, vec![("early".to_owned(), 10_000.0), ("early".to_owned(), 13_000.0)]);
}

#[test]
fn queue_holding_two_when_a_third_chunk_arrives_then_the_drop_is_reported() {
    let (logger, captured) = quiet();
    let ingest = PerSpeakerIngest::new(Arc::new(|_| Ok(())), IngestOptions { logger, ..options(100, 2) });
    for s in 0..3 {
        ingest.enqueue(chunk("p1", s));
    }
    assert_eq!(captured.lines(), vec!["[PerSpeakerIngest] ASR is behind: dropped 1 oldest pcm chunk(s) of Alice"]);
}

#[test]
fn callback_failing_otherwise_when_ticking_then_the_error_is_logged_and_the_batch_is_not_held() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let (logger, captured) = quiet();
    let ingest = PerSpeakerIngest::new(
        Arc::new(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
            Err(AsrError::Failed("boom".into()))
        }),
        IngestOptions { logger, ..options(100, 100) },
    );
    ingest.enqueue(chunk("p1", 0));
    assert_eq!(ingest.tick(Some(0.0)).len(), 1);
    assert!(ingest.tick(Some(0.0)).is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(captured.lines(), vec!["[PerSpeakerIngest] transcribe callback raised: boom"]);
}
