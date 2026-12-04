/**
 * The answer to the bridge's `screen_share_snapshot_request`: a frame of each
 * share of the other participants, its parts, and the closing frame that lists
 * every share with what came of it.
 *
 * @jest-environment jsdom
 */

import { jest } from '@jest/globals';

jest.unstable_mockModule('./platforms/index.js', () => ({
  getPlatformAdapter: () => null,
  getPlatform: () => null,
}));

const {
  FRAME_WAIT_MS, handleSnapshotRequest, resetSnapshots, pageVideoOf, readFrame, captureFrame,
} = await import('./screen_snapshot.js');
const ImageParts = (await import('../../crates/recog-web/static/image-parts.js')).default;

const { LIMITS } = ImageParts;

function share(name, { muted = false } = {}) {
  const track = { muted, isMuted() { return this.muted; } };
  return { id: `pid-${name}`, name, track };
}

const ROOM = 'https://test.ktalk.ru/room-1';

function rig({ shares = [], own = false, frames = {}, open = () => true } = {}) {
  const sent = [];
  const adapter = { getScreenShares: () => shares, isSharingOwnScreen: () => own };
  const room = { joined: ROOM, shown: ROOM };
  const deps = {
    adapter: () => adapter,
    meeting: () => ({ ...room }),
    captureFrame: jest.fn(async (track) => {
      const owner = shares.find((s) => s.track === track);
      const frame = frames[owner.name];
      return frame === undefined ? { width: 1920, height: 1080, release: jest.fn() } : frame;
    }),
    canvas: {
      render: (source, size) => ({ source, size }),
      encode: async () => new Uint8Array(10).fill(66),
    },
    send: (text) => sent.push(JSON.parse(text)),
    wsOpen: open,
    pause: async () => {},
  };
  return { sent, deps, adapter, room };
}

function answerOf(sent) {
  const answers = sent.filter((f) => f.type === 'screen_share_snapshot');
  expect(answers).toHaveLength(1);
  expect(sent.at(-1)).toBe(answers[0]);
  return answers[0];
}

test('no share - asked - an ok answer with no shares', async () => {
  const { sent, deps } = rig();

  await handleSnapshotRequest({ type: 'screen_share_snapshot_request', request_id: 'r1' }, deps);

  expect(sent).toEqual([
    { type: 'screen_share_snapshot', request_id: 'r1', status: 'ok', own_sharing: false, shares: [] },
  ]);
});

test('an adapter without the hook - asked - an ok answer with no shares', async () => {
  const { sent, deps } = rig();
  deps.adapter = () => ({});

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(answerOf(sent).shares).toEqual([]);
});

test('a request without an id - received - nothing is sent', async () => {
  const { sent, deps } = rig({ shares: [share('Alice')] });

  await handleSnapshotRequest({ type: 'screen_share_snapshot_request' }, deps);

  expect(sent).toEqual([]);
});

test('a share with a frame and one without - asked - parts of the first, then both listed', async () => {
  const { sent, deps } = rig({ shares: [share('Alice'), share('Bob')], frames: { Bob: null }, own: true });

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent[0]).toMatchObject({ type: 'screen_share_snapshot_part', request_id: 'r1', index: 0, seq: 0, last: true });
  expect(Buffer.from(sent[0].data, 'base64')).toHaveLength(10);
  expect(answerOf(sent)).toEqual({
    type: 'screen_share_snapshot',
    request_id: 'r1',
    status: 'ok',
    own_sharing: true,
    shares: [
      { index: 0, name: 'Alice', status: 'ok', mime_type: 'image/png', width: 1920, height: 1080, bytes: 10, parts: 1 },
      { index: 1, name: 'Bob', status: 'no_frame' },
    ],
  });
});

test('a share stopped while its frame was read - asked - left out of the answer', async () => {
  const alice = share('Alice');
  const { sent, deps } = rig({ shares: [alice, share('Bob')] });
  const capture = deps.captureFrame;
  deps.captureFrame = async (track) => {
    const frame = await capture(track);
    alice.track.muted = true;
    return frame;
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(answerOf(sent).shares.map((s) => s.name)).toEqual(['Bob']);
  expect(sent.filter((f) => f.type === 'screen_share_snapshot_part').map((f) => f.index)).toEqual([1]);
});

test('the frame of a share - captured - released after encoding', async () => {
  const frame = { width: 10, height: 10, release: jest.fn() };
  const { deps } = rig({ shares: [share('Alice')], frames: { Alice: frame } });

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(frame.release).toHaveBeenCalledTimes(1);
});

test('five shares - asked - the fifth over the image limit, without parts', async () => {
  const names = ['A', 'B', 'C', 'D', 'E'];
  const { sent, deps } = rig({ shares: names.map((n) => share(n)) });

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  const shares = answerOf(sent).shares;
  expect(shares.map((s) => [s.index, s.status])).toEqual([[0, 'ok'], [1, 'ok'], [2, 'ok'], [3, 'ok'], [4, 'over_limit']]);
  expect(shares[4]).toEqual({ index: 4, name: 'E', status: 'over_limit' });
  expect(deps.captureFrame).toHaveBeenCalledTimes(4);
});

test('a frame too large even as JPEG - asked - over the limit, without parts', async () => {
  const big = LIMITS.MAX_IMAGE_BYTES + 1;
  const { sent, deps } = rig({ shares: [share('Alice')] });
  deps.canvas.encode = async () => new Uint8Array(big);

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent).toHaveLength(1);
  expect(answerOf(sent).shares).toEqual([{ index: 0, name: 'Alice', status: 'over_limit' }]);
});

test('four full images - asked - the one past the request volume is over the limit', async () => {
  const full = LIMITS.MAX_IMAGE_BYTES;
  const { sent, deps } = rig({ shares: ['A', 'B', 'C', 'D'].map((n) => share(n)) });
  deps.canvas.encode = async () => new Uint8Array(full);

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  const shares = answerOf(sent).shares;
  expect(shares.map((s) => s.status)).toEqual(['ok', 'ok', 'ok', 'over_limit']);
  expect(new Set(sent.filter((f) => f.type === 'screen_share_snapshot_part').map((f) => f.index))).toEqual(new Set([0, 1, 2]));
});

test('the socket closes while parts go out - asked - no answer follows', async () => {
  let open = true;
  const { sent, deps } = rig({ shares: [share('Alice')], open: () => open });
  deps.canvas.encode = async () => new Uint8Array(LIMITS.PART_BYTES * 2);
  deps.send = (text) => {
    sent.push(JSON.parse(text));
    open = false;
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent.map((f) => f.type)).toEqual(['screen_share_snapshot_part']);
});

test('the bridge connection dropped and came back - an earlier request - sends nothing more', async () => {
  const { sent, deps } = rig({ shares: [share('Alice')] });
  deps.canvas.encode = async () => new Uint8Array(LIMITS.PART_BYTES * 2);
  deps.pause = async () => {
    resetSnapshots();
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent.map((f) => [f.type, f.seq])).toEqual([['screen_share_snapshot_part', 0]]);
});

test('one of two captures throws - asked - the other share sent, the failed one listed', async () => {
  const alice = share('Alice');
  const { sent, deps } = rig({ shares: [alice, share('Bob')] });
  const capture = deps.captureFrame;
  deps.captureFrame = async (track) => {
    if (track === alice.track) throw new Error('track ended');
    return capture(track);
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(answerOf(sent).shares.map((s) => [s.name, s.status])).toEqual([['Alice', 'capture_failed'], ['Bob', 'ok']]);
  expect(sent.filter((f) => f.type === 'screen_share_snapshot_part').map((f) => f.index)).toEqual([1]);
});

test('an encoder that throws for one share - asked - that share listed as failed, the next one sent', async () => {
  const { sent, deps } = rig({ shares: [share('Alice'), share('Bob')] });
  let calls = 0;
  deps.canvas.encode = async () => {
    calls += 1;
    if (calls === 1) throw new Error('encoder');
    return new Uint8Array(10);
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(answerOf(sent).shares.map((s) => [s.name, s.status])).toEqual([['Alice', 'capture_failed'], ['Bob', 'ok']]);
});

test('an adapter that throws - asked - an error answer', async () => {
  const { sent, deps } = rig();
  deps.adapter = () => {
    throw new Error('boom');
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent).toEqual([{ type: 'screen_share_snapshot', request_id: 'r1', status: 'error', reason: 'capture_failed' }]);
});

test('the page in another room than its join told the bridge - asked - meeting_changed, nothing captured', async () => {
  const { sent, deps, room } = rig({ shares: [share('Alice')] });
  room.shown = 'https://test.ktalk.ru/room-2';

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent).toEqual([{ type: 'screen_share_snapshot', request_id: 'r1', status: 'error', reason: 'meeting_changed' }]);
  expect(deps.captureFrame).not.toHaveBeenCalled();
});

test('the room changes while the frames are read - asked - meeting_changed and no parts', async () => {
  const { sent, deps, room } = rig({ shares: [share('Alice')] });
  const capture = deps.captureFrame;
  deps.captureFrame = async (track) => {
    room.shown = 'https://test.ktalk.ru/room-2';
    return capture(track);
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent).toEqual([{ type: 'screen_share_snapshot', request_id: 'r1', status: 'error', reason: 'meeting_changed' }]);
});

test('the call left after the first share went out - asked - meeting_changed instead of the answer', async () => {
  const { sent, deps, room } = rig({ shares: [share('Alice'), share('Bob')] });
  let calls = 0;
  deps.canvas.encode = async () => {
    calls += 1;
    if (calls === 2) room.joined = null;
    return new Uint8Array(10);
  };

  await handleSnapshotRequest({ request_id: 'r1' }, deps);

  expect(sent.map((f) => f.type)).toEqual(['screen_share_snapshot_part', 'screen_share_snapshot']);
  expect(answerOf(sent)).toEqual({ type: 'screen_share_snapshot', request_id: 'r1', status: 'error', reason: 'meeting_changed' });
});

test('the frame wait - read - leaves the bridge time to encode before its idle deadline', () => {
  expect(FRAME_WAIT_MS).toBe(2500);
});

function video(tracks, width) {
  const element = document.createElement('video');
  element.srcObject = { getVideoTracks: () => tracks };
  Object.defineProperty(element, 'videoWidth', { value: width });
  Object.defineProperty(element, 'videoHeight', { value: width ? 720 : 0 });
  document.body.appendChild(element);
  return element;
}

describe('capture', () => {
  afterEach(() => {
    document.body.innerHTML = '';
  });

  test('the page shows the track twice, once without a picture - looked up - the one with a picture', () => {
    const track = {};
    video([track], 0);
    const shown = video([{}, track], 1280);

    expect(pageVideoOf(track)).toBe(shown);
  });

  test('no page video shows the track - looked up - nothing', () => {
    video([{}], 1280);

    expect(pageVideoOf({})).toBeNull();
  });

  function processorOf(read) {
    const reader = { read, cancel: jest.fn(async () => {}) };
    const Processor = jest.fn(function () {
      this.readable = { getReader: () => reader };
    });
    return { Processor, reader };
  }

  test('a track with a frame - read - the frame, the copy stopped', async () => {
    const copy = { stop: jest.fn() };
    const track = { clone: () => copy };
    const frame = { displayWidth: 640, displayHeight: 360 };
    const { Processor, reader } = processorOf(async () => ({ done: false, value: frame }));

    expect(await readFrame(track, 1000, Processor)).toBe(frame);
    expect(Processor).toHaveBeenCalledWith({ track: copy });
    expect(copy.stop).toHaveBeenCalled();
    expect(reader.cancel).toHaveBeenCalled();
  });

  test('a track with no new frame - read - nothing after the wait, the copy stopped', async () => {
    const copy = { stop: jest.fn() };
    const { Processor } = processorOf(() => new Promise(() => {}));

    expect(await readFrame({ clone: () => copy }, 5, Processor)).toBeNull();
    expect(copy.stop).toHaveBeenCalled();
  });

  test('a browser without the processor - read - nothing', async () => {
    expect(await readFrame({ clone: jest.fn() }, 5, undefined)).toBeNull();
  });

  test('a share shown on the page - captured - its picture frozen before anything is awaited, closed on release', async () => {
    const mediaTrack = {};
    const shown = video([mediaTrack], 1280);
    const frozen = { displayWidth: 1280, displayHeight: 720, close: jest.fn() };
    const freeze = jest.fn(() => frozen);
    const read = jest.fn();

    const pending = captureFrame({ getTrack: () => mediaTrack }, { pageVideoOf, readFrame: read, freeze });
    expect(freeze).toHaveBeenCalledWith(shown);
    const frame = await pending;

    expect(frame).toMatchObject({ source: frozen, width: 1280, height: 720 });
    expect(read).not.toHaveBeenCalled();
    frame.release();
    expect(frozen.close).toHaveBeenCalled();
  });

  test('a page video that cannot be frozen - captured - a frame read from the track', async () => {
    const mediaTrack = {};
    video([mediaTrack], 1280);
    const videoFrame = { displayWidth: 800, displayHeight: 600, close: jest.fn() };
    const freeze = () => {
      throw new Error('InvalidStateError');
    };

    const frame = await captureFrame({ getTrack: () => mediaTrack }, { pageVideoOf, readFrame: async () => videoFrame, freeze });

    expect(frame).toMatchObject({ source: videoFrame, width: 800 });
  });

  test('a share not on the page - captured - a frame of the track, closed on release', async () => {
    const videoFrame = { displayWidth: 800, displayHeight: 600, close: jest.fn() };
    const read = jest.fn(async () => videoFrame);

    const frame = await captureFrame({ getTrack: () => ({}) }, { pageVideoOf, readFrame: read, freeze: jest.fn() });

    expect(read).toHaveBeenCalledWith(expect.anything(), FRAME_WAIT_MS);
    expect(frame).toMatchObject({ source: videoFrame, width: 800, height: 600 });
    frame.release();
    expect(videoFrame.close).toHaveBeenCalled();
  });

  test('a share whose track gives no frame - captured - nothing', async () => {
    expect(await captureFrame({ getTrack: () => ({}) }, { pageVideoOf, readFrame: async () => null })).toBeNull();
    expect(await captureFrame({}, { pageVideoOf, readFrame: async () => null })).toBeNull();
  });
});
