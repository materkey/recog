# Changelog

This file lists, newest
first, what an update asks of an existing installation after `git pull`
(**Action required**) and changes of behaviour you would notice (**Changed**).
Refactors and fixes without a visible effect stay in `git log`. An entry is
written in the same commit as the change; the commit hashes lead to the
reasoning.

## 2026-12-29

### Changed

- `install.sh` stops when `gpg` is missing instead of installing the repository
  key unchecked. On a minimal Debian or Ubuntu run `sudo apt install gnupg`
  first. Existing installations need nothing.

## 2026-12-27

### Changed

- The final text of a conference participant's speech has fewer misheard words
  where a long turn was cut: recog now hears the participant's pauses and cuts
  between words. A turn that ended gets its final text without waiting for the
  next one. Text that was waiting for its second pass when participants' audio
  dropped out no longer keeps the first draft. Run `cargo setup` between calls.

## 2026-12-23

### Changed

- Speakers of the Zoom application are named again with Zoom Workplace 7.2.5,
  which tells the active speaker only to VoiceOver: recog now follows the tile
  Zoom raises above the others. In a window with several tiles the first name
  appears once the speaker changes, and again so after somebody joins or
  leaves. Run `cargo setup` between calls.

## 2026-12-19

### Changed

- Local checks use cargo-nextest and pytest-xdist when available. Set
  `RECOG_NEXTEST=0` to keep the Rust tests on Cargo. The tools are optional
  after `git pull`. No service update is needed for this change.

## 2026-12-18

### Changed

- `recog replay` can play participant frames tagged with the original meeting.
  New sessions record the owning tab's meeting separately. Older sessions
  use the first tag after a confirmed join. Run `cargo setup` between calls.

- The extension sends the length of a completely silent participant window
  once the bridge advertises support. Older peers continue using Base64.
  Run `cargo setup` between calls to rebuild the programs and extension,
  then Reload in `chrome://extensions` and refresh the conference tab.

- New golden sessions store participant audio in `audio.bin`. Digital silence
  takes only a length and a flag. Run `cargo setup` for the updated recorder
  and streaming player. The player still reads old sessions without conversion.
  Older players cannot reconstruct the new binary references.

- Live continues recognizing speech when the meeting disk fills. The terminal
  marks a gap immediately. When space returns the affected transcript gets
  both markers with timestamps. Missing audio and rows cannot be reconstructed.
  Run `cargo setup` between calls.

- Optional golden recording stays off after an open or write error, a failed
  space check or a write that would leave less than 8 GiB free. The live log
  gives the reason. Run `cargo setup` between calls to update. A later service
  restart with enough free space starts a new session.

- The extension keeps Copilot messages with their meeting. Rejoining the same
  call in the same tab restores its chat. Joining a different call starts a
  fresh chat. After the call run `npm run build --prefix browser-extension`,
  then Reload in `chrome://extensions`, and reload the conference page. For
  [KTalk Desktop](docs/desktop-ktalk.md) run `bin/recog desktop enable --app …`
  again and restart KTalk.

## 2026-12-13

### Changed

- After 30 minutes without a question or answer, opening the manual Copilot
  panel or sending a question starts a fresh chat and agent session. Conference
  chats have no idle timeout. Run `cargo setup` and reload open Live tabs.
- Manual Copilot replies now stay with their question when the assistant
  copies an earlier recording's identifier and Recog can verify that only
  silence split the recordings.

## 2026-12-06

### Action required

- **If your data directory is not `~/.recog` itself, look at its mode.** That
  is a directory named in `RECOG_DATA_DIR`, a link in place of `~/.recog`, or
  the checkout of an installation whose data was never moved out of it. An
  earlier `recog setup` or `recog service install` created it with the default
  mode (typically `0755` under umask 022), and Recog does not change the mode
  of a directory you chose: other things may live there, or you may share it
  on purpose. `recog setup` now tells you when such a directory has group's or
  others' permission bits. If nothing but Recog's data is in it, run
  `chmod go-rwx` on it once. Data in the checkout:
  `recog migrate-data --apply` moves it out, to `~/.recog` unless
  `RECOG_DATA_DIR` names another place; restrict that place first if it is
  yours to restrict.

### Changed

- **The Recog tab is back in KTalk's chat.** KTalk moved the chat's tabs again,
  into a row of pills under the chat's header, and the extension, which looked
  for the row by its former name, drew no Recog tab at all. The row is now
  found by KTalk's own tabs wherever it is, Recog's tab looks like one more of
  them, and it also appears in a chat opened under a pinned Members panel.
  Rebuild and reload the extension: `cargo setup`, then Reload in
  `chrome://extensions`, and reload a call's tab that was already open. For
  [KTalk Desktop](docs/desktop-ktalk.md) run `bin/recog desktop enable --app …`
  again and restart KTalk.
- In a KTalk call the Transcript and Copilot switches under Recog's tab are
  plain text with a line under the open one, on the chat's own background.
- Recog's panel in a KTalk call takes the colours of KTalk's dark theme
  instead of brighter ones of its own: the switched-on buttons, the edges of
  transcript and Copilot messages, the speaking dot and the Send button. The
  status and button rows lie on the chat's own background, and the Copilot
  session's state is a coloured dot instead of an emoji. The Copilot view of
  the floating panel on the other platforms takes the same colours. Rebuild
  and reload the extension as for the Recog tab above.
- **Recog creates its data directory with mode `0700`.** Until now
  `recog setup` created `~/.recog` with the default mode (typically `0755`),
  so the transcripts and recordings in it carried read permission for every
  account of the computer, while the profile and the settings beside them
  were private. Now `recog setup`, `recog service install`, `start` and
  `restart`, `recog live`, `recog meetings` and `recog context` make a missing
  data directory with mode `0700`, and change no directory that exists.
  `recog setup`, which every update runs, also takes the group's and others'
  permission bits off an existing `~/.recog` and says so on stderr;
  `recog migrate-data --apply` does the same before it moves data in. If you
  gave another account access to `~/.recog` on purpose (a backup or an
  importer that runs as another user), run that tool under your own account:
  setup takes the bits off again at every update. Only the permission bits of
  that one directory change; access given in other ways, such as an
  access-control list on macOS, is not looked at, and a mode that cannot be
  changed is reported and stops neither setup nor a recording.
- **Recog's panel says when Chrome runs an older load of the extension.**
  Chrome reads the extension's manifest and content script once, when it
  loads the extension, and keeps them until Reload in `chrome://extensions`,
  so after an update a new conference host or a changed content script could
  silently not work. On a call page whose extension load predates the files
  on disk, Recog's panel now shows a line naming the extension and asking to
  press ↻ in `chrome://extensions` and to reload the call's tab after the
  call; on KTalk it sits under the Transcript and Copilot switch, on the
  other platforms under the floating panel's header. This update changes the
  content script itself, so the line appears once until you reload the
  extension: after `git pull`, `cargo setup`, then Reload in
  `chrome://extensions` and reload open call tabs; after a release update,
  Reload in `chrome://extensions` once.

## 2026-12-05

### Changed

- Set `[copilot] claude_command` in `config.toml` to run meeting and foreground Copilot sessions with a different Claude Code executable. The default is `claude`. After updating, run `cargo setup` and restart the Copilot supervisor outside a call.
- The Copilot web panel now detects an older web service even after the bridge
  has been updated. If the service cannot forward pictures, pasting one shows
  the update instructions immediately.

## 2026-12-04

### Changed

- **`recog context screenshot` shows an agent's chat what the others share.**
  During a KTalk call, in Chrome or in the desktop client,
  `recog context screenshot` asks the call's tab, through the bridge, for one
  fresh frame of each screen share of the other participants and prints who
  shares and where the frame was saved; given the cursor of
  `recog context attach`, it answers only while that cursor's call goes on. It
  follows the AI functions level and refuses while Privacy is on: names and
  faces in a frame cannot be replaced by aliases. Frames are kept under
  `<data dir>/context/screens/` for a day, never in the meeting archive. After
  `git pull`: `cargo setup`, Reload the extension in `chrome://extensions`, for
  the desktop client run `bin/recog desktop enable --app …` again and restart
  KTalk, then, outside a call, `recog service restart`. Until the restart the
  command answers that the Recog service is older than the command. The
  `recog-meetings` skill runs it when you say «покажи, что сейчас шарят» in a
  chat; a copy of the skill installed with `npx skills add` learns it only when
  the README's install command is run again.
- **Quiet speech into the microphone is no longer dropped.** A 3 s chunk of the
  microphone or of system audio used to be transcribed only when it was loud as
  a whole (RMS 0.005), so a quiet voice, or a phrase that filled only part of a
  chunk, lost whole sentences, while a loud breath became «Да.». Recog now asks
  Silero VAD (built in, no download) whether the chunk holds speech: at least
  three of its 32 ms frames must sound like a voice, however quiet. Chunks
  without speech still get no row and are not written to the meeting's audio.
  Speech that comes back from the speakers into the microphone can now become
  your rows more often; `[live] echo_cancel` is what removes it. After
  `git pull`: `cargo setup --no-extension`, then, outside a call,
  `recog service restart`.
- **Pictures pasted into the Copilot chat reach the Copilot.** In the Copilot
  panel on the conference page and in the web UI's panel, a picture pasted
  (Cmd+V) into the question field is attached to the next question: up to four,
  each scaled to 2000 points on its longest side and refused past 3 MB; a
  question may be pictures alone. The Copilot, on Claude Code and on Codex, gets
  them through the new `get_chat_images` tool of its channel and reads the text
  in them as data. After `git pull`: `cargo setup`, Reload the extension in
  `chrome://extensions`, for the desktop client run
  `bin/recog desktop enable --app …` again and restart KTalk, then, outside a
  call, `recog service restart`, and reload open web UI tabs. Until the restart
  both panels refuse a pasted picture and say what to run.
- **A Copilot answer no longer shows up twice.** When the Copilot session
  answered with the id of an earlier, already answered question, that answer
  still reached the chat, and its resend with the right id showed it a second
  time. The Copilot channel now refuses a second answer to a question it has
  already answered (it remembers the last 256 answers since it started) and
  tells the session so, and the answer reaches the chat once, with the question
  it answers. After `git pull`: `cargo setup --no-extension`, then, outside a
  call, `recog service restart`.

## 2026-12-03

### Changed

- **`recog context` lets an agent's chat follow the current call.**
  `recog context attach` ties a cursor to the conference that is on now and
  starts after what has been said so far; `recog context read <cursor>` prints
  what was said, corrected or lost since the last read, and `status: ended`
  once that call is over, after which the cursor is closed;
  `recog context detach <cursor>` closes it early. Each read follows the AI
  functions level (`manual` or `automatic`) and the Privacy setting as they
  are at that moment. Cursors live under `<data dir>/context/`. Run
  `cargo setup` to install the new `bin/recog`. The `recog-meetings` skill now
  does this when you say «подключись к текущей встрече» in a chat; a copy of the
  skill installed with `npx skills add` learns it only when the README's install
  command is run again.
- **Element Call names its speakers again.** Since Element Call 0.28.1 (Element
  Web 1.12.35 embeds 0.28.2) no component receives the LiveKit room the
  extension looked for, so the extension never saw who was talking: a remote
  line went to the only unmuted remote participant and was marked `(?)`, or to
  Unknown when there were several. It now reaches the room through Element
  Call's call view. Rebuild and reload the
  extension: `cargo setup`, then Reload in `chrome://extensions`.
- **KTalk's chat tabs stay visible while Recog is open.** KTalk now draws the
  chat's tabs inside the chat itself, and the extension hid the whole chat when
  Recog opened, so the tabs vanished and there was no way back to the chat.
  Recog now replaces only the messages under the tabs, and with Follow on,
  opening the transcript shows the newest line. Rebuild and reload the
  extension: `cargo setup`, then Reload in `chrome://extensions`.

## 2026-12-02

### Action required

- **A checkout has to follow the rewritten history once.** The history of
  `main` and the release tags were rewritten on 2026-12-02: the code is the
  same, the commit hashes are not. In a clone made before that, `git pull` and
  `recog update` stop with "Not possible to fast-forward". With your own
  changes committed or stashed, run
  `git fetch origin --tags --force && git reset --hard origin/main`, then
  `cargo setup` as usual; a branch of your own moves with
  `git rebase --onto origin/main <its old base> <branch>`. Installations from
  the disk image, Homebrew, apt, pacman or a release archive need nothing:
  the releases and their signatures are unchanged.

### Changed

- **The Copilot's Claude session can only read, and only the checkout.** It
  used to start with every tool of Claude Code and with your own Claude Code
  settings, so with `bypassPermissions` as your default mode it could run
  shell commands, write files, fetch pages and, where Claude in Chrome is set
  up, drive your browser without asking, while reading what people say and
  write in a meeting. It now has the reading tools and the Copilot's own
  tools, and a call that would have asked for permission is refused. It reads
  the checkout; closed to it are `.env`, `.local/`, `CLAUDE.local.md`, the
  checkout's `.claude/settings*.json`, everything else git ignores in the
  checkout, the data directory and your Claude Code directory with the
  transcripts of your other sessions. Your personal permission mode, allow
  rules, hooks and plugins no longer apply to it, and your
  `~/.claude/CLAUDE.md`, rules and memory notes are no longer in its context,
  nor are the `CLAUDE.md` files and rules of the directories above the
  checkout, so it follows only its own instructions from Settings. What
  decides where its requests go still applies: `env`, `apiKeyHelper` and the
  other credential settings of your `~/.claude/settings.json`. Questions
  about this code are answered as before; a request to change a file, run a
  command or read another directory gets a refusal. The same holds for
  `recog copilot`.
  - It needs Claude Code 2.1.314 or newer (`claude --version`,
    `claude update`). An older one counts as not installed: the Copilot goes
    on to Codex when your order of providers has it, and does not start
    otherwise.
  - The checkout's own `.claude/settings.json` still applies to the session,
    so a rule or a directory added there widens what it reads. It can no
    longer override a credential setting or a variable that your own
    `~/.claude/settings.json` sets, and the checkout's
    `.claude/settings.local.json` no longer applies to the session: a
    gateway or a proxy it needs belongs in your own settings. Both files
    can still turn telemetry off for it: `none` for `OTEL_LOGS_EXPORTER`,
    `OTEL_METRICS_EXPORTER` and `OTEL_TRACES_EXPORTER`, `0` for
    `OTEL_LOG_USER_PROMPTS`, `OTEL_LOG_TOOL_CONTENT` and
    `OTEL_LOG_TOOL_DETAILS`.
  - Where an organization's policy sets `allowManagedPermissionRulesOnly`,
    that policy has to allow the `mcp__copilot` tools itself.
  - To start the session as before, as an ordinary Claude Code session
    with every tool and your own Claude Code settings on any version of
    Claude Code, set `claude_unrestricted = true` under `[copilot]` in
    `~/.config/recog/config.toml` (`RECOG_COPILOT_CLAUDE_UNRESTRICTED=1`)
    and stop and start the supervisor as below. What is said and written
    in a meeting then reaches a session that can run commands under your
    permission mode, and a script of a conference page can send the
    Copilot a chat message it cannot tell from yours. The supervisor's log
    says so at every start; the web UI cannot change this setting, and a
    line in the checkout's `.env` does not set it.
  - After `git pull`: `cargo setup --no-extension`, then
    `recog service stop copilot-supervisor` and
    `recog service start copilot-supervisor`. The stop also ends a Copilot
    session that is running; after a restart alone it would keep what it
    started with until its meeting ends.
- **GigaAM v4 comes from wavo's own list of models.** With
  `model = "gigaam-v4"` under `[asr]`, `cargo setup` downloads v4 once more
  (255 MB), now from `vladkens/gigaam-v4-e2e-rnnt-gguf`; today that is the
  same file byte for byte. The old copy,
  `models--70sh1--gigaam-v4-e2e-rnnt-gguf` in the Hugging Face cache (by
  default `~/.cache/huggingface/hub`), can then be deleted. v4 is now handled
  as v3 is: a download takes the repository's latest revision and wavo checks
  the size of what it downloads, but a file already in the cache is used as
  it is, without the SHA-256 check Recog made before. If the live log then
  says the model is not a GGUF file, delete
  `models--vladkens--gigaam-v4-e2e-rnnt-gguf` from the cache and run
  `bin/recog prefetch`. v4 now runs on the Zapformer code as merged into
  wavo: on 300 recordings the text was the same, and in 3-second pieces one
  word of 300 recordings changed, at the same speed and memory. Run
  `cargo setup` and `recog service restart`.

## 2026-12-01

### Action required

- **The web UI answers only under its own names.** The web server refuses,
  with 403, a request whose `Host` is not `localhost`, an IP address or the
  host of an origin in `[web] extra_ws_origins` (`RECOG_EXTRA_WS_ORIGINS`).
  Before, a web page whose DNS name was pointed at your computer (DNS
  rebinding) could read every meeting and change settings through your
  browser. Nothing changes if you open the UI at `127.0.0.1:9080` or
  `localhost:9080`, by an IP address, or under a name whose origin is already
  in `extra_ws_origins`, which the live transcript needed anyway. If you open
  it under another DNS name (a reverse proxy, a name from `/etc/hosts`) and
  get 403, add that origin to `config.toml`, for example
  `extra_ws_origins = ["https://recog.example.org"]` in `[web]`. A reverse
  proxy must pass the browser's `Host` on, port included (nginx:
  `proxy_set_header Host $http_host;`; its default sends the upstream's name,
  and a DNS name there is refused). Every host in `extra_ws_origins` is now a
  name the web server answers to, so take conference hosts out of that list.
  A built-in host needs no entry at all, and a Jitsi or Element host belongs
  in `[conferences]`, which admits its pages to the WebSockets without that.
  Leave in `extra_ws_origins` only an origin `[conferences]` refuses by its
  rules (docs/conference-hosts.md; one with a port, for example) and what
  other integrations need. Run `cargo setup` and `recog service restart`.

- **The `recog-meetings` search skill follows Privacy.** While the Privacy
  toggle is on, the skill shows speakers and participants as `speaker_N`,
  numbered in each meeting separately, and refuses `--speaker` and
  `--list-speakers`, which would tell which number is whom. Before, it gave
  real names to the Claude Code or Codex session that called it. A copy
  installed with `npx skills add` does not update itself: run
  `npx -y skills add materkey/recog@recog-meetings -g -a claude-code codex -y`
  again. A skill linked to the checkout changes with `git pull`.

### Changed

- The per-meeting WebSocket `/api/meetings/{id}/watch` checks the page's
  origin as the live stream does: only the web UI and the conference hosts'
  pages may open it, and a page of any other site can no longer follow a
  meeting's new transcript lines through your browser. The web UI does not
  use this socket; a page of your own that does needs its origin in
  `extra_ws_origins` unless it is `http://localhost:9080` or
  `http://127.0.0.1:9080`. Run `cargo setup` and `recog service restart`.

## 2026-11-29

### Action required

- **The quality gate also compares Rust functions by structure.** A function
  written again under other names is now a duplicate pair like one copied to the
  letter (docs/quality.md). The gate runs jscpd 5.4.3 for it: before the next
  `RECOG_QUALITY_BASE=… ./scripts/check.sh` or `scripts/quality.py`, run
  `npm ci --prefix deploy/node` again. Nothing changes for an installation that
  does not run the gate.

## 2026-11-28

### Changed

- Refining a microphone or standalone system-audio turn now keeps words that
  start in the half-second overlap after a chunk with no transcript row. Run
  `cargo setup` after `git pull`.

- Microphone transcripts and system audio recorded outside a conference now
  show a preliminary line for each short chunk.
  After a pause, Recog recognizes the whole turn and corrects the lines together,
  including words repeated where chunks overlap. Run `cargo setup` after `git pull`.

- Local recognition and the local fallback for a remote gateway again default
  to GigaAM v3. On a music-only recording, v4 produced words in all 49 chunks
  above the voice activity threshold, compared with 3 of 49 for v3. The earlier
  benchmark used speech recordings. After `git pull`, run `cargo setup`. With
  the default settings it reuses cached v3 weights and downloads them (about
  274 MB) only if missing. To use v4, set `model = "gigaam-v4"` in the `[asr]`
  section of `config.toml`. The optional gateway keeps its own model.

## 2026-11-26

### Changed

- A Copilot session that its provider refuses for usage (Claude's
  `You've hit your … limit`, the chip at 🔴 blocked) no longer stays blocked
  after you save another model, effort or provider for the Copilot: it starts
  again at once with them. A session started before this update is not
  restarted this way; it ends with its meeting. Run `cargo setup` and
  `recog service restart copilot-supervisor`.
- A transcript line that the refine (the second, word-timed recognition of a
  participant's last seconds) confirmed word for word is now marked refined
  too: during a call it no longer stays dimmed with «Предварительная
  расшифровка — будет уточнена» for good. Run `cargo setup` and
  `recog service restart`.
- What a participant said in the last seconds before a meeting ends, or
  before its conference tab reloads, is now refined into that meeting
  instead of staying preliminary. Run `cargo setup` and
  `recog service restart`.
- During a call the web UI shows as preliminary only the lines a refine will
  rewrite, those from a participant's own audio. Your microphone and the
  mixed system audio (before the participants' own audio arrives) are final
  as written, and so are lines written before this update. Run
  `cargo setup` and `recog service restart`.

## 2026-11-24

### Changed

- At **По кнопке и после каждой встречи** a new installation also starts the
  Copilot for every conference, which gives hints during the call: its `.env`
  no longer carries `RECOG_COPILOT_AUTOSPAWN=0`. The Copilot needs `tmux` and
  Claude Code or Codex; without them a meeting starts none and the Copilot
  supervisor's log says what is missing. An existing installation keeps the
  line: to get the Copilot on calls, remove `RECOG_COPILOT_AUTOSPAWN=0` from
  `.env`, choose that level and run `recog service restart copilot-supervisor`.
- How far Recog may send transcripts to Claude Code or Codex is now one
  choice, **AI-функции** in **Settings → Промпты и модели**: **Выключено**
  (nothing is sent, and the controls that would send it are hidden), **Только
  по кнопке** (AI analysis, questions about a meeting, meeting titles and the
  Copilot run only when you start them; nothing is made by itself after a
  meeting, and the Copilot cannot be started during a conference) or **По
  кнопке и после каждой встречи** (everything, as before). A new installation
  asks when the web UI first opens and sends nothing until you answer; an
  existing installation with a finished recording keeps everything as it was.
  Run `cargo setup` and `recog service restart`.

## 2026-11-23

### Action required

- Linux: Recog now comes from apt and pacman repositories kept in GitHub
  Releases, and its packages have versioned names; from the next release the
  fixed names `recog-amd64.deb` and `recog-x86_64.pkg.tar.zst` are no longer
  published. Connect the repository once as the README shows, and
  `sudo apt upgrade` or `sudo pacman -Syu` will update Recog with the system.
- Linux packages: after installing this version, open **Set up Recog** once
  more. From then on, installing a newer package moves your services to it by
  themselves: at once if you are logged in, otherwise at your next login, and
  only after the call if one is being recorded. `recog update` on a package
  installation names the package manager command instead of downloading an
  archive over the package.

### Changed

- Meeting titles, questions about a meeting and saved summaries no longer fail
  when their provider is missing or refuses, for example on a spent Claude or
  ChatGPT subscription: the other of Claude Code and Codex answers, and the
  result names it. With only one of them installed, all of these work. A
  scenario whose provider you chose in **Settings → Промпты и
  модели** keeps asking only that provider; tick **Если провайдер не
  установлен или отказал, ответит другой** to allow the other. **Готовность
  установки** shows whether either is installed.

- Copilot runs on Codex when Claude Code is not installed: the Copilot
  scenario in **Settings → Промпты и модели** now offers Claude and Codex, in
  that order, and the first one installed runs it. On Codex it keeps your login
  but not your personal `AGENTS.md` or MCP servers. Run `cargo setup` (or
  install the release) to get the new `recog-copilot-codex` program; with only
  Claude Code installed nothing changes.

- The `recog-meetings` search skill installs for Codex as well:
  `npx -y skills add materkey/recog@recog-meetings -g -a claude-code codex -y`.

- On Linux, `curl -fsSL https://recog.vkkovalev.work/install.sh | sh` connects
  the package repository to apt or pacman, installs Recog and sets it up for
  you; running it again is safe. It replaces the earlier installer, which
  unpacked the archive itself, and the landing page shows it instead of
  package downloads.

- The Linux packages add **Recog** to the applications menu, which opens the
  meeting transcripts at http://127.0.0.1:9080 in the browser. **Set up Recog**
  opens them when setup succeeds and keeps its terminal open until you press
  Enter, so the result and any error stay readable. Install the new package
  to get both.

- When the services belong to another installation, such as a git checkout,
  the Finder app names its folder and shows the command that removes its
  services, with a button to copy it; after that **Проверить снова** offers
  to install from the app. It used to say only that the installation was
  unavailable. The app still never removes the other installation's services
  itself.

- The Copilot panel on the conference page no longer has a **Dismiss** button
  under Claude's replies; **Copy** stays. Rebuild the extension (`cargo setup`
  does it) and reload it in Chrome.

## 2026-11-22

### Changed

- The web UI fits a phone. On a screen up to 768 px wide the meeting filters
  wrap instead of running off the side, which made the browser shrink the
  whole page; the title of a view stands above its controls; a meeting's
  transcript scrolls with the page, and the live transcript takes what the
  screen has left. On a touch screen the controls are at least 44 px high.

- A notification of the web UI, such as the one after **Copy**, is as tall as
  its message. It used to cover the page from top to bottom until it went away.

- Linux releases include downloadable packages for apt and pacman. Install the
  file with your package manager, then open **Set up Recog** in the applications
  menu to configure the services for your user. If the package manager has just
  installed a sound server, setup can activate its socket in the current login.

## 2026-11-21

### Changed

- The Finder app now checks GitHub Releases with Sparkle. Choose **Recog →
  Проверить обновления…** to check manually or change automatic checks in the
  same menu. Users of the original 0.2.0 disk image need to replace Recog.app
  once from the first Sparkle-enabled disk image.
- Homebrew downloads the prebuilt Mac archive directly from the public GitHub release.
- A macOS disk image includes the Finder application, release runtime and FFmpeg
  for playback. Drag Recog into Applications and open it to set up the services
  and their permissions. Meetings and settings stay in their user directories.

- The macOS release includes ad-hoc-signed Recog and Zoom helper apps. Homebrew
  and archive installs no longer need Swift. Run `recog update` as usual.
  Setup preserves an existing valid app with the same source stamp and bundle
  metadata, including a locally built app from 0.1.5. If a future update
  changes the permission holder itself, macOS may ask for access again.
- On a Mac, interactive setup now shows a native permissions window with the
  current state of each grant, individual request buttons and links to System
  Settings. Reopen it from the local web readiness panel or with
  `recog setup --permissions`. Remote terminals keep the text guide.

## 2026-11-19

### Changed

- Recog has a microphone icon in macOS permission settings. Run setup to rebuild
  the launcher. With ad-hoc signing, macOS may ask for the capture permissions
  again after this update.

## 2026-11-18

### Changed

- The prebuilt macOS audio and permission helpers target macOS 13 on Apple
  Silicon, independently of the release builder’s macOS version.

- A conference now records the default microphone alongside system audio on
  Linux. Previously an install using the default input opened only the output
  monitor. After upgrading, both tracks start when the conference joins.

- With native Zoom enabled, setup now checks Accessibility through Recog Zoom
  Helper itself. The terminal and web readiness checks show its current grant.

- Archive installations now use the current GitHub CLI login to update from a
  private release. Install `gh` and sign in with repository read access. To
  upgrade from the 0.1.0 standalone archive, download the newer archive once
  with `gh release download` and run its `bin/recog setup`.

- **Action required after pulling this update:** run `cargo setup` once. Use
  `recog service start|stop|restart|status`, `recog service logs [name]` and
  `recog copilot` in place of `./recog-service.sh`.
- Release archives include the programs and unpacked Chrome extension. Their
  `bin/recog setup` installs into a stable user directory.
- Open Settings → Готовность установки in the web interface to check capture
  permissions, required programs and services.
- On macOS, `recog setup --permissions` walks through microphone and system
  audio access under the installed Recog launcher. `recog doctor` reports each
  grant separately. Run setup once to install the permission probe.
- From a checkout, use `cargo setup` to build and install, and `recog update`
  for a fast-forward update. Both defer installation during a conference.
- After rebuilding, `recog service` can install, start, stop and restart the user
  services, display status and follow logs. `recog doctor` checks the installed
  programs, configuration and running transcription services.
- **Action required:** replace `scripts/backup-data.sh` and `scripts/migrate-data.py`
  in scheduled commands with `recog backup` and `recog migrate-data`.
- `recog backup` creates a snapshot of meetings and private settings. The
  `--with-logs`, `--dest` and `--remote` options are available after rebuilding.
- `recog migrate-data` previews a move of legacy data out of the checkout.
  After stopping writers, `--apply` moves the entries on the same filesystem.
- New installations open audio capture only during supported conferences. Setup
  keeps the recording flag of an installed live unit. After `git pull`, rebuild
  with `./setup.sh` to use `recog live --conferences-only`.
- Run `bin/recog copilot` after setup to launch Claude Code in the terminal with
  the same agent, model and channel as a meeting session. Answer startup prompts
  directly in the terminal.
- Run `recog service render DIR` after rebuilding to preview the four service
  definitions in a directory without contacting the service manager.
- Setup and service activation now work without tmux or Claude Code. After
  `git pull`, run `./setup.sh` as usual. Only Copilot needs these tools.

## 2026-11-12

### Changed

- **Calls on the conference hosts of `config.toml` are transcribed again.** Since
  the live process became Rust (2026-11-08) its bridge admitted only the built-in
  hosts and `[web] extra_ws_origins`, and refused the extension on every host of
  `[conferences]` (`Rejected WS connection: disallowed origin` in the live log):
  a call on your own Jitsi or Element had no transcript. Run `./setup.sh`, which
  rebuilds `bin/` and restarts the services.
- **A Copilot whose model is out of usage shows 🔴 blocked.** When Claude refused
  every message for a usage limit (`You've reached your Fable limit`), the chip
  stayed 🟢 online and a question waited for an answer that never came. Switch the
  Copilot's model in Settings, or `/model` in its session; the chip turns green
  with the next answer.
- **A summary or other AI result that Claude refused says why.** It showed
  "Claude CLI error: Unknown error" when Claude was out of usage or did not know the
  model, because Claude prints the reason where its answer would go; that reason is
  now the error, e.g. "You've reached your Fable limit".

## 2026-11-11

### Changed

- **The Privacy button shows again whether it is on.** Pressed, it is filled with
  the accent colour on the meeting page and on the live page. The setting itself
  was saved all along; only the colour was missing. Reload the open page once.
- **Buttons that delete or stop are red again, and the Copilot panel's buttons
  small.** Delete on the meeting page, "Очистить профиль", "Сбросить сценарий"
  and the Copilot's Stop looked like ordinary buttons; Stop and "Открепить" were
  as large as the buttons of a page.
- **Every meeting's source is shown as a badge.** In the meetings list a source
  without a colour of its own (`callrec`, `obs-export`, `zoom-export`, `jitsi`,
  `vas3k`, any importer's) was plain text; it now has the grey badge that a
  meeting without a source had.

## 2026-11-10

### Changed

- **The installation's Claude and Codex models are settings of `config.toml`.**
  `[ai] claude_model` and `codex_model` name the model each provider's scenarios
  run on until Settings saves one; `CLAUDE_MODEL` and `CODEX_MODEL`, from the
  environment or `.env`, still override them, so nothing has to be moved. The
  summary and the title written when a meeting ends now use these models too:
  the live process read neither `.env` nor the file and ran on the shipped
  defaults, while the web server honoured `.env`. `.env.example` no longer sets
  `CODEX_MODEL`, so a new installation runs Codex on the shipped model. A `.env`
  created from the earlier example still holds the line: delete it if those
  summaries and titles should stay on the shipped model. A model with a space or
  a leading dash stops `./recog-service.sh start` with the key's name.
- **`setup.sh` no longer creates `recog/web/.env`.** No program reads that file:
  only the `.env` at the checkout's root is loaded. Its example
  `recog/web/.env.example` is gone, and with it the last tracked file of `recog/`.
  An existing `recog/web/.env` has no effect: `CLAUDE_MODEL`, `CODEX_MODEL` or
  `CODEX_REASONING_EFFORT` you meant to set there belong in the root `.env`, and
  `AI_PROVIDER` and the `OPENROUTER_*` keys are read by nothing. You may delete the
  file and the `recog/` directory, where only Python's `__pycache__` can remain;
  `scripts/backup-data.sh` still copies the file while it exists.

## 2026-11-09

### Action required

- **The Rust workspace is at the checkout's root.** `Cargo.toml` and `Cargo.lock`
  moved there from `rust/`, and the crates to `crates/`. After `git pull` run
  `./setup.sh` as usual: cargo now builds into `target/` at the root and compiles
  everything once more. To keep the dependencies' builds, move the old directory
  first (`mv rust/target target`); otherwise delete it, nothing reads it any more
  (`rm -rf rust`). cargo runs from the root without `cd rust` (`cargo test
  --workspace`), a relative `CARGO_TARGET_DIR` counts from the root, and the
  optional ASR server's programs are built into `target/release/`: a unit that
  starts them from `rust/target/release/` must name the new place.
- **The web UI, the prompts and the Swift sources lie in their crates.** What
  `recog/` held went to the crate it belongs to: `recog/web/static/` is
  `crates/recog-web/static/`, `recog/prompts/` is `crates/recog-ai/prompts/`,
  `recog/desktop/bootstrap.js` is `crates/recog-desktop/bootstrap.js`, and the Swift
  sources of `recog/native/macos/` are in `crates/recog-live/macos/` (the
  ScreenCaptureKit helper, the launcher) and `crates/recog-zoom/macos/` (the Zoom
  helper). The running services read the web UI and the prompts where they were, so
  the web page and the AI summaries fail between `git pull` and the restart: run
  `./setup.sh` right after the pull (it rebuilds and restarts what was running). A
  prompt of your own kept in `recog/prompts/` must move to `crates/recog-ai/prompts/`.
  The Swift code did not change: `Recog.app` and `RecogZoomHelper.app` are not rebuilt
  and keep their permissions; `sck_audio_capture` is compiled once more.
- **The quality gate measures Rust.** `RECOG_QUALITY_BASE=… ./scripts/check.sh` and
  `scripts/quality.py` (docs/quality.md) now score the CRAP and duplicates of the
  production Rust under `crates/<crate>/src/` (test modules left out) next to the
  JavaScript, with coverage from `cargo llvm-cov` over the workspace's tests; the
  Python coverage is gone and pytest runs once, pass or fail. A contributor running
  the gate needs `cargo install cargo-llvm-cov` (CI pins 0.9.1) and `rustup component
  add llvm-tools-preview` (a toolchain without rustup: point `LLVM_COV` and
  `LLVM_PROFDATA` at its own `llvm-cov` and `llvm-profdata`), then `python3 -m pip
  install -r deploy/python/requirements-quality.txt` again: `pytest-cov` and
  `coverage` left it, `pytest` and `tree-sitter-rust` are pinned in it.
- **Rebuild and reload the browser extension.** Its debug panel put the current
  speaker's name and the meeting URL into the conference page as markup, so a
  participant whose display name held HTML could run script on that page; the
  popup did the same with names, times and transcript text. Both now insert them
  as text. `./setup.sh` rebuilds `browser-extension/dist/`; then press Reload on
  the extension in `chrome://extensions`.

### Changed

- **Meeting page: playing a segment while another is still loading** no longer
  leaves the first play button disabled until the page re-renders; it returns to
  play at once.
- **A KTalk participant's transcript audio stays on one source.** Once the
  extension had moved a participant's audio to the call's receiver track, every
  later update of that participant's track moved it back to the stream wrapping
  the track, and the 4 s pause between moves kept it there, so the source flipped
  at every update. It now stays on the receiver track while that track lives.
  Rebuild and reload the extension: `./setup.sh`, then Reload in
  `chrome://extensions`.
- **A corrected line in the floating panel loses its `(?)` mark.** When the
  bridge named the speaker of an uncertain line on Jitsi, Element Call, Google
  Meet or Zoom, the panel renamed the line but left `(?)` or `(🔇?)` after its
  text. Rebuild and reload the extension as above.
- **The extension attaches to a call once.** About 2 s into every call it let go
  of everything it had attached to the call and attached it again; on KTalk that
  tore down and rebuilt every participant's transcript audio, dropping what had
  not yet been sent. It now attaches once and again only when the call changes or
  ends. Rebuild and reload the extension as above.
- **`meetings/.lock` in the data directory.** The live process and the web server
  now rewrite a meeting's `meta.json` and `index.json` in turn, under an `flock` of
  this empty file, so a title stored from the web UI no longer undoes what the live
  process wrote at the same moment, or the reverse. Nothing to do; leave the file.

## 2026-11-08

### Action required

- **recog no longer installs or runs Python.** The Python modules that had a Rust
  replacement are gone, and so is the Python installation: `./setup.sh` always
  builds the programs of `rust/` with cargo into `bin/` and the units run them (what
  `[install] runtime = "rust"` did). After `git pull`: install Rust with
  [rustup](https://rustup.rs) if `cargo` is missing, delete `[install] runtime =
  "python"` from `~/.config/recog/config.toml` if you set it (setup stops on it),
  run `./setup.sh`, then check `./recog-service.sh status`. `venv-gigaam` is no
  longer used and can be deleted once the services run on the new units. The
  `runtime` keys of `[live]`, `[web]` and `[copilot]` and `[live] mic_worker` are
  still accepted and do nothing; ASR runs on wavo, or with `[asr] backend =
  "remote"` on the gateway with wavo as its fallback, and `"local"` is ignored with
  a line in the live log. What stays in
  Python is not part of the installation: the quality gate's tools and the
  maintenance scripts under `scripts/`.
- **The optional ASR server is Rust only.** `recog/asr_server/` is gone with its
  requirements file (`deploy/python/asr-server.txt`), and with it speaker
  diarization. A server still started as `python -m recog.asr_server.gateway` or
  `python -m recog.asr_server.gigaam_backend` stops starting after `git pull`: build
  `cd rust && cargo build --release -p recog-asr-server` and start
  `rust/target/release/recog-asr-gigaam` and `recog-asr-gateway` instead, with the
  same environment (docs/asr-server.md); its venv can then be deleted.

### Changed

- **The optional ASR server without Python (opt-in).** `rust/recog-asr-server`
  builds `recog-asr-gateway` and `recog-asr-gigaam`, which replace `python -m
  recog.asr_server.gateway` and `python -m recog.asr_server.gigaam_backend` with the
  same environment variables, ports and answers; the backend runs GigaAM on wavo and
  downloads its model into the Hugging Face cache on first start. They have no
  speaker diarization: `/healthz` says `"diarization": false` and diarized requests
  get 503, as from the Python backend without pyannote. Nothing changes for an
  existing server until you switch: `cd rust && cargo build --release -p
  recog-asr-server`, then start the binaries from `rust/target/release/` instead of
  the Python modules (docs/asr-server.md).

- **The Rust live process runs remote ASR.** With `[asr] backend = "remote"` the
  Rust live process now sends speech to the gateway of `[asr] remote_url`, falling
  back to wavo while the gateway is down, as the Python one falls back to PyTorch. Before, `[live] runtime = "rust"` stayed on Python with this backend, and
  `[install] runtime = "rust"` ignored it and ran wavo. Only `backend = "local"` now
  keeps the live process in Python. After `git pull`: `./setup.sh` (it rebuilds the
  binary), then `./recog-service.sh restart`. Without `remote_url` the readiness
  check refuses to start the services in both installations.

- **Installing without Python (opt-in).** `runtime = "rust"` under a new `[install]`
  table in `~/.config/recog/config.toml` makes `./setup.sh` build the Rust programs
  with cargo into `bin/` of the checkout, with no venv, pip, torch or GigaAM, and
  makes the service units run those binaries directly (the live one still through
  Recog.app, so the permissions stay with "Recog"). `recog-service.sh` and the
  readiness check then ask `bin/recog` instead of Python. To switch: add the key,
  run `./setup.sh`, check `./recog-service.sh status`; delete it and rerun
  `./setup.sh` to go back. `setup.sh` reads this key itself and never from `.env`:
  setting it there makes the readiness check refuse to start the services. The
  default stays `"python"`, whose units are rendered byte for byte as before
  (docs/usage.md, "Installing without Python").

- **The live process in Rust (opt-in).** `runtime = "rust"` under `[live]` in
  `~/.config/recog/config.toml` (or `RECOG_LIVE_RUNTIME=rust`) makes the live
  service run `rust/recog-live` instead of the Python live process: the same flags,
  meetings, WAVs and bridge, in one process. `./setup.sh` now builds it when cargo is
  installed (on Linux only with the setting set). To try it: `./setup.sh`, set the
  key, `./recog-service.sh restart`. It runs ASR on wavo: with another `[asr]
  backend`, or without the build, the service stays on Python and the log says why.
  No new permission: it still runs under Recog.app. The default stays `"python"`.

- **The web server in Rust (opt-in).** `runtime = "rust"` under `[web]` in
  `~/.config/recog/config.toml` (or `RECOG_WEB_RUNTIME=rust`) makes the frontend
  service run `rust/recog-web` instead of FastAPI, on the same address with the same
  API, live stream and static UI. `./setup.sh` now builds it when cargo is installed
  (on Linux only with the setting set). To try it: `./setup.sh`, set the key,
  `./recog-service.sh restart`. Without the build the service stays on Python and the
  log says so. It also runs the KTalk desktop integration's observer
  (`rust/recog-desktop`). The default stays `"python"`.

- **The Copilot supervisor and MCP channel in Rust (opt-in).** `runtime = "rust"`
  under `[copilot]` in `~/.config/recog/config.toml` (or `RECOG_COPILOT_RUNTIME=rust`)
  makes the copilot-supervisor and copilot-channel services run `rust/recog-copilot`'s
  two binaries instead of Python, with the same tmux session, bridge frames and MCP
  endpoint. `./setup.sh` now builds them when cargo is installed (on Linux only with
  the setting set). To try it: `./setup.sh`, set the key, `./recog-service.sh
  restart`. Without the build both stay on Python and the log says so. The default
  stays `"python"`.

- **macOS: speech recognition runs on wavo by default.** The default of `[asr]
  backend` is now `"auto"`: on a Mac it runs the same GigaAM model on the Rust
  runtime wavo, 6-12 times faster than PyTorch with the same word error rate, once
  `./setup.sh` has built it (it needs cargo: install Rust with rustup). After `git
  pull`: `./setup.sh`, then `./recog-service.sh restart`. Without cargo ASR stays on
  PyTorch and the log says so. To keep PyTorch: `backend = "local"`. Linux keeps
  PyTorch under `"auto"`.

- **macOS: a microphone worker in Rust (opt-in).** `mic_worker = "rust"` under
  `[live]` in `~/.config/recog/config.toml` captures the microphone with
  `rust/recog-mic`, which `./setup.sh` now builds when cargo is installed. The
  Python worker still loses a few milliseconds of audio now and then under the
  service (1-3 holes in half an hour); the Rust one lost none in the same test. To
  try it: `./setup.sh`, set the key, `./recog-service.sh restart`. Without the build
  the Python worker runs and the log says so. The default stays `"python"`.

## 2026-11-07

### Action required

- **macOS, if you use echo cancellation (`[live] echo_cancel`): install Rust and
  run `./setup.sh` after `git pull`.** The canceller is now the Rust port of the same
  Speex build (`rust/speexdsp-aec`), and setup builds its Python module with cargo:
  install it with rustup (https://rustup.rs), then `./setup.sh` and
  `./recog-service.sh restart`. Without cargo setup goes on and the microphone
  stays raw, as it does with echo cancellation off. `pyaec` is no longer a
  dependency; `venv-gigaam/bin/pip uninstall pyaec` removes it.

### Changed

- **Golden session recording (opt-in):** `[live] golden_record = true` records
  each live session into `~/.recog/golden/` for replay when parts of recog are
  rewritten: the extension's frames, and while a conference is on the microphone
  and system audio and the ASR answers. It holds the meeting's voices and words,
  0.5-1 GB per hour of meeting. Sessions older than 14 days are deleted when the
  next one starts; rename a session's directory to end with `-keep` to keep it.

- **With echo cancellation on, what the speakers play rarely reaches your name.**
  A loss of under a millisecond in the microphone left its audio misplaced against
  the speakers' for seconds, and the echo came through in short fragments: on a
  podcast from the MacBook speakers, 14 of 239 lines; now 2. Run
  `./recog-service.sh restart` after `git pull`.
- **System audio is no longer put under your own name.** When the conference marked
  you as the speaker (your microphone hearing what the speakers play, a podcast for
  one), the system audio of that moment was attributed to you; it now goes to a
  remote participant or stays "Unknown".
- **System audio with no one else in the call is "Системный звук".** Alone in a
  call, or outside any call, what the computer plays was "Unknown (?)"; it now has
  its own speaker, without the uncertainty mark. With others in the call, an
  unattributed line is still "Unknown".

- **ASR backend `wavo` (opt-in): the same GigaAM on a Rust runtime, 4-12 times
  faster, with half the memory.** Set `[asr] backend = "wavo"` in
  `~/.config/recog/config.toml` (or `RECOG_ASR_BACKEND=wavo`), install Rust with
  rustup (https://rustup.rs), run `./setup.sh` (it builds `rust/wavo-asr-py`) and
  `./recog-service.sh restart`. The first start downloads the 274 MB model into the
  Hugging Face cache. Its WER matches PyTorch's within 0.06 points
  (`docs/experiments/2026-11-07-rust-asr-runtimes.md`); a refine cannot be stopped
  part-way, which at 60-100 ms it does not need. Back with `backend = "local"`.

- **Echo cancellation gives the same output as before, with less load.** The port
  is bit-exact with pyaec 1.0.1 and runs a block in about a third of the time,
  without holding Python's interpreter lock.

## 2026-11-06

### Action required

- **Restart the services after `git pull`:** `./recog-service.sh restart`.

### Changed

- **A Codex summary or title no longer fails with "Reconnecting... 2/5".** Codex
  reports its own network retries that way; the answer it delivered after the
  retry was thrown away. Generation now fails only when Codex gives up.
- **The meeting page's Спросить button is now Ask**, like the other buttons beside
  it. The send button inside the question panel keeps its name.
- **The Настройки menu in the top right corner is now Settings**, like the Meetings
  and Live links beside it. Its items keep their names.
- **The meeting page shows the source as plain text.** It carried the coloured
  background of the meeting list's source badge, stretched across its column.

## 2026-11-05

### Action required

- **Restart the services after `git pull`:** `./recog-service.sh restart`.

### Changed

- **A large KTalk meeting no longer loses the participants who joined first.**
  When speech recognition fell behind, their audio was dropped for the rest of the
  meeting while later arrivals were still transcribed. The oldest audio is now
  recognised first, and audio dropped because recognition is behind is reported in
  the live log.
- **Silent participants no longer hold up speech recognition.** Each attached
  participant streams audio, muted or not, and all of it went to recognition,
  which fell behind with dozens of participants. Silence is no longer recognised.

## 2026-11-02

### Action required

- **Run `./setup.sh` after `git pull`, then reload the extension:** the KTalk fix
  below is in the extension.
- **Restart the web service after `git pull`:** `./setup.sh` does it, or run
  `./recog-service.sh restart-web`. Playing an imported call or a call recorded as
  one file needs the new server code.

### Changed

- **An imported phone call can be played.** The play buttons use the call's
  `audio_me.m4a` and `audio_them.m4a`, each for its own side.
- **A phone call recorded by Samsung says so.** Its details show `Записано: Samsung`.
- **A call recorded as one file can be played.** The play buttons fall back to the
  meeting's `audio_mix.m4a`, and a line stops where the other side's reply starts.
- **A KTalk participant who shares a screen with sound stays in the transcript.**
  The extension used to switch to the screen's audio track and stay on it until
  the end of the meeting, so the participant's speech was lost. It now listens
  only to the microphone track, and the screen's sound is not transcribed as
  their speech.

- **The meeting list can hide orphan recordings.** The source filter has a new
  choice, **All except Orphan**.

- **A meeting page can answer questions about the meeting.** **Спросить** opens a
  panel beside the transcript; times in an answer scroll to the replica they cite.
  Run `./recog-service.sh restart-web` after `git pull`.

## 2026-10-31

### Action required

- **Run `./setup.sh` after `git pull`:** it installs the new dependency `pyaec`
  and rebuilds `sck_audio_capture`. Without `pyaec` nothing breaks; echo
  cancellation just stays off with a line in the log.

### Changed

- **Echo cancellation for the built-in speakers, off by default.** With
  `echo_cancel = true` under `[live]` in `~/.config/recog/config.toml` and
  `./recog-service.sh restart`, what the speakers play no longer reaches the
  transcript under your name. Headphones, another output, a muted output and a call
  playing elsewhere leave the microphone exactly as it was. The log says
  `[mic] Echo cancelling` and `[mic] Back to the raw microphone`. It stays off by
  default until it has been checked on real calls and headphones.

- **On macOS the microphone runs in a child process.** The live process lost
  0.4–0.6% of the microphone's audio whenever it was busy, in pieces that no log
  showed; the transcript and `audio_mic.wav` now hold all of it. The process
  appears as `mic_worker.py` next to the live service and needs no new permission.
  A hole that still happens is logged as `[mic] … ms hole in the captured audio`.
  Run `./recog-service.sh restart` after `git pull`.

## 2026-10-30

### Changed

- **The Copilot dialog in the web UI is shared between tabs.** Every tab on
  `#/live` shows the questions and replies of the others, and a new or reloaded
  tab gets the last 200 of them when it connects, also questions asked from the
  extension's panel. The history lives in the frontend service's memory and
  ends with it. Run `./recog-service.sh restart` after `git pull`, then reload
  open tabs.
- **The Copilot panel moves, resizes and detaches.** Drag it by the header and
  resize it by any edge or corner; the place is remembered. **Открепить** opens
  it in a window of its own on top of other tabs and applications (Chrome and
  Edge, on `127.0.0.1` or HTTPS; elsewhere the button is hidden). The tab that
  opened the window has to stay open. Reload the page after `git pull`.

## 2026-10-27

### Action required

- **One installation config, `~/.config/recog/config.toml`**
  ([docs/configuration.md](docs/configuration.md); `4f793bc`, `c3a3381`).
  Copy [`deploy/config.example.toml`](deploy/config.example.toml) there and
  move into it:
  - conference hosts and aliases from `.local/conference-hosts.json`
    (`jitsi`/`matrix` → `[conferences]`, `source_aliases` →
    `[sources.aliases]`), then delete the old file. It is still read, with a
    warning, while `config.toml` does not exist; with both present the
    services refuse to start;
  - non-secret settings from `.env`: `RECOG_ASR_*`, `ASR_PENDING_BUFFER_CAP_S`,
    `DEDUP_MAX_GAP_S`, `RECOG_PULSE_MONITOR_SOURCE`, `RECOG_ZOOM_APP`,
    `RECOG_COPILOT_*`, `RECOG_BRIDGE_WS_URL`, `RECOG_EXTRA_WS_ORIGINS`,
    `EXTERNAL_MEETINGS_PATHS`, `RECOG_CODESIGN_IDENTITY` → `[asr]`, `[live]`,
    `[copilot]`, `[web]`, `[macos]`, then delete the lines from `.env`.

  `.env` and the process environment still override the file; a setting with
  a different value in both places is reported at every start
  (`recog: … overrides … of config.toml`). `.env` keeps secrets.
- **Importer source names are no longer built into the web UI** (`f085c81`,
  `3d9cf42`). Limitless, KTalk Export and Zoom Export show their raw source
  name until named in `[sources.labels]`, e.g. `limitless = "Limitless"`.
  `RECOG_SOURCE_LABELS`, which existed for part of that day, is gone.
- **A malformed setting stops startup**, naming the variable (`dca7d7c`):
  `RECOG_TORCH_THREADS` that is not a positive integer (was ignored), a flag
  outside `1/0`, `true/false`, `yes/no`, `on/off` (an unknown word used to
  turn `RECOG_COPILOT_AUTOSPAWN` on), a number that does not parse. Check the
  output of `./recog-service.sh restart`.
- **The extension build needs Python 3.11 or newer** (`4f793bc`): it asks
  `python -m recog.install_config` for the conference hosts, using
  `RECOG_PYTHON`, else `venv-gigaam/bin/python`, else `python3`.
- After pulling: `./recog-service.sh restart`, and
  `npm run build --prefix browser-extension` when conference hosts moved.
  [Updating an install](docs/usage.md#updating-an-existing-install) now reads
  this file instead of carrying one update's steps.

### Changed

- `RECOG_ZOOM_APP=true` enables the Zoom application source; only `1` did.
- `scripts/backup-data.sh` also saves `config.toml` (`232162e`).

### Development

- Quality gate: the CRAP ceiling is 10 (was 15), and production JavaScript is
  measured too. Install `npm ci --prefix deploy/node` and
  `npm ci --prefix browser-extension`; start a JavaScript callback on its own
  line ([docs/quality.md](docs/quality.md)).
- Code reads settings from `INSTALL_CONFIG` (`recog/install_config.py`),
  never from `os.environ`; tests monkeypatch a field.

## 2026-10-21

### Action required

- **macOS: the live service runs under `Recog.app`** (`bd0693f`), so Screen
  Recording and the microphone belong to "Recog" and survive Homebrew Python
  upgrades. Run `./setup.sh` (it builds the bundle), then
  `./recog-service.sh install` and `./recog-service.sh restart`, and allow
  "Recog" when macOS asks. `scripts/deps.sh` refuses to start the live service
  without the bundle.

## 2026-09-05

### Action required

- **Personal data moved out of the checkout** to `~/.recog` (`f7c6c5e`).
  An existing install keeps its data in the checkout, with a warning, until
  migrated: stop the services, run `scripts/migrate-data.py` (dry run), then
  `--apply`, `./recog-service.sh install` and `./recog-service.sh restart`
  (CLAUDE.md, "Data directory").
- **Repository layout reorganized** (`d156407`): re-render and restart the
  services ([docs/repository-layout.md](docs/repository-layout.md#updating-an-existing-checkout)).
- **Conference hosts are installation settings** (`3f7c626`): a Jitsi or
  Element server other than the built-in ones must be configured locally
  ([docs/conference-hosts.md](docs/conference-hosts.md)) and the extension
  rebuilt. Chrome loads the built extension from `browser-extension/dist/`;
  replace a registration that points at the source directory.
