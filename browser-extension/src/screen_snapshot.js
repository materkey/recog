// The answer to the bridge's `screen_share_snapshot_request`
// (docs/plans/2026-12-04-screen-share-snapshot.md, A2): one frame of each screen
// share of the other participants, sent in parts, then `screen_share_snapshot`
// listing every share with what came of it. The bridge asks only the tab that owns
// the call, and only when its join advertised the capability.

import { state } from './state.js';
import { getPlatformAdapter } from './platforms/index.js';
import { getMeetingUrl } from './meeting.js';
import ImageParts from '../../crates/recog-web/static/image-parts.js';

const { LIMITS } = ImageParts;

// The longest wait for a new frame of a share KTalk does not show on the page. A
// slide that does not change produces no frames at all, so the wait is bounded;
// crates/recog-bridge/tests/snapshot_deadlines.rs holds it well inside the
// bridge's idle deadline.
export const FRAME_WAIT_MS = 2500;

const PART_TYPE = 'screen_share_snapshot_part';
const ANSWER_TYPE = 'screen_share_snapshot';

// Bumped when the bridge connection closes: a request of the old connection sends
// nothing more, even once a new connection is open.
let generation = 0;

export function resetSnapshots() {
  generation += 1;
}

// The `<video>` element of the page that shows `mediaTrack` and has a picture.
// KTalk's own element keeps the last frame of a slide that no longer changes.
export function pageVideoOf(mediaTrack) {
  for (const video of document.querySelectorAll('video')) {
    const tracks = video.srcObject?.getVideoTracks?.() || [];
    if (video.videoWidth > 0 && tracks.includes(mediaTrack)) return video;
  }
  return null;
}

// The next frame of a copy of `mediaTrack`, or null when none comes within
// `waitMs` or the browser has no `MediaStreamTrackProcessor`.
export async function readFrame(mediaTrack, waitMs, Processor = globalThis.MediaStreamTrackProcessor) {
  if (typeof Processor !== 'function') return null;
  const copy = mediaTrack.clone();
  const reader = new Processor({ track: copy }).readable.getReader();
  let timer = null;
  try {
    const timeout = new Promise(
      (resolve) => {
        timer = setTimeout(resolve, waitMs, { done: true });
      }
    );
    const result = await Promise.race([reader.read(), timeout]);
    return result.done ? null : result.value;
  } finally {
    clearTimeout(timer);
    reader.cancel().catch(
      () => {}
    );
    copy.stop();
  }
}

function capturedOf(frame) {
  return { source: frame, width: frame.displayWidth, height: frame.displayHeight, release: () => frame.close() };
}

// The picture `video` shows now, or null when it has none to give.
function frozenOf(video, freeze) {
  try {
    return freeze(video);
  } catch (_) {
    return null;
  }
}

// One frame of a share's track: `{source, width, height, release}`, or null. A page
// video's picture is copied at once, while it still shows the share's track: KTalk
// may give the same element to a camera before the frame is drawn.
export async function captureFrame(jitsiTrack, { pageVideoOf: findVideo, readFrame: read, freeze }) {
  const mediaTrack = jitsiTrack?.getTrack?.();
  if (!mediaTrack) return null;
  const video = findVideo(mediaTrack);
  const frozen = video ? frozenOf(video, freeze) : null;
  if (frozen) return capturedOf(frozen);
  const frame = await read(mediaTrack, FRAME_WAIT_MS);
  return frame ? capturedOf(frame) : null;
}

const pageCanvas = {
  render(captured, size) {
    const canvas = new OffscreenCanvas(size.width, size.height);
    canvas.getContext('2d').drawImage(captured.source, 0, 0, size.width, size.height);
    return canvas;
  },
  async encode(canvas, type, quality) {
    const blob = await canvas.convertToBlob({ type, quality });
    return new Uint8Array(await blob.arrayBuffer());
  },
};

// The page video's current picture, as a frame of its own.
function freezeVideo(video) {
  return new VideoFrame(video);
}

const pageDeps = {
  adapter: getPlatformAdapter,
  // The room the bridge was told of, and the one the page is in now.
  meeting: () => ({ joined: state.currentMeetingUrl, shown: getMeetingUrl() }),
  captureFrame: (track) => captureFrame(track, { pageVideoOf, readFrame, freeze: freezeVideo }),
  canvas: pageCanvas,
  send: (text) => state.wsConnection.send(text),
  wsOpen: () => state.wsConnection?.readyState === WebSocket.OPEN,
  pause: ImageParts.yieldToPage,
};

const CALL_CHANGED = { status: 'error', reason: 'meeting_changed' };

function releaseAll(captures) {
  for (const captured of captures) captured.frame?.release();
}

// The frames of the first `MAX_IMAGES` shares, taken at once; a share past them
// gets no capture. A capture that throws (its track just ended) fails its share
// only: `{frame}` or `{failed: true}` for each share.
async function captureAll(shares, capture) {
  const settled = await Promise.allSettled(
    shares.map(
      (share, index) => (index < LIMITS.MAX_IMAGES ? capture(share.track) : null)
    )
  );
  return settled.map(
    (result) => (result.status === 'fulfilled' ? { frame: result.value } : { failed: true })
  );
}

// The encoded frame, or `{failed: true}` when the encoder throws.
async function encodedOf(frame, canvas) {
  try {
    return { image: await ImageParts.encodeImage(frame, ImageParts.SNAPSHOT, canvas) };
  } catch (err) {
    console.warn('[recog] screen share frame not encoded:', err);
    return { failed: true };
  }
}

// The status of a share that has no image to send, or null when it has one.
function statusWithoutImage(share, captured) {
  if (captured.failed) return 'capture_failed';
  if (!captured.frame) return share.index < LIMITS.MAX_IMAGES ? 'no_frame' : 'over_limit';
  return null;
}

// Encodes and sends one captured share; its entry in the answer, or null when the
// connection is gone or the call changed and the request is over.
async function sendShare(request, share, captured) {
  const entry = { index: share.index, name: share.name ?? null };
  const status = statusWithoutImage(share, captured);
  if (status) return { ...entry, status };
  const { image, failed } = await encodedOf(captured.frame, request.deps.canvas);
  if (failed) return { ...entry, status: 'capture_failed' };
  if (!image || request.bytes + image.bytes.length > LIMITS.MAX_REQUEST_BYTES) return { ...entry, status: 'over_limit' };
  const result = await ImageParts.sendParts({
    type: PART_TYPE, requestId: request.id, index: share.index, bytes: image.bytes,
    send: request.deps.send, isOpen: request.sending, pause: request.deps.pause,
  });
  if (!result.sent) return null;
  request.bytes += image.bytes.length;
  return {
    ...entry, status: 'ok', mime_type: image.mimeType, width: image.width, height: image.height,
    bytes: image.bytes.length, parts: result.parts,
  };
}

async function answerShares(request, adapter) {
  const shares = (adapter?.getScreenShares?.() || []).map(
    (share, index) => ({ ...share, index })
  );
  const captures = await captureAll(shares, request.deps.captureFrame);
  const answered = [];
  try {
    for (const share of shares) {
      // A share stopped while its frame was read is over, not missing a frame.
      if (share.track?.isMuted?.() === true) continue;
      const entry = await sendShare(request, share, captures[share.index]);
      if (!entry) return null;
      answered.push(entry);
    }
  } finally {
    releaseAll(captures);
  }
  return answered;
}

// One request: its connection (`live`), and its call (`onCall`): the room the
// bridge was told of when it came, still the one the page is in. The bridge checks
// the meeting before it asks, but learns of a room change in the same tab only at
// the next membership poll, up to two seconds later.
function newRequest(id, deps) {
  const started = generation;
  const joined = deps.meeting().joined;
  const live = () => started === generation && deps.wsOpen();
  const onCall = () => {
    const now = deps.meeting();
    return Boolean(joined) && now.joined === joined && now.shown === joined;
  };
  return {
    id, deps, bytes: 0, live, onCall,
    sending: () => live() && onCall(),
    answer: (fields) => {
      if (live()) deps.send(JSON.stringify({ type: ANSWER_TYPE, request_id: id, ...fields }));
    },
  };
}

export async function handleSnapshotRequest(data, deps = pageDeps) {
  const id = data?.request_id;
  if (typeof id !== 'string' || !id) return;
  const request = newRequest(id, deps);
  try {
    if (!request.onCall()) return request.answer(CALL_CHANGED);
    const adapter = deps.adapter();
    const shares = await answerShares(request, adapter);
    if (!request.onCall()) return request.answer(CALL_CHANGED);
    if (shares) request.answer({ status: 'ok', own_sharing: adapter?.isSharingOwnScreen?.() === true, shares });
  } catch (err) {
    console.warn('[recog] screen share snapshot failed:', err);
    request.answer({ status: 'error', reason: 'capture_failed' });
  }
}
