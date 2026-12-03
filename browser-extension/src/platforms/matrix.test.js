/**
 * Tests for the Element Call (Matrix) adapter pure helpers and the adapter's
 * conference-object contract.
 *
 * Pure helpers (parseRtcIdentity, resolveDisplayName, membershipToParticipant,
 * buildMeetingUrl, buildMeetingTitle) and the React fiber walk
 * (getFiberFromNode, walkFiberForProps, findLivekitRoom, findTrackRefs) are
 * unit-tested here; the live fiber-walk against a real Element Call bundle is
 * covered by the manual e2e task.
 *
 * @jest-environment-options {"url": "https://element.example.org/widgets/element-call/index.html"}
 * @jest-environment jsdom
 */

import {
  parseRtcIdentity,
  resolveDisplayName,
  membershipToParticipant,
  buildMeetingUrl,
  buildMeetingTitle,
  getFiberFromNode,
  walkFiberForProps,
  findLivekitRoom,
  findTrackRefs,
  ElementCallAdapter,
} from './matrix.js';

// ---------------------------------------------------------------------------
// parseRtcIdentity
// ---------------------------------------------------------------------------

describe('parseRtcIdentity', () => {
  test('parses the legacy plain `${userId}:${deviceId}` format', () => {
    expect(parseRtcIdentity('@test2:matrix.example.org:IZFUKTQLPX')).toEqual({
      userId: '@test2:matrix.example.org',
      deviceId: 'IZFUKTQLPX',
    });
  });

  test('parses a legacy identity whose homeserver carries a port', () => {
    expect(parseRtcIdentity('@user:matrix.example.com:8448:DEVICEABC')).toEqual({
      userId: '@user:matrix.example.com:8448',
      deviceId: 'DEVICEABC',
    });
  });

  test('falls back to a memberships match for a sha256-hash identity', () => {
    const memberships = [
      { userId: '@other:s', deviceId: 'D1', rtcBackendIdentity: 'hashOTHER' },
      { userId: '@u:matrix.example.org', deviceId: 'D2', rtcBackendIdentity: 'deadbeefhash' },
    ];
    expect(parseRtcIdentity('deadbeefhash', memberships)).toEqual({
      userId: '@u:matrix.example.org',
      deviceId: 'D2',
    });
  });

  test('returns null for malformed / empty / non-matching input', () => {
    expect(parseRtcIdentity('')).toBeNull();
    expect(parseRtcIdentity(null)).toBeNull();
    expect(parseRtcIdentity(undefined)).toBeNull();
    // a bare userId with no device suffix cannot be split
    expect(parseRtcIdentity('@onlyuser:server')).toBeNull();
    // hash format with no membership to match against
    expect(parseRtcIdentity('unknownhash', [])).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// resolveDisplayName
// ---------------------------------------------------------------------------

describe('resolveDisplayName', () => {
  const makeClient = (name) => ({
    getRoom: () => ({ getMember: () => (name ? { name } : null) }),
  });

  test('resolves the matrix room-member display name', () => {
    expect(resolveDisplayName(makeClient('Test Two'), '!room', '@test2:s')).toBe('Test Two');
  });

  test('falls back to the userId when the member has no name', () => {
    expect(resolveDisplayName(makeClient(null), '!room', '@test2:s')).toBe('@test2:s');
  });

  test('falls back to the userId when the client/room is missing', () => {
    expect(resolveDisplayName(null, '!room', '@test2:s')).toBe('@test2:s');
    expect(resolveDisplayName({}, '!room', '@test2:s')).toBe('@test2:s');
  });

  test('returns Unknown for an empty userId', () => {
    expect(resolveDisplayName(makeClient('X'), '!room', '')).toBe('Unknown');
  });
});

// ---------------------------------------------------------------------------
// membershipToParticipant
// ---------------------------------------------------------------------------

describe('membershipToParticipant', () => {
  const matrixclient = {
    getRoom: () => ({
      getMember: (uid) => ({ name: uid === '@me:s' ? 'Me Local' : 'Remote Person' }),
    }),
  };

  test('maps a remote membership with resolved display name', () => {
    const p = membershipToParticipant(
      { userId: '@remote:s', deviceId: 'DR' },
      { matrixclient, roomId: '!room', localUserId: '@me:s' }
    );
    expect(p).toMatchObject({ id: '@remote:s', name: 'Remote Person', isLocal: false });
  });

  test('flags the local user via matrixclient.getUserId()', () => {
    const p = membershipToParticipant(
      { userId: '@me:s', deviceId: 'DM' },
      { matrixclient, roomId: '!room', localUserId: '@me:s', localDeviceId: 'DM' }
    );
    expect(p).toMatchObject({ id: '@me:s', name: 'Me Local', isLocal: true });
  });

  test('is not local when the deviceId differs from the local device', () => {
    const p = membershipToParticipant(
      { userId: '@me:s', deviceId: 'OTHER_DEVICE' },
      { matrixclient, roomId: '!room', localUserId: '@me:s', localDeviceId: 'DM' }
    );
    expect(p.isLocal).toBe(false);
  });

  test('marks isSpeaking from the injected speaking set', () => {
    const p = membershipToParticipant(
      { userId: '@remote:s', deviceId: 'DR' },
      { matrixclient, roomId: '!room', localUserId: '@me:s', speakingUserIds: new Set(['@remote:s']) }
    );
    expect(p.isSpeaking).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// URL / title builders
// ---------------------------------------------------------------------------

describe('buildMeetingUrl / buildMeetingTitle', () => {
  test('synthesizes a canonical #/room/<roomId> Element URL', () => {
    expect(buildMeetingUrl('!uNYpZ:matrix.example.org')).toBe(
      'https://element.example.org/#/room/!uNYpZ:matrix.example.org'
    );
  });

  test('different Element origin - building room URL - preserves that deployment', () => {
    expect(buildMeetingUrl('!room:matrix.example.org', 'https://another-element.example.org')).toBe(
      'https://another-element.example.org/#/room/!room:matrix.example.org'
    );
  });

  test('returns null for a missing roomId', () => {
    expect(buildMeetingUrl('')).toBeNull();
    expect(buildMeetingUrl(null)).toBeNull();
  });

  test('reads the room name from matrixclient for the title', () => {
    const mx = { getRoom: () => ({ name: 'Recog Spike' }) };
    expect(buildMeetingTitle(mx, '!room')).toBe('Recog Spike');
  });

  test('returns empty string when the title cannot be resolved', () => {
    expect(buildMeetingTitle(null, '!room')).toBe('');
    expect(buildMeetingTitle({ getRoom: () => null }, '!room')).toBe('');
    expect(buildMeetingTitle({ getRoom: () => ({ name: 'X' }) }, '')).toBe('');
  });
});

// ---------------------------------------------------------------------------
// Fiber walk
// ---------------------------------------------------------------------------

/** Build a fiber chain: nodes[0] is the leaf, linked upward via `.return`. */
function chain(...propsList) {
  const nodes = propsList.map((p) => ({ memoizedProps: p, return: null }));
  for (let i = 0; i < nodes.length - 1; i++) nodes[i].return = nodes[i + 1];
  return nodes[0];
}

describe('walkFiberForProps', () => {
  test('collects trackRef and livekitRoom found at different hops', () => {
    const trackRef = { participant: { identity: '@a:s:D', isSpeaking: true } };
    const livekitRoom = { remoteParticipants: new Map() };
    const leaf = chain(null, null, { trackRef }, null, { livekitRoom });
    expect(walkFiberForProps(leaf)).toEqual({ trackRef, livekitRoom });
  });

  test('respects the hop cap (props beyond the cap are not found)', () => {
    const livekitRoom = { r: 1 };
    // 60-node chain, livekitRoom only at index 55 → unreachable within 50 hops
    const props = new Array(60).fill(null);
    props[55] = { livekitRoom };
    const leaf = chain(...props);
    expect(walkFiberForProps(leaf, 50).livekitRoom).toBeNull();
  });

  test('returns nulls for a chain with no relevant props', () => {
    expect(walkFiberForProps(chain(null, null, null))).toEqual({ trackRef: null, livekitRoom: null });
    expect(walkFiberForProps(null)).toEqual({ trackRef: null, livekitRoom: null });
  });

  test('Element Call 0.28.1 call view - walk from decoded audio - Room of the local member connection', () => {
    const livekitRoom = { remoteParticipants: new Map(), tag: 'ROOM' };
    const vm = { localMember$: { value: { connection$: { value: { livekitRoom } } } } };
    // Shape of the live page: audio → track → tracks$ → div → members → div → call view {vm}.
    const leaf = chain({ muted: false }, { track: {} }, { tracks$: {} }, null, { members: [] }, null, { vm });
    expect(walkFiberForProps(leaf).livekitRoom).toBe(livekitRoom);
  });

  test('call view model without a connection yet - walk - no Room, later vm without localMember$ ignored', () => {
    const noConnection = { localMember$: { value: { connection$: { value: undefined } } } };
    const appVm = { widget: {} };
    expect(walkFiberForProps(chain({ vm: noConnection }, { vm: appVm })).livekitRoom).toBeNull();
  });

  test('closed subject whose value throws - walk - no Room and no exception', () => {
    const closed = {
      get value() {
        throw new Error('object unsubscribed');
      },
    };
    expect(walkFiberForProps(chain({ vm: { localMember$: closed } })).livekitRoom).toBeNull();
  });
});

describe('getFiberFromNode / findLivekitRoom / findTrackRefs', () => {
  afterEach(() => {
    document.body.innerHTML = '';
  });

  function makeAudioWithFiber(fiber) {
    const audio = document.createElement('audio');
    Object.defineProperty(audio, 'srcObject', { value: {}, configurable: true });
    audio['__reactFiber$abc123'] = fiber;
    document.body.appendChild(audio);
    return audio;
  }

  test('getFiberFromNode reads the __reactFiber$* property', () => {
    const fiber = { memoizedProps: {} };
    const audio = makeAudioWithFiber(fiber);
    expect(getFiberFromNode(audio)).toBe(fiber);
    expect(getFiberFromNode(null)).toBeNull();
    expect(getFiberFromNode(document.createElement('div'))).toBeNull();
  });

  test('findLivekitRoom walks the fiber of an <audio> with srcObject', () => {
    const livekitRoom = { remoteParticipants: new Map(), tag: 'ROOM' };
    const leaf = chain(null, { livekitRoom });
    makeAudioWithFiber(leaf);
    expect(findLivekitRoom(document)).toBe(livekitRoom);
  });

  test('findLivekitRoom ignores <audio> elements without srcObject', () => {
    const audio = document.createElement('audio');
    audio['__reactFiber$abc123'] = chain({ livekitRoom: { tag: 'ROOM' } });
    document.body.appendChild(audio); // no srcObject
    expect(findLivekitRoom(document)).toBeNull();
  });

  test('findTrackRefs collects trackRefs from all decorated audio elements', () => {
    const t1 = { participant: { identity: '@a:s:D' } };
    const t2 = { participant: { identity: '@b:s:E' } };
    makeAudioWithFiber(chain({ trackRef: t1 }));
    makeAudioWithFiber(chain(null, { trackRef: t2 }));
    expect(findTrackRefs(document)).toEqual([t1, t2]);
  });
});

// ---------------------------------------------------------------------------
// ElementCallAdapter contract
// ---------------------------------------------------------------------------

describe('ElementCallAdapter', () => {
  let adapter;

  function makeMatrixClient() {
    return {
      getUserId: () => '@me:matrix.example.org',
      getDeviceId: () => 'MYDEVICE',
      getRoom: () => ({
        name: 'Recog Spike',
        getMember: (uid) => ({ name: uid === '@me:matrix.example.org' ? 'Me' : 'Test Two' }),
      }),
    };
  }

  function makeRtcSession() {
    return {
      room: { roomId: '!spike:matrix.example.org' },
      memberships: [
        { userId: '@me:matrix.example.org', deviceId: 'MYDEVICE' },
        { userId: '@test2:matrix.example.org', deviceId: 'IZFUKTQLPX' },
      ],
    };
  }

  /** Mount an <audio> whose fiber exposes `room` so `_ensureRoom` finds it. */
  function mountRoom(room) {
    const audio = document.createElement('audio');
    Object.defineProperty(audio, 'srcObject', { value: {}, configurable: true });
    audio['__reactFiber$xyz'] = chain(null, { livekitRoom: room });
    document.body.appendChild(audio);
    return room;
  }

  beforeEach(() => {
    document.body.innerHTML = '';
    window.matrixclient = makeMatrixClient();
    window.rtcSession = makeRtcSession();
    adapter = new ElementCallAdapter(window, document);
  });

  afterEach(() => {
    adapter.dispose();
    delete window.matrixclient;
    delete window.rtcSession;
  });

  test('isConferenceAvailable requires both globals', () => {
    expect(adapter.isConferenceAvailable()).toBe(true);
    delete window.rtcSession;
    expect(adapter.isConferenceAvailable()).toBe(false);
  });

  test('isConferenceAvailable is false until roomId resolves (no index.html live_id)', () => {
    // rtcSession + matrixclient present but roomId not yet set — reporting
    // "in meeting" here would let meeting.js fall back to the iframe's
    // index.html URL and collapse every matrix room onto one live_id.
    window.rtcSession = { room: {}, memberships: [] };
    expect(adapter.isConferenceAvailable()).toBe(false);
    window.rtcSession = makeRtcSession();
    expect(adapter.isConferenceAvailable()).toBe(true);
  });

  test('getConference returns the rtcSession, getMeetingUrl the synthesized url', () => {
    expect(adapter.getConference()).toBe(window.rtcSession);
    expect(adapter.getMeetingUrl()).toBe(
      'https://element.example.org/#/room/!spike:matrix.example.org'
    );
  });

  test('getJitsiConference is null before the livekit Room is found, then the cached Room', () => {
    // No <audio> with srcObject yet → Room not discoverable
    expect(adapter.getJitsiConference()).toBeNull();

    // Mount an <audio> whose fiber exposes a livekit Room
    const livekitRoom = {
      remoteParticipants: new Map(),
      localParticipant: null,
      activeSpeakers: [],
      on() {},
      off() {},
    };
    const leaf = chain(null, { livekitRoom });
    const audio = document.createElement('audio');
    Object.defineProperty(audio, 'srcObject', { value: {}, configurable: true });
    audio['__reactFiber$xyz'] = leaf;
    document.body.appendChild(audio);

    const found = adapter.getJitsiConference();
    expect(found).toBe(livekitRoom);
    // identity is stable (cached) on subsequent calls → flips null→Room exactly once
    expect(adapter.getJitsiConference()).toBe(found);
  });

  test('getParticipants maps memberships with names and isLocal', () => {
    const parts = adapter.getParticipants();
    expect(parts).toHaveLength(2);
    const me = parts.find((p) => p.id === '@me:matrix.example.org');
    const other = parts.find((p) => p.id === '@test2:matrix.example.org');
    expect(me).toMatchObject({ name: 'Me', isLocal: true });
    expect(other).toMatchObject({ name: 'Test Two', isLocal: false });
  });

  test('getParticipantName resolves via matrixclient', () => {
    expect(adapter.getParticipantName('@test2:matrix.example.org')).toBe('Test Two');
  });

  test('getActiveSpeaker reads the livekit active speaker and resolves its name', () => {
    const speaking = { identity: '@test2:matrix.example.org:IZFUKTQLPX', isSpeaking: true };
    const livekitRoom = {
      remoteParticipants: new Map(),
      localParticipant: null,
      activeSpeakers: [speaking],
      on() {},
      off() {},
    };
    const leaf = chain(null, { livekitRoom });
    const audio = document.createElement('audio');
    Object.defineProperty(audio, 'srcObject', { value: {}, configurable: true });
    audio['__reactFiber$xyz'] = leaf;
    document.body.appendChild(audio);

    expect(adapter.getActiveSpeaker()).toEqual({
      id: '@test2:matrix.example.org',
      name: 'Test Two',
      isLocal: false,
    });
  });

  test('getActiveSpeaker returns null before the livekit Room is found', () => {
    expect(adapter.getActiveSpeaker()).toBeNull();
  });

  test('getActiveSpeaker does not flag the local user speaking from another device as local', () => {
    // Same matrix userId as the local client, but a different deviceId — this is
    // a second device of "me", whose speech is captured on the remote/mixed
    // path, so it must NOT be reported isLocal.
    const speaking = { identity: '@me:matrix.example.org:OTHERDEVICE', isSpeaking: true };
    const livekitRoom = {
      remoteParticipants: new Map(),
      localParticipant: null,
      activeSpeakers: [speaking],
      on() {},
      off() {},
    };
    const leaf = chain(null, { livekitRoom });
    const audio = document.createElement('audio');
    Object.defineProperty(audio, 'srcObject', { value: {}, configurable: true });
    audio['__reactFiber$xyz'] = leaf;
    document.body.appendChild(audio);

    const speaker = adapter.getActiveSpeaker();
    expect(speaker.id).toBe('@me:matrix.example.org');
    expect(speaker.isLocal).toBe(false);
  });

  test('getActiveSpeaker flags the local user speaking from the local device as local', () => {
    const speaking = { identity: '@me:matrix.example.org:MYDEVICE', isSpeaking: true };
    const livekitRoom = {
      remoteParticipants: new Map(),
      localParticipant: null,
      activeSpeakers: [speaking],
      on() {},
      off() {},
    };
    const leaf = chain(null, { livekitRoom });
    const audio = document.createElement('audio');
    Object.defineProperty(audio, 'srcObject', { value: {}, configurable: true });
    audio['__reactFiber$xyz'] = leaf;
    document.body.appendChild(audio);

    expect(adapter.getActiveSpeaker().isLocal).toBe(true);
  });

  test('supportsTabInjection is false (floating panel platform)', () => {
    expect(adapter.supportsTabInjection()).toBe(false);
  });

  test('getMeetingTitle returns the Matrix room name', () => {
    expect(adapter.getMeetingTitle()).toBe('Recog Spike');
  });

  test('getMeetingTitle returns empty string when the room name is unresolved', () => {
    window.matrixclient.getRoom = () => null;
    expect(adapter.getMeetingTitle()).toBe('');
  });

  test('getParticipants reflects livekit speaking/muted state keyed by userId', () => {
    mountRoom({
      localParticipant: null,
      remoteParticipants: new Map([
        ['a', { identity: '@test2:matrix.example.org:IZFUKTQLPX', isSpeaking: true, isMicrophoneEnabled: true }],
        ['b', { identity: '@me:matrix.example.org:MYDEVICE', isSpeaking: false, isMicrophoneEnabled: false }],
      ]),
      activeSpeakers: [],
      on() {},
      off() {},
    });

    const parts = adapter.getParticipants();
    const other = parts.find((p) => p.id === '@test2:matrix.example.org');
    const me = parts.find((p) => p.id === '@me:matrix.example.org');
    expect(other).toMatchObject({ isSpeaking: true, micMuted: false });
    expect(me).toMatchObject({ isSpeaking: false, micMuted: true });
    expect(adapter.isMicMuted('@me:matrix.example.org')).toBe(true);
    expect(adapter.anyMicOn()).toBe(true);
  });

  test('getParticipants reports micMuted false when a same-user second device has its mic on', () => {
    // Same multi-device case as isMicMuted below, but exercised through
    // getParticipants(): the bridge aggregates these into are_all_mics_muted(),
    // so an "any device muted" answer here would flag a speaking user's
    // transcript as mics_off. Both devices must therefore agree with
    // isMicMuted()'s "every device muted" rule.
    mountRoom({
      localParticipant: { identity: '@me:matrix.example.org:MYDEVICE', isMicrophoneEnabled: false },
      remoteParticipants: new Map([
        ['b', { identity: '@me:matrix.example.org:OTHERDEVICE', isSpeaking: true, isMicrophoneEnabled: true }],
      ]),
      activeSpeakers: [],
      on() {},
      off() {},
    });
    adapter.isConferenceReady(); // discover the livekit Room (caches _room)

    const parts = adapter.getParticipants();
    const me = parts.filter((p) => p.id === '@me:matrix.example.org');
    expect(me.length).toBeGreaterThan(0);
    expect(me.every((p) => p.micMuted === false)).toBe(true);
    expect(adapter.isMicMuted('@me:matrix.example.org')).toBe(false);
  });

  test('isMicMuted is false when a same-user second device has its mic on', () => {
    // The local device (localParticipant, listed first) is muted, but the same
    // matrix user is also joined from a second device whose mic is on and which
    // is the active speaker. A userId-keyed `.find()` would match the muted
    // local device first and suppress the remote device's speech, so mute must
    // be reported only when EVERY device of the user is muted.
    mountRoom({
      localParticipant: { identity: '@me:matrix.example.org:MYDEVICE', isMicrophoneEnabled: false },
      remoteParticipants: new Map([
        ['b', { identity: '@me:matrix.example.org:OTHERDEVICE', isSpeaking: true, isMicrophoneEnabled: true }],
      ]),
      activeSpeakers: [],
      on() {},
      off() {},
    });
    adapter.isConferenceReady(); // discover the livekit Room (caches _room)

    expect(adapter.isMicMuted('@me:matrix.example.org')).toBe(false);
  });

  test('isMicMuted is true when every device of the user is muted', () => {
    mountRoom({
      localParticipant: { identity: '@me:matrix.example.org:MYDEVICE', isMicrophoneEnabled: false },
      remoteParticipants: new Map([
        ['b', { identity: '@me:matrix.example.org:OTHERDEVICE', isMicrophoneEnabled: false }],
      ]),
      activeSpeakers: [],
      on() {},
      off() {},
    });
    adapter.isConferenceReady(); // discover the livekit Room (caches _room)

    expect(adapter.isMicMuted('@me:matrix.example.org')).toBe(true);
  });

  test('reattach after dispose wires exactly one participantConnected join handler', () => {
    // Count live on()/off() registrations per event so a join-handler double
    // (dispose failing to clear _joinCallback) is observable.
    const registered = {};
    mountRoom({
      localParticipant: null,
      remoteParticipants: new Map(),
      activeSpeakers: [],
      on(event, handler) {
        (registered[event] = registered[event] || new Set()).add(handler);
      },
      off(event, handler) {
        registered[event]?.delete(handler);
      },
    });

    // Cycle 1: fresh subscribe + join wiring on the (now cached) Room.
    adapter.subscribeToSpeakerChanges(() => {});
    adapter.onParticipantJoined(() => {});
    // participantConnected carries one speaker handler + one join handler.
    expect(registered.participantConnected.size).toBe(2);

    // Reattach: init.js disposes then re-subscribes against the same Room.
    adapter.dispose();
    adapter.subscribeToSpeakerChanges(() => {});
    adapter.onParticipantJoined(() => {});
    expect(registered.participantConnected.size).toBe(2);
  });

  test('getJitsiConference re-discovers the Room after a leave→rejoin in the same iframe', () => {
    // Call #1: cache Room1 under the current rtcSession.
    const room1 = mountRoom({
      remoteParticipants: new Map(),
      localParticipant: null,
      activeSpeakers: [],
      on() {},
      off() {},
    });
    expect(adapter.getJitsiConference()).toBe(room1);

    // Leave then rejoin: EC swaps window.rtcSession for a fresh session and
    // livekit builds a new Room. The cached Room1 is now disconnected and must
    // not be returned for the new call, or active-speaker events attach to the
    // dead Room and attribution silently stops.
    document.body.innerHTML = '';
    window.rtcSession = makeRtcSession(); // new session identity
    const room2 = mountRoom({
      remoteParticipants: new Map(),
      localParticipant: null,
      activeSpeakers: [],
      on() {},
      off() {},
    });
    const found = adapter.getJitsiConference();
    expect(found).toBe(room2);
    expect(found).not.toBe(room1);
  });

  test('getJitsiConference stops the room-discovery retry once the call is left', () => {
    // No Room mounted yet → discovery arms the 2 s retry interval.
    expect(adapter.getJitsiConference()).toBeNull();
    expect(adapter._roomRetryTimer).not.toBeNull();

    // Leave: rtcSession disappears within the same iframe. init.js's leave path
    // never calls dispose(), so _ensureRoom itself must cancel the retry or it
    // runs forever after the meeting ends.
    delete window.rtcSession;
    expect(adapter.getJitsiConference()).toBeNull();
    expect(adapter._roomRetryTimer).toBeNull();
  });
});

describe('parseRtcIdentity edge input', () => {
  test('identity starting with @ but without colons - parsing - falls back to the memberships', () => {
    const memberships = [{ userId: '@a:s', deviceId: 'D', rtcBackendIdentity: '@nocolon' }];

    expect(parseRtcIdentity('@nocolon', memberships)).toEqual({ userId: '@a:s', deviceId: 'D' });
  });

  test('null memberships or null entries - parsing a hash identity - skips them', () => {
    const memberships = [null, { userId: '@b:s', deviceId: 'E', rtcBackendIdentity: 'hash' }];

    expect(parseRtcIdentity('hash', null)).toBeNull();
    expect(parseRtcIdentity('hash', memberships)).toEqual({ userId: '@b:s', deviceId: 'E' });
  });

  test('non-string identity - parsing - returns null', () => {
    expect(parseRtcIdentity(42, [{ rtcBackendIdentity: 42, userId: '@c:s', deviceId: 'F' }])).toBeNull();
  });
});

describe('ElementCallAdapter.waitForConference', () => {
  let adapter;

  beforeEach(() => {
    jest.useFakeTimers();
    jest.spyOn(console, 'log').mockImplementation(() => {});
    adapter = new ElementCallAdapter(window, document);
  });

  afterEach(() => {
    adapter.dispose();
    delete window.matrixclient;
    delete window.rtcSession;
    jest.restoreAllMocks();
    jest.useRealTimers();
  });

  function joinCall() {
    window.matrixclient = { getUserId: () => '@me:s', getDeviceId: () => 'D', getRoom: () => null };
    window.rtcSession = { room: { roomId: '!r:s' }, memberships: [] };
  }

  test('a call already joined - waiting - resolves with the rtcSession at once', async () => {
    joinCall();

    await expect(adapter.waitForConference(3)).resolves.toBe(window.rtcSession);
  });

  test('the call joins on the third check - waiting - resolves then', async () => {
    const waiting = adapter.waitForConference(5);
    jest.advanceTimersByTime(500);
    joinCall();
    jest.advanceTimersByTime(500);

    await expect(waiting).resolves.toBe(window.rtcSession);
  });

  test('no call - waiting the given checks - rejects', async () => {
    const waiting = adapter.waitForConference(3);
    jest.advanceTimersByTime(1000);

    await expect(waiting).rejects.toThrow('Conference not found');
  });
});
