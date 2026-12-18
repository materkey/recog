# Keep debug recording within the live recorder's disk budget

**Goal** Keep the meeting running when space runs out, make any gap visible,
and retain replayable, lossless inputs without storing or sending long runs
of digital silence. No changes to personal settings, data or retention.

## Design and implementation order

1. Protect the primary recording. The worker logs a failed transcript append,
   but a raw audio write escapes through `write_chunk_audio`, `poll_captures`
   and `main_loop` to teardown. On restart even the optional golden open can
   abort setup. Stop golden on low space (8 GiB left on its volume, enough
   headroom for hours of both live tracks and a competing build, no guarantee
   against another writer), a failed space probe or any write error. Log once
   and stay off until restart. Keep required storage initialization fatal.
2. Treat a full volume during capture as a recording gap. Continue recognition,
   roll back partial appends, invalidate missing audio offsets, retry at chunk
   boundaries and report loss immediately in the terminal. Persist timestamped
   loss and recovery against the affected meeting when writes succeed again,
   including during silence. Never replay an unbounded backlog of lost speech.
3. Store canonical participant samples beside captures in `audio.bin`, with
   offset and length on the event. All-zero payloads need only length.
   Preserve the frame's field order and all other values. Keep old inline,
   malformed and unusual frames readable verbatim. Bound expansion and
   reject truncated references. Stream the event log so replay does not
   expand hours of silence at once. No conversion of previous sessions.
4. Keep a frame per worklet stride (ADR-0018 and ADR-0019). Muted tracks
   still supply samples. The worklet emits each full overlapping window and
   the sender currently encodes it unconditionally. Missing frames would
   change per-participant clocks, refine windows and tick counters, and
   trigger mixed fallback after 30 seconds. With bridge support advertised
   on this connection, replace only exactly zero windows with their sample
   count. Expand at ingress before normal ingest, retaining rate, owner and
   meeting checks. Never infer silence from mute state or a loudness threshold.
   Old peers keep the inline encoding.
5. Fix replay too. A new storage generates new meeting identifiers. Bind
   participant frames to the replayed client's accepted join, scoped across
   leave, rejection and reconnect. Use original meeting evidence for new
   recordings and a consistent per-join tag for legacy ones. Keep the live
   guard intact. Blindly clearing identifiers could mix different meetings.

## Verification

- [ ] Inject storage failures in temporary directories. Check partial writes,
  recovery, a switch during a gap and healthy operation after a failed open.
- [ ] Round-trip synthetic mixed captures, speech, exact silence, old and
  malformed frames. Measure bytes. Check old and new peers and invalid counts.
- [ ] Exercise tagged replay with the real local bridge and synthetic audio.
- [ ] Run project checks, measure both revisions before each cumulative
  review, and fix critical and major findings through a clean round.
- [ ] Install only between calls. Rebuild the extension and reload it in
  Chrome after updating the binaries. Do not touch personal recordings.
