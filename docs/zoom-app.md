# Zoom application (macOS)

The Zoom web client is covered by the Chrome extension. The Zoom application is
a native program the extension cannot see, so a separate source reads its
Accessibility tree and reports the meeting to the bridge as source `zoom`:
participants, mute state and the active speaker. Recording, attribution,
Copilot and increments then work as for any other conference.

Nothing is installed into Zoom and nothing is visible to the meeting organizer
or the other participants. No Zoom account setup is involved.

## Enable

It is off by default. Add to `.env` in the checkout and restart:

```
RECOG_ZOOM_APP=1
```

```bash
recog service restart
```

`live --zoom-app` does the same for a manual run. For a check without the live
pipeline, run `cargo run --release -p recog-zoom --bin recog-zoom-app` from the checkout's root while the live service is up.

### Accessibility permission

The Accessibility tree is read by a small helper application, **Recog Zoom
Helper** (`RecogZoomHelper.app` in the checkout, built on first use from
`crates/recog-zoom/macos/zoom_ax_probe.swift`; needs `swiftc`). The permission
belongs to that application, not to Python or the terminal, so it is granted
once and is the same for the service and for a manual run.

On first start macOS shows "Recog Zoom Helper would like to control this
computer using accessibility features". Choose **Open System Settings** and
switch on **Recog Zoom Helper** under Privacy & Security → Accessibility.
Nothing has to be restarted afterwards: the grant is picked up within about
15 seconds. (A running helper cannot see it — macOS answers from a per-process
cache — so, while the permission is missing, the helper exits and a fresh one
is started every 15 seconds; only the first start shows the dialog.) Until
then the log says:

```
[zoom-app] "Recog Zoom Helper" has no Accessibility permission — Zoom meetings are not detected (System Settings → Privacy & Security → Accessibility)
```

The log lines `[zoom-app] …` in `live.stderr.log` name the current state: no
permission, Zoom not running, no meeting, meeting detected.

**When the permission has to be granted again.** macOS recognizes the helper by
its code signature. By default the helper is signed ad hoc, which makes the
signature a hash of the helper itself. It stays the same across a Python
upgrade, a new virtual environment, a checkout, and a rebuild from unchanged
code — two builds of the same source were checked to carry the same signature.
It changes when the helper's code changes (an update of recog that touches
`zoom_ax_probe.swift` beyond comments, or a new Xcode that compiles it
differently). Then the log reports the missing permission again: remove the
old "Recog Zoom Helper" entry in the Accessibility list and switch on the new
one. To keep such changes rare the helper only reports what the tree says —
the described tab groups with their children, the title of the meeting
window, the account button and, during a meeting, the titles of the menu
bar's items; what any of it means is decided in
`crates/recog-zoom`, so a change in Zoom's wording is followed without
touching the helper.

A signature that survives code changes needs a certificate macOS trusts for
code signing: set `RECOG_CODESIGN_IDENTITY` in `.env` to its name
(`security find-identity -v -p codesigning` lists what you have), for example
`Developer ID Application: …` from an Apple Developer account. A self-signed
certificate works only after you mark it trusted for code signing in Keychain
Access; without that `codesign` rejects it ("no identity found"). recog does
not create such a certificate for you: its key would let any program running
as you sign a look-alike helper and inherit the Accessibility permission.

## What to expect

Checked on Zoom Workplace 7.1.9 with a scripted test meeting, gallery view,
video off:

- Remote speech is attributed to the participant Zoom marks as the active
  speaker. The mark stays on the last speaker during silence. Zoom 7.2.5 words
  the mark only while VoiceOver is on; without it the speaker is the tile Zoom
  raises above the others ("How the tree is read").
- In a meeting of two Zoom marks nobody. The other participant's speech is
  then attributed by the general rule for a single remote participant with
  the microphone on, and those segments carry the uncertainty mark: the name
  is right, but it rests on the participants seen so far, not on Zoom's word.
- The meeting is detected with the window on another Space and with the
  participants panel closed, in gallery view and in speaker view, and while
  someone shares a screen.
- The meeting starts with the first participant tile: the preview shown
  before "Start" is not yet a meeting.
- Only the tiles on screen are readable: one in minimal view, a page of them
  in a small window or a large meeting. Zoom keeps the current speaker among
  them, so the speaker is still found; the participant list is what has been
  seen so far and is not trimmed when someone leaves.
- Leaving is reported once the meeting window has been gone for six seconds.
- Your own microphone is left out of the transcript while it is muted in
  Zoom, also as a webinar attendee, who has no tile and cannot unmute. Checked
  live: the meeting menu's audio item switched between "Unmute audio" and
  "Mute audio" with the menus closed, in step with the own tile.

## How the tree is read

The rules follow the code that words the tree in Zoom Workplace 7.1.9
(`zVideoUI.bundle`, read from an `otool` disassembly and cross-checked with
Ghidra pseudocode), not only what test meetings happened to show:

- **Tile description** (`-[VideoUI accessibilityLabel]`): the display name,
  then `, <audio>, <video>` for an ordinary participant, then `, active
  speaker` while Zoom draws the speaker frame around the tile, then
  optionally `, Local time <time>` and the text of up to two labels shown on
  the tile. `<audio>` is localized: computer or telephone audio, muted or
  unmuted, or "No audio connected". `Video on`, `Video off` and `active
  speaker` are passed through Zoom's `unlocalized` and read the same in every
  interface language.
- **Speaker frame** (`-[ZMMTCustomVideoRenderInfoView enableShowBorderView]`):
  drawn when the tile is the active one, `canShowBorderView` holds and
  `isAllAvailableVideoCountRelationTo:0 count:2 filter:1` does not, a check
  of the number of available videos against two. A meeting of two showed no `active
  speaker` during a minute of the other participant's speech; meetings of
  three and more show it.
- **Speaker mark since Zoom Workplace 7.2.5**: `accessibilityLabel` appends
  `active speaker` only when `[ZMAXHelper isVoiceOverOn]` holds, and the frame
  no longer needs more than two videos (`-[VideoUI
  enableShowBorderForVideoRenderView:]` checks `isActiveVideo`). Without
  VoiceOver no tile words the speaker, but the order of the tiles still tells
  it: `-[ZMMTThumbnailView updateActiveVideoView:]` (`zVideoUIBridge`) sorts
  the tiles on every change of the active one, with a comparison that puts the
  active tile last and leaves the rest equal, whatever their number. On a live
  webinar with two panelists the frame seen in window captures was on the last
  tile, apart from the moments of the switch; a meeting of three or more was
  not looked at. Until somebody has spoken the last tile is just the last one,
  so only a change of the last tile, with the same tiles on screen, names the
  speaker (`crates/recog-zoom/src/raised.rs`). The order is ignored in a
  meeting where Zoom has worded the mark.
- **Name tag** (`ZMMTVRInfoTagView`): a button described by the display name,
  or by `View <name>'s profile` when Zoom can show the participant's profile
  card (`canShowVCard`); that wording is not localized either. A tab group is
  a participant tile when its description starts with the name such a button
  carries. On a live meeting hosted on another account six of the seven tiles,
  the local one included, had the profile form; the scripted test meetings
  had only the bare one.
- A participant with no audio connected is reported as unable to speak, like
  a muted one.
- A room that shows name tags for the people in it words its tile as
  `<room>, <person>, active speaker`, without audio and video. Speech is then
  attributed to the room. Known from the binary only, not exercised.

- **Own microphone** (`-[ZBCUIToolbarAudioComponent updateButtonAccessibility]`
  in `zBusinessUIComponent`): the toolbar's audio button is described as
  `Unmute my audio` / `Mute my audio` / `Join audio`, but the toolbar leaves
  the tree a few seconds after the pointer leaves the window. The meeting
  menu's audio item stays: titled by the `Mute Audio` key of the strings
  files while the microphone is open and `Unmute Audio` while it is muted;
  `Join Audio` counts as muted too, nobody hears an unconnected microphone.
  The wording is read for every language from the strings files, and the
  answer goes to the bridge as `localMicMuted`, which outranks the own tile.
  Other wording says nothing (logged once per meeting): the own tile decides,
  and without one, as for a webinar attendee, the microphone counts as muted.
  That needs the account name: without it the own tile cannot be told apart,
  and the microphone is left to the tiles.
- **Own tile**: the one named like the account, from the account button of the
  main window or, with that window closed, from the single `Name(email)` item
  of the application menu's account submenus. A name changed for one meeting
  does not match, so the own tile then counts as a remote participant.

A tab group that words a participant's state but whose buttons name nobody is
a tile this version cannot name: it is left out, and the log says so once per
meeting, with the tile as the helper reported it:

```
[zoom-app] 1 participant tile(s) ignored: Zoom names them in a way this version does not know, e.g. {…}
```

Limits:

- **Interface language.** The tile description is worded in the Zoom interface
  language. The mute wording is read from the installed Zoom's own
  localization files, so every language it ships is covered; the speaker mark
  is the literal `active speaker` in all of them. Checked live in English; in
  Russian the mute wording was observed on a live meeting, the speaker mark
  was not (the binary passes it through `unlocalized`, and it has no entry in
  Zoom's localization files).
- **Before the first change of speaker.** Without the worded mark nobody in a
  window with several tiles is known to speak until Zoom raises one of them.
  Speech recorded before that is `Unknown` when several remote participants
  have the microphone on. The same holds whenever the tiles on screen change
  (somebody joins or leaves, another page, the way back from minimal view),
  until the next change of speaker, unless the speaker's tile is still the
  last one. Minimal view with its single tile names the speaker at once.
- **Tiles reordered by hand.** Without the worded mark a tile dragged so that it
  becomes the last one in the tree is taken for the speaker until Zoom raises
  another. Follows from the code; not exercised.
- **No meeting number.** The application does not expose it, so every
  application meeting is recorded under `https://zoom.us/app`. Rejoining within
  ten minutes continues the same recording; two different meetings inside that
  window continue it too. A meeting joined through the web client is a separate
  recording.
- **Generated title.** The application offers no reliable topic: the one
  element that carries it showed the free-plan timer ("Meeting  40-minutes")
  on a live meeting. When the meeting ends, the recording is titled from its
  transcript, as recordings outside a conference are. The helper reports the
  title of the meeting window, which is not used: it read "<host>'s Zoom
  Meeting" on the preview of an instant meeting and plain "Zoom Meeting" once
  the meeting ran; a scheduled meeting and a joined one were not looked at.
- **Namesakes merge** into one participant.
- **A meeting that shrinks to two.** A participant who left stays listed,
  with the microphone state last seen. If the third participant leaves with
  the microphone on, two remote participants count as unmuted, the rule for a
  single one no longer applies, and Zoom marks nobody in a meeting of two:
  the remaining participant's speech is then recorded as `Unknown`. Follows
  from the code; not exercised on a live meeting.
- **One source at a time.** While a browser conference owns the recording, the
  application source stays silent and retries every 30 seconds.
- Not exercised: gallery view with more participants than one page holds
  (over 25): the speaker is found only while on the visible page. In speaker
  view Zoom brings the speaker onto the screen, so prefer it in large
  meetings. Breakout rooms were not exercised either.
- macOS only. On Linux use the Zoom web client.
