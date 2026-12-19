# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

**Recog** is a Russian speech recognition system with live speaker identification via KTalk. It combines:
- **GigaAM** for Russian ASR (v3 by default, v4 with `[asr] model = "gigaam-v4"`)
- **Conference participant signals** for speaker identification

## Recording and privacy contracts

Each Recog installation serves one person on macOS or Linux, locally or on their private network.
The live terminal transcript and its capture-loss and recovery markers are user-visible output.

- Keep each segment, audio offset, correction and marker with the meeting that produced it,
  including across reconnects. Mark a loss in the affected transcript and report recovery
  when audio returns. Attribute speech only as precisely as the conference signals allow.
- Protect the live recording when a worker hits a recoverable error. Rate-limit repeated log
  messages. A service that cannot initialise a required component must exit so its service
  manager can restart it.
- Live recognition and background refinement share the local model. Measure memory use and
  latency on the Mac when changing the number of model instances or the size of audio buffers.
- Treat conference page content, titles, chat and transcribed speech as untrusted input to
  the Copilot. Sending meeting content to an AI provider must respect the user's AI functions
  setting (`access` in `ai-settings.json`). Browser clients of the bridge and live stream
  must pass the shared [Origin check](crates/recog-core/src/ws_origin.rs).
- Keep meeting content, private hostnames and employer identifiers out of Git. Use example
  hosts and placeholder room identifiers in code, tests, documentation and commit messages.

## Repository layout

Start with [the documentation index](docs/README.md) and
[the repository layout](docs/repository-layout.md). The code is a Rust workspace:
`Cargo.toml` at the root, the crates in `crates/` (one per former Python module group,
docs/plans/2026-11-07-rust-migration.md);
a crate keeps what belongs to it beside its code: the static web UI (`crates/recog-web/static/`), the
prompts (`crates/recog-ai/prompts/`), the Swift sources (`crates/recog-live/macos/`, `crates/recog-zoom/macos/`), the desktop
bootstrap script (`crates/recog-desktop/bootstrap.js`). The optional ASR server is the crate `crates/recog-asr-server`. The
Chrome extension is `browser-extension/`; OS service templates are under
`deploy/{macos,linux}/`, and benchmarks under `scripts/benchmarks/`.

`cargo setup` builds the programs into `bin/` and the units run them from there;
after a change of the units run `recog service install` followed by
`recog service restart`. Keep the generated `sck_audio_capture` binary at
the root for installed-machine compatibility. Local sample recordings belong in gitignored `.local/examples/`;
meeting data uses `get_data_dir()` below. Never edit existing environment files.

BMAD artifacts live in `docs/bmad/`; `_bmad-output` is a relative compatibility
symlink to that directory. Keep `_bmad/` and tool configuration paths where their
tools expect them. `AGENTS.md` is a symlink to this file.

## Changelog

`CHANGELOG.md` lists, by date, what an update asks of an existing installation
(moved or renamed settings, files or units, new dependencies, a setup or service
step, stricter validation) and behaviour users would notice. A commit that
introduces such a change adds its entry in the same commit, under today's date,
with what to do after `git pull`; internal refactors and fixes without a visible
effect do not.

## Commands

### Preparing a revmux review

The caller preparing each review round must generate quality measurements before
launching revmux; read-only reviewers consume the reports and do not run the gate.
Read `docs/quality.md` for dependencies and policy, fetch the review's target ref,
then run from the repository root (replace `origin/main` with that target):

```bash
python3 scripts/quality.py --base origin/main --output .local/quality
```

`python3` stands for the interpreter that has `deploy/python/requirements-quality.txt`
(the one `scripts/check.sh` uses: `RECOG_CHECK_PYTHON`, else a leftover `venv-gigaam`,
else `python3`); the gate also
needs `cargo-llvm-cov` with the `llvm-tools-preview` component for the Rust coverage.
Copy `report.md` and `report.json` from the exact `run-*` directory printed by this
invocation into the round's `input/context/`, and identify them in the review context.
Regenerate after changes; never substitute an older successful report for a failed
measurement. Resolve gate failures before review. If measurement cannot complete,
record the error and explicitly report metrics as unverified instead of claiming
the quality check passed. Revmux reviewers and verifiers use [the review profile](.revmux/profile.md)
to judge findings. Each round's inputs and results stay local under `.revmux/tasks/`.

### Setup
```bash
# Full setup on macOS and Linux: cargo builds the programs of crates/ (release)
# into bin/, then config files, extension build, Swift helpers, the ASR model
# and the service units. Idempotent — this is also how you update after a git
# pull. Needs cargo (rustup), no Python.
cargo setup

# Flags: --no-services | --no-prefetch | --no-extension | --no-env (keep
# an existing .env, do not create it from the example)
# .env is created on a first install only: once the service
# units exist, a missing .env stays missing (the example is not neutral).
# Call-shell env (NOT .env): CARGO_TARGET_DIR.
```

`cargo build --release` builds `recog`, `recog-web`, the two Copilot binaries,
`recog-desktop` (and `recog-mic` on macOS); `recog check` by the fresh binary
checks the configuration before anything is installed; the programs are then
copied into `<repo>/bin/` (gitignored, outside `target`, which a cargo cache
cleaned twice under running services; `recog_core::install` makes a binary there
take that checkout as its own), each renamed over the old one. The configuration reader is `recog_core::install_config`. The same settings
feed `recog check`, `recog doctor`, setup and service activation. The per-service `runtime` keys and `[live]
mic_worker` are still accepted and do nothing.

### Running
```bash
# Live with the conference Chrome extension + system audio (backend per OS)
bin/recog live --ktalk --system-audio auto

# Explicit backends: screencapture (macOS) | pulse (Linux) | device:<id> | none
bin/recog live --system-audio pulse

# List audio devices (on Linux also prints `pactl list short sources`)
bin/recog live --list-devices
```

`--screencapture` and `--system-device <id>` remain as hidden aliases of
`--system-audio screencapture` / `--system-audio device:<id>`.

### Frontend (web UI)
```bash
# Normally the frontend runs as a service unit; this is only for debugging.
bin/recog-web --port 9080  # http://127.0.0.1:9080
```

### Services (launchd / systemd --user)
```bash
recog service install            # Render + register the 4 units (live + frontend + copilot-channel + copilot-supervisor) WITHOUT starting them
recog service start              # Start all installed services (readiness-gated)
recog service status             # Show service status
recog service logs               # Tail live transcription logs
recog service restart            # Restart after code changes
recog service restart copilot-supervisor # Restart copilot supervisor daemon only
recog service logs copilot-supervisor    # Tail copilot supervisor daemon logs
recog service render D # Render units into D only (tests/CI)
```

The units' commands and templates are rendered by `crates/recog-install/src/units.rs`.

On macOS the live unit's program is `Recog.app/Contents/MacOS/recog_launcher`
(bundle id `com.recog.live`, source `crates/recog-live/macos/recog_launcher.swift`,
built by `cargo setup` through `bin/recog launcher` with recog-zoom's bundle builder,
sha256 stamp `Recog.source-sha256` beside the bundle), which runs `bin/recog` as
its child: macOS attributes Screen Recording and the microphone to the job's
program, so the permissions belong to "Recog". the installer refuses to start
without it.

The installer uses launchd on macOS and user systemd on Linux. `RECOG_SERVICE_OS`
selects the manager for rendering and tests. `install` stages the unit files.
`start` and `restart` check the programs and settings before activation.
`RECOG_SKIP_READINESS=1` bypasses the readiness check for an intentional subset.
On Linux, enable lingering to keep user services running after logout.

**Important**: After changing Rust code, run `cargo setup --no-extension` (it
rebuilds and reinstalls bin/) and `recog service restart`.

Manual copilot launch (`recog copilot`) stays available for debugging; it now passes the same `--strict-mcp-config --mcp-config` flags the supervisor uses, so the `copilot` MCP server is registered.

### Chrome Extension (KTalk speaker detection)

Keep each platform's selectors together. Adapters that read participant tiles need positive
evidence of speech and must tolerate tiles briefly disappearing during a call.

```bash
cd browser-extension
npm install        # First time only
npm run build      # Rebuild after changes to src/
```
After rebuild, reload in Chrome: `chrome://extensions` → Developer Mode → Reload.
For an existing checkout whose old extension path is unavailable, use Load unpacked
with `browser-extension/dist/` and remove the stale registration.

The extension connects to `ws://localhost:8766` (recog-bridge, the one server subscribers, the supervisor and the Copilot channel also use) and sends speaker signals from conferences on multiple platforms: KTalk, Jitsi (`vas3k`/`jitsi`), Matrix/Element Call (`matrix`), Google Meet (`gmeet`), and the Zoom web client (`zoom`). Each platform has an adapter in `src/platforms/` (`ktalk.js`, `vas3k.js`, `matrix.js`, `gmeet.js`, `zoom.js`) selected by `detectPlatform()` in `src/platforms/index.js`; the tracked `manifest.json` contains built-in hosts only; webpack adds the installation hosts from `[conferences]` of the installation configuration (`~/.config/recog/config.toml`, parsed only by `crates/recog-core/src/install_config.rs`, which the build asks through `bin/recog config conferences`; `docs/configuration.md`) to `dist/manifest.json`. Load `browser-extension/dist/` in Chrome. See `docs/conference-hosts.md` for shared host and legacy source configuration.

**Element Call (matrix)** — Element Call is bundled inside Element Web as a same-origin iframe (`https://element.example.org/widgets/element-call/index.html`); the standalone `call.element.*` host is unused for room calls. The manifest scopes the Element match to `/widgets/element-call/*` with `"all_frames": true`, so the content script injects **only into the EC iframe, never the Element top frame** (a top-frame injection would open a stray second WS that outlives the call). `ElementCallAdapter` (`src/platforms/matrix.js`) sources lifecycle/participants/names from page globals `window.rtcSession` (MatrixRTCSession) + `window.matrixclient` (matrix-js-sdk), and active-speaker events from a React fiber-walk (`__reactFiber$*` → `.return` up to the livekit `Room`). Participant identity is the legacy plain format `${userId}:${deviceId}` (e.g. `@test2:matrix.example.org:IZFUKTQLPX`), parsed by `parseRtcIdentity()` with a sha256-hash fallback for future MatrixRTC. Display names come from `matrixclient.getRoom(roomId).getMember(userId).name`. The meeting URL is a **synthesized** `https://element.example.org/#/room/<roomId>` (via the optional `getMeetingUrl()` adapter hook) so the backend derives a stable `live_id` from the room fragment instead of `index.html`. Matrix uses the same mixed-audio path + floating panel (transcript + copilot chat view) as the Jitsi platforms; per-participant PCM/refine (Tier 2) is out of scope. See ADR/plan `docs/plans/completed/20260709-element-call-matrix-platform.md`.

**Google Meet (gmeet)** — built-in host `meet.google.com`; the content script runs host-wide because Meet navigates from `/`, `/home`, `/landing` into a room (`/abc-defg-hij`, which becomes the `live_id`) without a reload; a room opened from an outside link (Calendar) stays on `/meet/abc-defg-hij`, and `buildMeetingUrl()` reports both forms as `https://meet.google.com/<code>`, so they reopen one meeting. Meet exposes no conference object, so `GoogleMeetAdapter` (`src/platforms/gmeet.js`) reads the DOM, with every selector in `GMEET_SELECTORS`: tiles `[data-participant-id]` (name = the tile's name tag `span.notranslate`, never the tile text, which also holds icon names of the hover controls and the paused-video notice) and the speaking indicator `[jsname="QgSmzd"]`, where speaking is **positive evidence only** (a volume-level class from `speakingClasses`; the silent class or an unknown class counts as silent). With the tab hidden Meet moves the tiles into a Document Picture-in-Picture window, so the adapter observes both documents, and `isInMeeting()` is time-debounced (~6 s without tiles on the same room path) so the PiP handover does not send `meeting_leave`. Two optional adapter hooks, absent on other platforms: `isRoomPage()` (false off a room path → neither `init.js` nor an early bridge frame creates the floating panel, and the conference wait is not rescheduled) and `getDiagnostic()` (selector drift during a call → text in the floating-panel status line that takes precedence over the speaker text, speaker attribution suspended). The user's own microphone comes from the toolbar's microphone button `[jsname="hw0c9"]` (the camera's is `psRWwc`), whose `data-is-muted` is not localized, unlike its `aria-label`; the optional `getLocalMicMuted()` hook (shared with Zoom) reports it as `localMicMuted`, so the bridge does not depend on the own tile, which is found only by the `Reframe` control and is not always on screen. Meet enforces Trusted Types, so floating-panel HTML goes through `toTrustedHtml()` in `src/utils.js`. The transcript toggle and the Debug button dock into the bottom bar's right column (`getControlsDock()`: the next sibling of the call controls region `[jsname="vNB5le"]`, after the chat / meeting tools nav) instead of floating over the side panel's message box. Tier 1 only: Meet forwards a few "loudest speaker" streams rather than one per participant, and `RTCPeerConnection` is frozen before the content script runs, so there is no per-participant PCM/refine. See `docs/plans/completed/2026-09-26-google-meet-platform.md`.

**Zoom web client (zoom)** — built-in, `https://*.zoom.us/wc/*`, top frame only (the client has no iframe; every entry URL lands on `app.zoom.us/wc/<id>/join`, and prejoin → waiting room → meeting happen without a document load or a path change). Zoom exposes no conference object, so `ZoomAdapter` (`src/platforms/zoom.js`) reads the DOM, with every selector in `ZOOM_SELECTORS`: tiles of the speaker-view strip, the main tile and the gallery; the display name is the participant id (tiles carry none, namesakes merge); the speaker is the tile with an explicit `--active` class, which Zoom keeps on the last speaker during silence and never puts on the local participant — the structural main tile is only the last resort, since under pin it shows the pinned participant. "In the meeting" is entered on the `#wc-footer` toolbar **together with a participant tile** — Zoom mounts the toolbar alone for a second or two right after "Join", before the waiting room — and is then kept by the toolbar alone (tiles can vanish), debounced ~6 s. The meeting URL is **synthesized** as `https://zoom.us/j/<id>` (`getMeetingUrl()`): the backend takes the last path segment as `live_id`, which would otherwise be `join` for every meeting, and every Zoom source must report this same canonical form so they reopen one meeting. `zoom.us` is a wildcard domain in `crates/recog-core/src/platforms.rs` next to `ktalk.ru`. The user's own microphone comes from the toolbar's audio button, kept in the DOM while the toolbar is hidden: its `aria-label` is an untranslated client literal (`mute my microphone` → open, `unmute my microphone` / `join audio` → closed, as are `audio settings` / `audio setting` / `audio`, which the client shows when the user cannot be heard — not allowed to talk, or the microphone disabled; anything else → unknown, logged once), and `getLocalMicMuted()` reports it as `localMicMuted` (see the bridge below); unknown leaves it to the own tile, and with no tile of the user's own (a webinar attendee) it counts as closed — only when the user's name is known (typed on prejoin) and the toolbar has no audio button of unknown wording; otherwise the tiles decide. Chrome asks once per origin before a page may connect to localhost; until that prompt is accepted for `app.zoom.us` the panel shows the speaker but the bridge receives nothing. Tier 1 only. See `docs/plans/2026-10-04-zoom-platform.md`.

**Zoom application (zoom, macOS, opt-in)** — the native application is AppKit, not a web page, so neither the extension nor `recog/desktop/` (Electron-only) applies. `crates/recog-zoom` runs a Swift helper (source `crates/recog-zoom/macos/zoom_ax_probe.swift`) that polls the application's Accessibility tree and writes JSON snapshots. **The helper only reports the tree** — every described `AXTabGroup` with the role, description and value of its children, the meeting window title, the account button, and during a meeting the titles of the menu bar's items as paths — because any change of its code changes its signature and costs the user the Accessibility grant; what a tab group means is decided in recog-zoom (`tile_name()`, `parse_tile()`), following the code that words the tree in Zoom's `zVideoUI` binary (`docs/zoom-app.md`, "How the tree is read"). A participant tile has a description such as `Alice, Computer audio unmuted, Video off, active speaker` and a name-tag button described by the display name or by `View <name>'s profile`; a tab group that words a participant's state but names nobody is left out and logged once per meeting (`ZoomAppSession.unread`). `ZoomAppSession` (pure, no I/O) turns snapshots into ordinary bridge frames (`meeting_join` with `platform: "zoom"`, `participants_update`, `speaker_update`, `meeting_leave`; no title — the toolbar's info button, the only element resembling a topic, showed the free-plan timer on a live meeting, so the helper does not read it and the ended recording gets an AI title like an orphan: `_wants_generated_title()` in `crates/recog-core/src/meeting_storage/` covers any conference that brought none) sent over a socket **without an Origin header**, so the bridge needs no Zoom-specific code and treats the source as an extension client (its disconnect ends the meeting). The application exposes no meeting number, so the URL is the constant `https://zoom.us/app` (`live_id=app`), separate from the web client's `https://zoom.us/j/<id>`. Descriptions are in the Zoom UI language: `load_vocabulary()` reads the audio wording for every language from the installed Zoom's own `*.lproj/Localizable.strings` (keys `LN_Plist_Accessibility_{VoIP,Tele}_{Muted,Unmuted}_*`, `LN_Audio_{Muted,Unmuted}_Accessibility_*`, and `LN_Plist_Accessibility_No_Audio_*`, which counts as muted), English built in as the fallback, while the speaker mark `active speaker`, `Video on`/`Video off` and the profile wording of the name tag are literals the Zoom binary passes through `unlocalized`. Wording outside the vocabulary means "mute unknown, not speaking", never a guess. The meeting is entered on the first participant tile (the join preview is already `zm.meeting.window.main`, with no tile) and leave is debounced 6 s (minimal view replaces the meeting window with an `AXSystemDialog` holding one tile, the current speaker; without the meeting window the helper reports the tab groups of every such dialog, and they count as the minimal view only when one of them is a participant tile). The tree holds only on-screen tiles, so the roster accumulates over the meeting and is never trimmed; Zoom keeps the speaker on screen in speaker view. The user's own microphone comes from the meeting menu's audio item, which follows it with the menus closed while the toolbar leaves the tree whenever the pointer is off the window: its title is the `Mute Audio` key of the strings files while the microphone is open and `Unmute Audio` (or `Join Audio`) while it is closed; `own_mic_muted()` reads it with positive evidence only, `localMicMuted` carries it to the bridge, other wording leaves it to the own tile (logged once per meeting), and with no tile of the user's own (a webinar attendee, who also has no audio item) it counts as closed — only when the account name is known, since without it the own tile cannot be told apart. The own tile is the one named like the account: the account button of the main window, or with that window closed the single `Name(email)` item of the application menu's account submenus (`menu_account_name()`). A `meeting_join_rejected` silences the source for 30 s. Enabled by `live --zoom-app` or `RECOG_ZOOM_APP=1` (daemon thread in the live process, restarted 30 s after a failure) or run standalone as `cargo run --release -p recog-zoom --bin recog-zoom-app` from the checkout's root. **The helper is its own application, not a child process**: macOS grants Accessibility to the responsible process, which for a child is its parent — a Python interpreter whose path changes with every upgrade. `find_or_build_helper()` builds `RecogZoomHelper.app` at the repo root (bundle id `com.recog.zoom-helper`, `LSBackgroundOnly`, signed with `RECOG_CODESIGN_IDENTITY` or ad hoc) and `helper_lines()` starts it through LaunchServices (`open -g -n -a … --args --socket <path>`); having no parent to share a pipe with, the helper connects back to a Unix socket in a private temp directory and exits when that socket is gone. The permission therefore belongs to "Recog Zoom Helper", which asks for it itself on first start. `AXIsProcessTrusted()` is answered from a per-process cache, so a helper without the permission reports `not_trusted` and **exits**; `run()` starts a fresh one every `PERMISSION_RETRY_S` (15 s) with `--no-prompt`, which is how a grant is picked up without restarting the service (any other end of the helper's stream is a failure). Rebuild freshness is the source's sha256, **not mtime**, kept in `RecogZoomHelper.source-sha256` **beside** the bundle: an ad-hoc signature is the hash of the bundle, the same code compiles to the same binary, and a stamp inside the bundle would be sealed by the signature and make even a comment edit lose the grant. The build goes to `RecogZoomHelper.app.build` and replaces the working bundle only on success. See `docs/zoom-app.md`. It lives in `crates/recog-zoom` (a library the live process runs, and `recog-zoom-app`, the standalone run).

### System audio backends
Both backends are the same `SubprocessPCMCapture` (`crates/recog-live/src/capture/`): a
child process writes raw mono float32 PCM at 16 kHz to stdout, a reader thread
appends it to the shared `BufferedAudioCapture`. `resolve_system_audio_backend`
turns `auto` into `screencapture` on darwin and `pulse` on linux (and rejects a
backend asked for on the wrong OS); `create_system_capture` builds it.

- **macOS — `screencapture`**: the ScreenCaptureKit Swift helper
  `sck_audio_capture`. `find_or_build_sck_utility()` compiles it on demand from
  `crates/recog-live/macos/sck_audio_capture.swift` (the binary stays at the repo root
  for existing installations and is gitignored). Manual rebuild:
  ```bash
  swiftc -o sck_audio_capture crates/recog-live/macos/sck_audio_capture.swift \
      -framework ScreenCaptureKit -framework CoreMedia -framework AVFoundation
  ```
- **Linux — `pulse`**: `PulseAudioCapture` runs `parec --raw
  --format=float32le --rate=16000 --channels=1 --latency-msec=100
  --device=<monitor>` (PulseAudio or PipeWire via `pipewire-pulse`). A
  non-empty `RECOG_PULSE_MONITOR_SOURCE` pins the source and turns the follow
  logic off; otherwise `start()` resolves the default sink itself and pins
  `parec` to that concrete `<sink>.monitor` (falling back to
  `@DEFAULT_MONITOR@` when `pactl` is unavailable — the first successful poll
  then reconnects to a concrete monitor instead of adopting the current sink
  as its baseline), then **polls
  `pactl get-default-sink`** and explicitly reconnects when the default sink
  changes — the `@DEFAULT_MONITOR@` name alone is resolved once at stream
  creation and does not follow, and taking the *first poll* as the baseline
  would silently adopt a sink switched between the spawn and that poll,
  leaving the capture on the old output. A planned reconnect marks the source
  boundary (`mark_source_boundary()`: buffer dropped, `source_epoch` bumped, so
  no overlap is glued across the gap and `_process_chunk` tells the WAV writer
  to write the first post-switch chunk whole instead of cutting 0.5 s that
  never reached the file) and does not spend the crash-retry budget;
  a transient `pactl` error is rate-limited-logged and retried. Without
  `--device`, `parec` would record the default *source* (the mic), so the
  monitor name is mandatory.

Restart policy is shared: a died child is respawned with a bounded backoff
(1/2/5/10 s) charged **before every respawn attempt**, not only before a retry
after a failed one — a child that starts fine and dies half a second later
otherwise burned the whole budget in ~3 s without a single pause. The wait
**does not leave the reader loop while `running`** (and a `stop()` arriving
during it aborts the respawn instead of orphaning a fresh child); after
`MAX_RESTARTS` the capture is marked lost (`_dead`, with the child's last
stderr lines in the log) and `crates/recog-live/src/live/` writes one system-capture-lost
marker, but the loop keeps running and retries every `LOST_RETRY_S` (60 s):
the cause is often temporary (the Mac slept with no display, a permission
awaiting confirmation), and giving up for good left a service without system
audio for hours. The first data clears `_dead` and live writes a recovery
marker. The loss marker is
separate from `_emit_pcm_transition_marker` on purpose: a mixed-capture death
must not claim a PCM→mixed transition or pause refine.

The ScreenCaptureKit helper never restarts its stream in place: on
`didStopWithError` (e.g. `-3805`, the connection to `replayd` interrupted) or
after 10 s without audio callbacks it **exits**, and the respawn above starts a
fresh process. A stream restarted inside the same process after `-3805` either
never started or reported itself running while delivering only silence, and
only a new process captured again. Silence alone cannot tell a broken stream
apart (ScreenCaptureKit delivers real silence as exact zeros too), so
`LiveTranscriber._restart_silent_system_capture` asks for a planned restart
(`request_restart`, no crash-retry budget spent) when the system capture has
delivered only zeros for `DIGITAL_SILENCE_RESTART_S` (60 s) while a conference
is active (`KTalkBridge.is_conference_active`); a restart during real silence
loses nothing.

On macOS the microphone is a subprocess capture too: `ChildMicCapture`
(`crates/recog-live/src/capture/framed.rs`) reads framed audio from `bin/recog-mic`
(`crates/recog-mic`), each frame carrying its ADC time and wall clock
(`create_mic_capture` in `crates/recog-live/src/live/build.rs` chooses). The worker
became a child process when the Python live process lost samples to any busy thread
holding the interpreter lock; the split stays. It exits on every way a stream stops
capturing (finished callback, inactive, 10 s without a callback), and the shared
respawn starts a new one on a device list read afresh, the device found by name.
A respawn keeps the buffer, so no source boundary is marked.

The live process is `crates/recog-live`'s binary `recog` (`live` with every flag the
Python CLI had, `meetings`, and `replay <session> <out>`, the golden player), its main loop
(`src/live/`) over the ported captures, ingest, refine worker and `recog-bridge` on
its own runtime thread in the same process. It runs ASR on the `wavo` crate, or with
`[asr] backend = "remote"` on the gateway with wavo as the lazy local fallback
(`src/asr/remote.rs`, held to the answers of the Python client by
`tests/asr_remote_frozen.rs`); `local` (PyTorch) is not in it. On Linux its microphone
is `parec` on the default source instead of PortAudio. Before the Python live process
was deleted it was held to it by golden replay of synthetic and recorded sessions
(same rows, markers and `meta.json` fields); the recorder and the player keep their
own tests (`tests/golden.rs`).

`crates/recog-mic` is the only worker (built by `cargo setup`; a missing build is said
in the log; `[live] mic_worker` is still accepted and does nothing), with the
arguments, frames and exit codes of the former Python worker. Its cpal callback takes no lock and only copies into
wait-free `rtrb` rings; the main thread writes every 20 ms. cpal sets the device's
nominal rate and physical format to what a stream asks for, which would change them
for every other process, so the worker asks for the device's current rate and a
sample type for which cpal's format matching cannot write (`physical.rs` repeats that
matching on the device's format list; no safe type, no stream), and converts to the
parent's rate itself (`resample.rs`: windowed sinc centred on each output sample's
exact input position, so no group delay). A frame is stamped from the input block its
first sample lies in (`mHostTime` of the block, PortAudio's `inputBufferAdcTime` at the
device's rate); a block that does not continue the previous one flushes the converter,
so a hole stays a hole in the stamps. At 16 kHz PortAudio's stamps are 1 ms early
against its audio (AUHAL's converter delay, not accounted), so a Rust take is placed
16 samples earlier than a Python take of the same sound.

Echo cancellation (`[live] echo_cancel`, off by default until it passes the checks
in `docs/plans/2026-10-30-mic-echo-cancel-design.md`) is `EchoStage`
(`crates/recog-live/src/echo/`, Speex through its port in `crates/speexdsp-aec`) between the
microphone's frames and its buffer.
With a stage `create_system_capture` runs `sck_audio_capture --frames`
(`FramedSystemCapture`), whose frames also carry the presentation time and whether
the default output can make an echo (the built-in speakers, audible, read by the
helper every 100 ms). Both streams are placed by their stamps, which share the host
uptime clock, not by counting samples, holes filled with zeros. The microphone comes
out raw, byte for byte, unless the output can make an echo, the echo path is present
(`EchoPathDetector`: a call can play elsewhere while the default output is the
speakers), the reference has not been quiet for 300 ms and a reference exists;
paused, Speex keeps its filter. An exception in the stage also leaves the microphone
raw. `[mic] Echo cancelling` / `Back to the raw microphone` in the log tell which is
on. The inverse of Speex's low cut is measured from the canceller at start; the port
is bit-exact with the pyaec 1.0.1 build the chain's numbers were measured with.

sounddevice captures in the live process (`SingleDeviceCapture`: the microphone
on Linux and `device:<id>`) fail differently: a configuration change of the device (e.g. another process
changing the built-in microphone's sample rate) makes CoreAudio fail a render
call with `-10863`, and PortAudio stops the stream for good — finished
callback, `stream.active` False, no further callbacks, no zeros. The capture
passes a `finished_callback` (ignored for its own `stop()`) and
`LiveTranscriber._reopen_stopped_device_captures` calls `reopen_if_broken()` on
every loop iteration while recording is allowed: a stream that finished, went
inactive, or has not called back for `CALLBACK_STALL_S` (10 s) is closed and
reopened on the device found again **by name** (indices shift when headphones
connect; the PortAudio device list is re-read with `_terminate()`/`_initialize()`
unless another sounddevice stream is open, since that would close it). A failed
reopen is retried with `RESTART_BACKOFF_S` and never raises into the loop.

## Architecture

Before changing or reviewing storage, speaker identification, audio capture,
recognition, refinement or Copilot, read the relevant section of the
[architecture reference](docs/architecture.md). It also maps modules to Rust
crates. Some names date from the Python implementation. Check the current
crate and the applicable decisions in [docs/adr/](docs/adr/) for changes.

### Coding Style
- Use English identifiers. Comments can be in Russian or English. Name tests in given–when–then order.
- The web frontend uses plain JavaScript and is served directly from `crates/recog-web/static/`.
- Python 3.12, 4-space indentation
- CLI wiring in `crates/recog-live/src/cli/`, reusable logic in the library crates
- `snake_case` for functions/vars, `PascalCase` for classes
- `*_worker.py` suffix for subprocess helpers
- Prefer `pathlib.Path` and type hints for new code
- JavaScript: start a callback on its own line, never on the line of the function enclosing it (`.filter(…)` and `.map(…)` on separate lines). The quality gate joins coverage to functions by line span and stops with a measurement error ("cannot distinguish functions with the same line span") on two functions sharing one; see `docs/quality.md`

## Environment Variables

Non-secret settings belong in the installation configuration `~/.config/recog/config.toml` (`deploy/config.example.toml`, `docs/configuration.md`): each key of its `[asr]`, `[live]`, `[copilot]`, `[ai]`, `[web]` and `[macos]` tables is one variable below, and the process environment and `.env` still override it; a different value in both places is reported on stderr at startup. `crates/recog-core/src/install_config.rs` loads `.env`, resolves file + environment once at import into the typed `INSTALL_CONFIG` (`INSTALL_CONFIG.asr.backend`, each field declaring its variable, type and default), and code reads that, never `os.environ`; tests monkeypatch a field (`monkeypatch.setattr(INSTALL_CONFIG.asr, "backend", "local")`). A malformed value stops startup with its name. `.env` keeps secrets and legacy fallbacks. Copy `.env.example` → `.env` (`cargo setup` does it). `RECOG_TORCH_INDEX_URL`, `RECOG_GIGAAM_URL`/`RECOG_GIGAAM_REF`/`RECOG_GIGAAM_EDITABLE` are deliberately **not** in `.env`: `.env` is read by Python (`load_dotenv` in `crates/recog-core/src/install_config.rs`), no shell script reads it, and `cargo setup` needs those variables before it creates `.env` — they are call-shell variables (`RECOG_TORCH_INDEX_URL=… cargo setup`).

- `HF_TOKEN` - HuggingFace token (optional, was required for pyannote diarization which is now removed)
- `CLAUDE_MODEL` / `CODEX_MODEL` - the installation's models (`[ai] claude_model` / `codex_model`), used by every process until Settings saves a model; empty leaves the shipped default. `recog check` refuses a malformed one.
- `MIC_SPEAKER_NAME` - Legacy microphone-name fallback before a user profile is saved (default: `Me`)
- `RECOG_ASR_DEVICE` - `auto` (cuda > mps > cpu) | `cuda` | `mps` | `cpu` (default `auto`). An explicitly requested device that is unavailable raises instead of quietly landing on CPU; only an auto-resolved `cuda` is demoted to `cpu` on OOM.
- `RECOG_TORCH_THREADS` - Optional `torch.set_num_threads()` cap for CPU inference (live and refine share one `_model_lock` and all cores). A value that is not a positive integer stops startup.
- `RECOG_PULSE_MONITOR_SOURCE` - Pins the PulseAudio/PipeWire monitor for the `pulse` backend (Linux) and disables follow-the-default-sink. Empty (default) = follow the current default sink.
- `RECOG_ZOOM_APP` - `1` starts the native Zoom application source inside the live process (macOS only, default `0`; same as `live --zoom-app`). "Recog Zoom Helper" needs the Accessibility permission; see `docs/zoom-app.md`.
- `RECOG_ECHO_CANCEL` - `1` cancels what the built-in speakers play out of the microphone (macOS with `--system-audio screencapture`, default `0`).
- `RECOG_MIC_WORKER` - no effect: the macOS microphone's child process is always `bin/recog-mic` (`crates/recog-mic`); still accepted from older configurations.
- `RECOG_LIVE_RUNTIME` - no effect: the live process is always `bin/recog` (through Recog.app's launcher on macOS, so the permissions stay with "Recog"); still accepted from older configurations.
- `RECOG_GOLDEN_RECORD` - `1` records each live session for replay (`crates/recog-live/src/golden.rs`: bridge frames; microphone and system chunks and ASR answers only while a conference is on, since the service listens all day) under `<data dir>/golden/<start>/` (default `0`; personal audio; sessions older than 14 days are deleted when the next starts, unless the directory name ends with `-keep`).
- `RECOG_CODESIGN_IDENTITY` - Code-signing identity for `RecogZoomHelper.app` (default: ad hoc, `-`). With a real identity the Accessibility grant survives a rebuild of the helper.
- `RECOG_EXTRA_WS_ORIGINS` - Comma-separated extra exact origins allowed to open the bridge / live-stream WS. Kept as a separate set so `BUILTIN_HOSTS` and `BUILTIN_WILDCARD_DOMAINS` in `crates/recog-core/src/platforms.rs` stay a literal mirror of the extension's `manifest.json` (a test in `crates/recog-core/src/ws_origin.rs` asserts that equality); an installation's Jitsi or Element host belongs in `[conferences]`, not here (only an origin that section refuses, such as one with a port, stays here). Their hostnames are also the names the web UI may be opened under (`crates/recog-web/src/host_check.rs`): whoever opens it under a name other than `localhost` or an IP address, e.g. through a reverse proxy, lists that origin here.
- `RECOG_CONFIG_FILE` - Path of the installation configuration (default `$XDG_CONFIG_HOME/recog/config.toml`, i.e. `~/.config/recog/config.toml`): non-secret per-installation settings such as conference hosts, source aliases and the web UI names of importer sources, parsed only by `crates/recog-core/src/install_config.rs` (`docs/configuration.md`). The old `.local/conference-hosts.json` (`RECOG_CONFERENCE_HOSTS_FILE`) is still read with a warning while `config.toml` is absent; both present is a startup error.
- `RECOG_BRIDGE_WS_URL` - Overrides the bridge WebSocket URL the frontend subscriber connects to (default `ws://localhost:8766`). Used by `crates/recog-web/src/bridge_subscriber.rs` to forward `transcript_refine` events from `crates/recog-bridge` to webapp clients (D10 — JSONL tail cannot see refine rewrites).
- `RECOG_WEB_RUNTIME` - no effect: the web server is always `bin/recog-web --host 127.0.0.1 --port 9080 --repo <checkout>`, which also runs the KTalk desktop integration's observer; still accepted from older configurations.
- `RECOG_ASR_MODEL` - local model, including the remote gateway fallback: `gigaam-v3` (default) or `gigaam-v4`.
- `RECOG_ASR_BACKEND` - `auto` (default) | `wavo`: GigaAM on the Rust runtime wavo inside the live process (`crates/recog-live/src/asr/wavo.rs`; no batch, refine not abortable mid-decode) | `remote` (offload GigaAM to a configured ASR gateway through `FallbackAsr` in `crates/recog-live/src/asr/remote.rs`, built by `build_asr()`, with wavo as the lazy local fallback + circuit breaker) | `local` (the PyTorch model, gone: runs on wavo with a line in the log).
- `RECOG_ASR_REMOTE_URL` - Gateway base URL. **No default**: `RECOG_ASR_BACKEND=remote` with an empty URL makes `build_asr()` raise at startup instead of silently serving from the local model (different RAM and latency). the installer checks the pair before any service is activated.
- `RECOG_ASR_REMOTE_MODEL` - Model alias sent to the gateway (default `gigaam`).
- `RECOG_ASR_REMOTE_TIMEOUT_S` - Per-request HTTP timeout (default `15`).
- `RECOG_ASR_CIRCUIT_FAILS` - Remote failures within the last 60 seconds before the circuit opens (default `3`); intermittent successes do not erase recent failures.
- `RECOG_ASR_CIRCUIT_OPEN_S` - Seconds the circuit stays open before a half-open probe (default `60`).
- `RECOG_ASR_LIVE_TIMEOUT_S` - Remote timeout for live chunk/batch requests (default `5`). Refine/offline keep `RECOG_ASR_REMOTE_TIMEOUT_S`.
- `DEDUP_MAX_GAP_S` - Live dedup window (default `2.0`): last-words dedup applies only to chunks captured within this many seconds of the previous segment.
- `ASR_PENDING_BUFFER_CAP_S` - Max audio buffered in memory while ASR is unavailable (default `600`).
- `RECOG_COPILOT_AUTOSPAWN` - Gate for meeting-driven auto-spawn only (default `1`; a fresh install is kept from spawning Claude unattended by the AI functions level, which must be `automatic`; `.env` files created before 2026-11-24 still carry `0` | `0` keeps the daemon connected and makes meeting frames inert; manual webapp spawn/stop and crash-respawn work regardless — webapp plan D3). Meeting frames are inert too while `tmux` or every provider CLI of the Copilot is missing (`Runner::missing_tool`, logged on `meeting_started`). Read by `crates/recog-copilot/src/supervisor/`.
- `RECOG_COPILOT_GRACE_S` - Seconds the supervisor waits after `meeting_ended` before killing the copilot tmux session (default `90`); cancelled by a same-id `meeting_started` (flap). Not used for an explicit webapp Stop — that kills immediately.
- `RECOG_COPILOT_MCP_URL` - URL of the copilot MCP daemon the spawned Claude session connects to (default `http://127.0.0.1:8767/mcp`).
- `RECOG_COPILOT_CLAUDE_UNRESTRICTED` - `1` starts the Copilot's Claude session without its limits (default `0`): as an ordinary Claude Code session in the checkout, with every tool and the person's own Claude Code settings, the command it had before 2026-12-02. What is said and written in a meeting then reaches a session that can act under the person's permission mode, and so does a `copilot_chat_message` of any conference page (the bridge labels it `copilot_user_message` whoever sent it). So only `config.toml` and the supervisor's own environment set it, never the checkout's `.env` (`NOT_FROM_DOTENV` in `install_config.rs` drops its line there, mistyped or not, with a notice, and `claude_unrestricted()` in `crates/recog-copilot/src/config.rs` does not take it from a `config.toml` that `.env` names), never the web UI, and the supervisor logs it at every start. No effect on the Codex harness.
- `RECOG_COPILOT_RUNTIME` - no effect: the supervisor and the MCP channel are always `bin/recog-copilot-supervisor` / `bin/recog-copilot-channel` with `--repo-root <checkout>`; still accepted from older configurations.

### Call-shell variables (read by the scripts, never from `.env`)

- `RECOG_SKIP_READINESS=1` - bypass the the installer gate that `recog service start` / `restart` / `restart-*` run before touching a service. For deliberately running a subset, and for tests driving stub service managers.
- `RECOG_SERVICE_OS` - overrides the `uname -s` backend choice (which templates and `svc_*` verbs are used), so a Mac can render Linux units.
- `RECOG_CHECK_PYTHON` - interpreter override for `scripts/check.sh`.
- `RECOG_QUALITY_BASE` - when set, `scripts/check.sh` runs the full merge-base quality gate (`scripts/quality.py`: baseline and head coverage of Rust with `cargo llvm-cov` and of JavaScript, then pytest once, `docs/quality.md`) instead of plain pytest. In CI both regular checks run pytest with their built binary while a separate Linux job runs `quality.py --compare-only` (`docs/ci-runners.md`). Unset, `check.sh` runs pytest once plus only the gate's Ruff and ESLint check of lines changed since the local `origin/main` (`quality.py --style-only`, no fetch; skipped when that ref is absent). Either way it runs shellcheck, actionlint and gitleaks first (`docs/quality.md`); ESLint needs `npm ci --prefix deploy/node`, the full gate's JavaScript coverage also `npm ci --prefix browser-extension` and its Rust coverage `cargo-llvm-cov` with the `llvm-tools-preview` component, gitleaks a package-manager install.
- `RECOG_NEXTEST` - `check.sh` and `quality.py` use cargo-nextest when installed. Set `1` to require it or `0` to use plain Cargo. With pytest-xdist installed the Python suite runs on four workers.
- `RECOG_QUALITY_OUTPUT` - output root for those quality runs (default `.local/quality`).
- `RECOG_TORCH_INDEX_URL`, `RECOG_GIGAAM_URL` / `RECOG_GIGAAM_REF` / `RECOG_GIGAAM_EDITABLE` - see Setup above.
- `CARGO_TARGET_DIR` - leave it unset for ordinary builds and tests. On the owner's Mac `target` is a link into the machine-wide mbx build cache, which caps its size and collects old outputs. Setting `CARGO_TARGET_DIR` to another directory (or to `$PWD/target` before that link exists) makes cargo build into a plain directory that nothing ever collects, and a debug build there grows by tens of gigabytes in a few days. Set it only when two revisions must build side by side, and delete that directory when the task ends.

## Data Files

- `~/.recog/meetings/` - Stored meeting transcripts (JSONL format)
- `crates/recog-ai/prompts/` - Prompt definitions for AI analysis (.md files with YAML frontmatter); prompt ID = filename stem
- `~/.recog/logs/` - Service logs

## Testing

```bash
./scripts/check.sh                        # shellcheck/actionlint/gitleaks, cargo fmt/clippy/test of crates/, the Ruff/ESLint check of lines changed since the local origin/main, the CLI smoke test, the unit render and pytest
RECOG_QUALITY_BASE=origin/main ./scripts/check.sh   # the full comparison and pytest in one local run

cargo test --workspace                    # the Rust tests
node --test tests/*.test.cjs               # the web UI and desktop JavaScript tests
npm test --prefix browser-extension       # the extension's Jest suite
python -m pytest tests/ -q -m "not e2e"   # the shell scripts' and quality tools' tests
recog service render "$(mktemp -d)"   # unit templates, both backends via RECOG_SERVICE_OS
cargo deny check advisories               # Cargo.lock against RustSec (deny.toml; own workflow, not in check.sh)
```

## ADR Documents

Architecture Decision Records in `docs/adr/`:
- **ADR-0006**: Dual venv subprocess (obsolete — pyannote diarization removed, single venv now)
- **ADR-0010**: Live transcription mode (audio-capture part superseded by ADR-0021)
- **ADR-0011**: Meeting storage
- **ADR-0013**: AI transcript analysis
- **ADR-0018**: Per-speaker ASR pipeline (PCM transport from Chrome extension; always-on for KTalk meetings)
- **ADR-0019**: Stream-refine — tier-2 re-transcription with 20 s context (always-on)
- **ADR-0020**: Remote GigaAM offload with lazy local fallback (opt-in)
- **ADR-0021**: Cross-platform capture and services (parec system audio, `systemd --user`, rendered unit templates)
