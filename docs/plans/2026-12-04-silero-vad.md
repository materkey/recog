# Silero VAD chunk gate Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Decide "speech or silence" for each microphone and system-audio chunk with Silero VAD instead of whole-chunk RMS.

**Architecture:** A new workspace crate `crates/silero-vad` ports the Silero VAD v6.3 16 kHz forward pass to safe Rust with the official weights embedded, and returns one speech probability per 512-sample frame. `recog-live` gets a `SpeechDetector` trait, injected into `Live::new`, that turns a chunk into a `SpeechMap` (one speech flag per 32 ms frame plus the measured rule: at least 3 frames with p ≥ 0.5); its test fake keeps the RMS semantics the synthetic test signals were built for. The map is computed at most once per chunk, only when something reads it, and serves the WAV write, recognition and the capture-refine pause detector.

**Tech Stack:** Rust 2024, serde_json (safetensors header), onnxruntime + numpy (reference generator only, not a build dependency).

**Spec:** `docs/plans/2026-12-04-silero-vad-design.md`

## Global Constraints

- No ONNX Runtime, no `unsafe` (`#![forbid(unsafe_code)]`), no new crates.io dependency beyond what the workspace already locks (serde_json).
- Weights: `silero_vad_16k.safetensors` from Silero VAD v6.3, sha256 `64cf7fecff23d5f1c4053940a94290b21959efae78b32b6e535f69758591797d`, with Silero Team's MIT license beside them; the license ships in every release beside `crates/speexdsp-aec/LICENSE`, since the weights are compiled into `bin/recog`.
- Frame: 512 samples + 64 samples of context; state (h, c, context) fresh on every call; only whole frames are scored.
- Rule: a chunk is speech when at least `3` frames have probability `>= 0.5`, counted anywhere in the chunk.
- Parity: per-frame probabilities within `1e-4` of onnxruntime on the official `silero_vad_16k_op15.onnx` (sha256 `59892301a48e373121ff29ef512598b4e5ff7ebba1a461e05d490fb3c21b354b`).
- Unchanged: `pcm_is_silent` (per-speaker PCM); the PCM-primary bypass of the WAV skip; no filtering of recognized text. The 100 ms pause detection of `capture_refine` keeps its RMS test and adds one way to count as speech: a 100 ms frame of a chunk judged speech also counts as speech when one of the chunk's Silero frames overlapping it does. Otherwise a quiet phrase (its 100 ms frames below RMS 0.005: all of them in 22 of the 172 rescued chunks of 3–4 Dec, all but 4 of 25 in a typical one) looks like a pause, and its rows are refined chunk by chunk, cut mid-phrase. Loud speech keeps today's pauses.
- Quality gate (`docs/quality.md`, `crates/<crate>/src/**` is measured): every new or changed function stays at cyclomatic and cognitive complexity ≤ 10 and CRAP ≤ 10. The port is split into small functions (one conv output/tap, one conv layer, STFT magnitudes, one LSTM step, header parse, tensor lookup), dot products as iterator `zip`/`sum`, no nested index loops in one function.
- Public repository: no meeting audio, host names or personal paths in files or commits; the test clip comes from Silero's own repository.
- Tests named given–when–then.

## Review Focus

- A chunk under 3 frames (1536 samples; live chunks are always `chunk_duration` long, so only replay or a custom `chunk_duration` gives one): it can never reach the rule, so it is silence; it must not panic.
- The mic muted in a conference: the detector's answer must not override `muted` (a muted chunk stays rowless even if it holds speech).
- A system chunk while PCM is primary: written to `audio_system.wav` whatever the detector says (continuous timeline for PCM offsets).
- A chunk retried after ASR was unavailable (`is_retry`): the gate decision is recomputed and must not write the WAV a second time.
- Silero weights that fail to parse (a corrupted build): `recog live` exits with the error instead of running with no gate.
- A quiet chunk the detector calls speech gets a refinable row: the capture-refine pause detector must count its speech frames as speech, so consecutive quiet rows are refined together at the next pause, not one by one.
- A system chunk while PCM is primary: the detector is not asked at all (its answer would be unused).

---

### Task 1: `crates/silero-vad`, the forward pass with embedded weights

**Files:**
- Create: `crates/silero-vad/Cargo.toml` (`license = "MIT"`, `publish = false`, dependency `serde_json` from the workspace lock)
- Create: `crates/silero-vad/src/lib.rs`
- Create: `crates/silero-vad/assets/silero_vad_16k.safetensors` (copied from the v6.3 release, sha256 above)
- Create: `crates/silero-vad/assets/LICENSE-silero` (Silero Team's MIT text, as downloaded)
- Create: `crates/silero-vad/README.md` (what is ported, where the weights and the test clip come from, how to regenerate the reference)
- Create: `crates/silero-vad/tests/parity.rs`
- Create: `crates/silero-vad/tests/fixtures/clip.i16` (3 s = 48 000 samples, raw little-endian int16, samples 96 000..144 000 (6.0–9.0 s) of `tests/data/test.wav` of snakers4/silero-vad v6.3, 16 kHz mono; onnxruntime gives 25 of its 93 frames p ≥ 0.5, the rest below)
- Create: `crates/silero-vad/tests/fixtures/reference.json` (`{"source": "...", "probabilities": [...]}`, 93 values)
- Create: `crates/silero-vad/tests/fixtures/make_reference.py` (onnxruntime run that wrote `reference.json`, same framing as the crate)
- Modify: `Cargo.toml` (workspace `members`)
- Modify: `scripts/release.py:62-74` (archive `resources`: `"crates/silero-vad/assets/LICENSE-silero"` after `"crates/speexdsp-aec/LICENSE"`)
- Modify: `crates/recog-install/src/distribution.rs:48` (`RESOURCES: [&str; 11]` with the same path), its Linux test `RELEASE_FILES: [&str; 14]` (`:206`) and an `assert_eq!` on the installed Silero license beside the speexdsp one (`:242`)
- Modify: `crates/recog-live/tests/archive_setup.rs:13` (`RELEASE_FILES: [&str; 13]` with the path)
- No change: the DMG (`scripts/build_macos_dmg.py` `unpack` extracts the whole archive into `Resources/recog`), the Linux packages (`nfpm.yaml` takes `recog/` as a tree) and the Homebrew formula (`Dir["*"]`) carry what the archive carries.

**Interfaces:**
- Produces: `silero_vad::SileroVad` with `pub fn load() -> Result<SileroVad, String>` (parses the embedded weights; Err names the tensor or header problem) and `pub fn frame_probabilities(&self, samples: &[f32]) -> Vec<f32>` (`&self`, fresh state per call, `samples.len() / 512` values); `pub const FRAME_SAMPLES: usize = 512`. `SileroVad` is `Send + Sync`.

- [ ] **Step 1: Write the failing tests** in `tests/parity.rs`:

```rust
#[test]
fn the_reference_clip_when_scored_then_every_frame_matches_onnxruntime_within_1e_4() {
    let vad = SileroVad::load().unwrap();
    let probs = vad.frame_probabilities(&clip());           // clip(): i16 / 32768.0
    let reference = reference();                             // reference.json "probabilities"
    assert_eq!(probs.len(), 93);
    assert_eq!(probs.len(), reference.len());
    let worst = probs.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(worst <= 1e-4, "worst difference {worst}");
    // 25 frames ≥ 0.5 in onnxruntime: enough for the rule, so a port stuck at "silence" fails here
    assert!(reference.iter().filter(|p| **p >= 0.5).count() >= 3 && reference.iter().any(|p| *p < 0.5));
}

#[test]
fn the_same_clip_scored_twice_then_the_same_probabilities() { /* fresh state per call */ }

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
```

Unit tests in `src/lib.rs` for the parser: a header length past the end of the bytes, a missing tensor, a tensor of the wrong shape and a non-`F32` dtype each give `Err` naming it.

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p silero-vad`
Expected: compile error, `SileroVad` not found.

- [ ] **Step 3: Cut the clip and write the reference**

`make_reference.py <test.wav> <out_dir>` (run with an interpreter that has onnxruntime and numpy, `-I`): cuts samples 96 000..144 000, writes `clip.i16` and `reference.json` with probabilities rounded to 6 decimals, scoring with state `zeros((2,1,128))`, context `zeros(64)`, input `concat(context, frame)`, next context = last 64 samples of that input, whole frames only.

- [ ] **Step 4: Implement `SileroVad`**

Header: 8-byte LE length, JSON map `name -> {dtype, shape, data_offsets}`, data after the header. Expected tensors and shapes: `stft_conv.weight [258,1,256]`, `conv1.weight [128,129,3]` + bias `[128]`, `conv2.weight [64,128,3]` + `[64]`, `conv3.weight [64,64,3]` + `[64]`, `conv4.weight [128,64,3]` + `[128]`, `lstm_cell.weight_ih [512,128]`, `lstm_cell.weight_hh [512,128]`, `lstm_cell.bias_ih [512]`, `lstm_cell.bias_hh [512]`, `final_conv.weight [1,128,1]`, `final_conv.bias [1]`. One frame (`x` = 64 context + 512 samples):

```text
x640 = x ++ reverse(x[511..575])          # reflect pad 64 on the right: x[574], x[573], …, x[511]
s    = conv1d(x640, stft_conv, stride 128, no padding)   # [258, 4]
mag  = sqrt(s[0..129]^2 + s[129..258]^2)                 # [129, 4]
e    = relu(conv1(mag, stride 1, pad 1))                 # [128, 4]
e    = relu(conv2(e,   stride 2, pad 1))                 # [64, 2]
e    = relu(conv3(e,   stride 2, pad 1))                 # [64, 1]
e    = relu(conv4(e,   stride 1, pad 1))[:, 0]           # [128]
g    = W_ih·e + b_ih + W_hh·h + b_hh                     # gates i, f, g, o in that order
c    = σ(f)·c + σ(i)·tanh(g);  h = σ(o)·tanh(c)
p    = σ(final_conv · relu(h) + final_bias)
```

- [ ] **Step 5: Run the tests**

Run: `cargo test -p silero-vad && cargo clippy -p silero-vad --all-targets -- -D warnings`
Expected: PASS, no warnings. The release-list tests (`distribution.rs` tests, `archive_setup.rs`) are Linux-only: they run in the Linux pre-push check.

Then the quality gate, with the interpreter `scripts/check.sh` picks (`RECOG_CHECK_PYTHON`, else the checkout's leftover `venv-gigaam/bin/python`, else `python3`; it needs `deploy/python/requirements-quality.txt`, plus `cargo-llvm-cov` with `llvm-tools-preview`):
Run: `"$PY" scripts/quality.py --base origin/main --output .local/quality`
Expected: the gate passes; no function of `crates/silero-vad/src` over CRAP 10 or complexity 10. On the Mac a failure only in functions outside the changed files, with delta 0, is acceptable: name them in the report.

- [ ] **Step 6: Commit** `crates/silero-vad`, `Cargo.toml`, `Cargo.lock`, `scripts/release.py`, `crates/recog-install/src/distribution.rs`, `crates/recog-live/tests/archive_setup.rs`: "Port Silero VAD to Rust".

### Task 2: Gate live chunks on speech

**Files:**
- Modify: `crates/recog-live/Cargo.toml` (dependency `silero-vad = { path = "../silero-vad" }`)
- Modify: `crates/recog-live/src/live/parts.rs` (trait `SpeechDetector`)
- Create: `crates/recog-live/src/live/speech.rs` (`SpeechMap`, `SileroSpeech`, the rule's constants)
- Modify: `crates/recog-live/src/live/mod.rs` (`pub mod speech`, re-export `SpeechDetector`)
- Modify: `crates/recog-live/src/live/transcriber.rs:233` (`Live::new`), `:1179-1196` (`append_capture_audio`), `:1546-1650` (`process_audio_chunk`, `recognize_capture`, `next_chunk`, `write_chunk_audio`), `:2226` (`NextChunk`)
- Modify: `crates/recog-live/src/live/capture_refine.rs:28-67` (`append`, `append_audio` take a speech query over the new samples)
- Modify: `crates/recog-live/src/cli/mod.rs:270-290,331` (`SileroSpeech::load()?` for live and for `ReplaySettings`)
- Modify: `crates/recog-live/src/live/replay.rs:237-252,459` (`ReplaySettings.speech`, passed to `Live::new`)
- Modify: `crates/recog-live/tests/live_support/mod.rs` (`FakeSpeech`, `Rig.speech`), `tests/live_loop.rs:531`, `tests/replay.rs:179,223`
- Modify: `CLAUDE.md` (the "Silent chunks" bullet, the `live/capture_refine.rs` bullet, Module Organization), `docs/repository-layout.md:13`, `CHANGELOG.md` (2026-12-04, Changed)

**Interfaces:**
- Consumes: `silero_vad::SileroVad::{load, frame_probabilities}`.
- Produces, public as `recog_live::live::speech::*` (Task 3's harness calls the shipped rule):
  - `pub struct SpeechMap` with `pub fn new(frame_samples: usize, frames: Vec<bool>) -> SpeechMap`, `pub fn from_probabilities(probabilities: &[f32]) -> SpeechMap` (frames of `silero_vad::FRAME_SAMPLES`, flag = `p >= SPEECH_PROBABILITY`), `pub fn is_speech(&self) -> bool` (at least `MIN_SPEECH_FRAMES` flags set, anywhere) and `pub fn heard_in(&self, samples: std::ops::Range<usize>) -> bool` (`is_speech()` and a set flag whose frame overlaps the range of chunk samples);
  - `pub const SPEECH_PROBABILITY: f32 = 0.5`, `pub const MIN_SPEECH_FRAMES: usize = 3`;
  - `pub struct SileroSpeech` with `pub fn load() -> Result<Arc<SileroSpeech>, String>`;
  - `pub trait SpeechDetector: Send + Sync { fn speech(&self, chunk: &[f32]) -> SpeechMap; }` in `parts.rs`;
  - `Live::new(opts, env, asr, speech: Arc<dyn SpeechDetector>, mic_capture, system_capture)`; `ReplaySettings { speech: Arc<dyn SpeechDetector>, .. }`.
- Internal: `NextChunk { .., speech: std::cell::OnceCell<SpeechMap> }` read through `Live::speech_of(&self, next: &NextChunk) -> &SpeechMap` (`get_or_init` with the detector); `CaptureRefine::append` / `append_audio` get the new samples' offset in the chunk (`chunk.len() - new.len()`) and a `heard: &dyn Fn(Range<usize>) -> bool` over chunk samples, called only for a frame that is neither muted nor loud; `capture_segment` already has the `NextChunk`, so `append_capture_audio` takes it in place of its samples.

- [ ] **Step 1: Write the failing tests**

`speech.rs` unit tests:

```rust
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
    // include_bytes!("../../../silero-vad/tests/fixtures/clip.i16"), i16 LE / 32768.0
    assert!(SileroSpeech::load().unwrap().speech(&clip()).is_speech());
}
```

`live_support`: `FakeSpeech` by default gives the old gate: no flag when `rms_f32(chunk) < VAD_RMS_THRESHOLD`, else one flag per 512 samples, set where that frame's RMS reaches the threshold; after `rig.speech.answer(Some(b))` every flag is `b`. It counts calls. `quiet(seconds)`: the `speech` square wave at amplitude 0.002 (RMS 0.002). Existing rig tests keep their meaning unchanged. New `live_loop.rs` / `live_pcm.rs` tests:

```rust
#[test]
fn a_quiet_microphone_chunk_the_detector_hears_as_speech_when_processed_then_transcribed_and_written() {
    // rms 0.002 (below 0.005), speech.answer(Some(true)), asr.says("тихо сказал")
    // then: one row "тихо сказал", audio_mic.wav offset recorded
}

#[test]
fn a_loud_chunk_the_detector_calls_silence_when_processed_then_neither_transcribed_nor_written() {
    // speech(3.0), speech.answer(Some(false)) → no ASR call, no row, no WAV offset
}

#[test]
fn microphone_chunks_when_processed_then_the_detector_is_asked_once_each() {
    // three speech(3.0) chunks → speech.calls() == 3
}

#[test]
fn a_system_chunk_while_pcm_is_primary_when_processed_then_written_without_asking_the_detector() {
    // live_pcm.rs, setup of healthy_pcm_processing_system_audio_skips_its_asr_but_writes_even_silence;
    // answer(Some(false)) → audio_system.wav grows by the chunk, speech.calls() == 0
}

#[test]
fn two_quiet_microphone_chunks_the_detector_hears_as_speech_when_a_pause_follows_then_one_refine_covers_both_rows() {
    // mic_rig, queued_worker; answer(Some(true)), asr.says two phrases; quiet(3.0) at T0 and T0 + 2.5
    // → worker.queued() == 0
    // answer(Some(false)); silence(3.0) at T0 + 5.0 and T0 + 7.5
    // → worker.queued() == 1, take_queued() target.segments.len() == 2
}
```

- [ ] **Step 2: Run and see them fail**

Run: `cargo test -p recog-live --lib live::speech && cargo test -p recog-live --test live_loop`
Expected: compile errors (`SpeechDetector`, `SpeechMap`, `Rig.speech` missing).

- [ ] **Step 3: Implement**

- `SileroSpeech::load()` maps `SileroVad::load()`'s error to `"Silero VAD: <error>"`; `speech(&self, chunk)` = `SpeechMap::from_probabilities(&self.vad.frame_probabilities(chunk))`.
- `process_audio_chunk` no longer computes `rms_f32`. `write_chunk_audio` skips the write when `!pcm_primary(..) && !self.speech_of(next).is_speech()` (in that order, so PCM-primary chunks never ask); `recognize_capture` returns `capture_without_row` when `muted || !self.speech_of(next).is_speech()`. A retry is a new `NextChunk` and asks again (fresh state, same answer). `VAD_RMS_THRESHOLD`'s doc in `config.rs` says it now gates per-speaker PCM and the refine pauses.
- `CaptureRefine::append_audio`: a 100 ms frame counts as silence when `muted || (rms < VAD_RMS_THRESHOLD && !heard(offset + frame range))`, else as speech; `append_capture_audio` passes `|r| self.speech_of(next).heard_in(r)`.
- `cli/mod.rs`: `let speech = SileroSpeech::load()?;` before `Live::new`, so a load failure ends `recog live` with the message and a non-zero exit; `run_replay` prints the error and returns 1 the same way.
- `tests/replay.rs`: a local `struct Loud;` with RMS semantics for the frozen fixture (its synthetic signals are not speech).

- [ ] **Step 4: Run the crate's tests and the workspace's**

Run: `cargo test -p recog-live && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`
Expected: PASS.

Run: `"$PY" scripts/quality.py --base origin/main --output .local/quality` (interpreter as in Task 1 Step 5)
Expected: the gate passes, `process_audio_chunk`, `next_chunk` and `append_audio` included; on the Mac a failure only outside the changed files with delta 0 is acceptable and named in the report.

- [ ] **Step 5: Docs**

- `CLAUDE.md`, "Meeting audio recording": "Chunks without speech (Silero VAD, `crates/silero-vad`: fewer than 3 frames of 32 ms at p ≥ 0.5) are not written — EXCEPT while PCM-primary, …"; "Live transcript refinement", the `live/capture_refine.rs` bullet: after "A pause of 3 seconds (measured on 100 ms frames) or a 15-second turn triggers a second decode." add "In a chunk Silero judged speech, a 100 ms frame overlapping one of its speech frames counts as speech however quiet."; Module Organization gets `silero-vad` beside `speexdsp-aec`.
- `docs/repository-layout.md:13`: add `silero-vad` to the libraries.
- `CHANGELOG.md`, 2026-12-04, Changed: microphone and system-audio chunks are judged by Silero VAD instead of loudness, so quiet speech is no longer dropped and breaths rarely become «Да.» rows; after `git pull`: `cargo setup --no-extension`, then outside a call `recog service restart`.

- [ ] **Step 6: Commit** "Judge live chunks by Silero VAD instead of loudness".

### Task 3: Acceptance measurements (no commit unless numbers change the docs)

- [ ] **Step 1: Golden table in Rust.** Inputs, never in git:
  - golden sessions `<data dir>/golden/2026-12-02_204910` and `<data dir>/golden/2026-12-04_201230` (the chunks of 3–4 Dec). Neither ends in `-keep`, so the first session start 14 days after each (2026-12-16, 2026-12-18) deletes it; keeping them longer needs the owner's agreement: report it, do not rename them;
  - the evaluation, kept in the gitignored `.local/silero-eval/` of the main checkout (a worktree's `.local/` goes with the worktree): `silero_golden.py`, `silero_golden_sys.py`, `silero_eval.py`, `asr_one.sh` (the GigaAM v3 check through the ASR gateway) and the labels `silero_eval.py` reads (`silero_rows.json`, `silero_rows_sys.json`, `dropped_asr.tsv`, `midband_asr.tsv`, `newgate_v4.tsv`).

  A throwaway cargo project in the scratchpad with path dependencies on `crates/silero-vad` and `crates/recog-live`, built `--release` in its own target directory (deleted at the end), writes for every mic and system chunk the same row as `silero_golden.py` / `silero_golden_sys.py` (`p` from `SileroVad::frame_probabilities`) plus `"speech": recog_live::live::speech::SpeechMap::from_probabilities(&p).is_speech()`, into its own directory beside copies of the label files, so the onnxruntime rows stay. Expected: `silero_eval.py` run there gives 100% / ≥98% / ≤10% for sets A / D / E, and `speech` equals the script's own count (`sum(p >= 0.5) >= 3`) on every chunk (0 mismatches). Meeting audio stays in the scratchpad and `.local/`.
- [ ] **Step 1b: Lost short answers (informational).** Put the one-word chunks recognized today that fail the rule (about 42 of 192) and the system chunks whose v4 text has 1–2 words that fail it through the same v3 check (`asr_one.sh`): count words vs empty for each set, and listen to up to 10 of each (`earshot` skill) to tell a short answer from noise. Report the counts of lost real words; if v3 hears words in more than 5 of either set, flag it in the report. Also count the microphone chunks that pass now and did not before during which the system chunk covering the same time passes the rule too: an upper bound on far-end speech from the speakers becoming owner rows (the remedy for that is `[live] echo_cancel`, not a text filter).
- [ ] **Step 2: Cost.** Release build, 3 s chunk: median time of `frame_probabilities` over 100 runs; RSS of `recog live` from `ps -o rss` on the installed service before and after the install of Step 3. Record both in the spec's Реализация section if they differ from "under 50 ms" / "about 2.5 MB".
- [ ] **Step 3: Live check**, after Tasks 1–2 are ff-merged into `main`, from the main checkout the services run from. Never from this worktree: its `bin/` and `Recog.app` go with it after the merge, and a second `com.recog.live` bundle can take the Screen Recording and microphone grants.
  - Only if no meeting is active (bridge `meeting_state` inactive, no `LIVE` meeting in the web UI); in a meeting skip and say so in the report. Coordinate the restart with other sessions (through the coordinator) and wait while another one is testing the live service.
  - Record the current input volume (`osascript -e 'input volume of (get volume settings)'`); do not change it.
  - Install (`cargo setup --no-extension`, `recog service restart`), play a quiet Russian phrase from the speakers with `say` at low output volume (restore the output volume afterwards), and confirm a microphone row (`speaker_id` `local`) in the live transcript. The same phrase as a system-audio row is expected (the system capture hears `say` too) and ignored. A stretch of silence and keyboard clicks gives no microphone row.
  - The report names the input volume and says what the check proves: the gate passes a quiet phrase and rejects silence and clicks at that volume, not at the 28% of 4 Dec.
