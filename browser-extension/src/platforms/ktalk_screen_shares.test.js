/**
 * Which video tracks of a KTalk call are screen shares, and the adapter hooks the
 * screen share snapshot reads them through.
 *
 * @jest-environment jsdom
 */

import { jest } from '@jest/globals';

jest.unstable_mockModule('../pcm_transport.js', () => ({
  pcmAttachParticipant: jest.fn(),
  pcmDetachParticipant: jest.fn(),
  pcmAttachAllFromConf: jest.fn(),
  pcmTransportDispose: jest.fn(),
  pcmUpdateParticipantName: jest.fn(),
}));
jest.unstable_mockModule('../audio-analyzer.js', () => ({
  attachParticipant: jest.fn(),
  detachParticipant: jest.fn(),
  attachAllFromConf: jest.fn(),
  dispose: jest.fn(),
}));

const { KTalkAdapter } = await import('./ktalk.js');
const { isScreenShareVideoTrack } = await import('../utils.js');

function videoTrack({ videoType, sourceName, muted = false, type = 'video' } = {}) {
  return {
    getType: () => type,
    getVideoType: () => videoType,
    getSourceName: () => sourceName,
    isMuted: () => muted,
  };
}

describe('isScreenShareVideoTrack', () => {
  test.each([
    ['desktop video type', true, { videoType: 'desktop', sourceName: 'a-v1' }],
    ['camera video type, share-like source name', false, { videoType: 'camera', sourceName: 'a-v1' }],
    ['no video type, source name -v1', true, { sourceName: 'a-v1' }],
    ['no video type, source name -v0', false, { sourceName: 'a-v0' }],
    ['an audio track named -v1', false, { type: 'audio', sourceName: 'a-v1' }],
  ])('%s - checked - a share: %s', (_, expected, fields) => {
    expect(isScreenShareVideoTrack(videoTrack(fields))).toBe(expected);
  });

  test('no track - checked - not a share', () => {
    expect(isScreenShareVideoTrack(undefined)).toBe(false);
  });
});

function participant(id, tracks, displayName) {
  return { getId: () => id, getTracks: () => tracks, getDisplayName: () => displayName };
}

function adapterOver(conf) {
  const adapter = new KTalkAdapter();
  adapter.getConference = () => conf;
  return adapter;
}

describe('getScreenShares', () => {
  test('a camera, a live share and a stopped share - listed - only the live share, named by KTalk', () => {
    const share = videoTrack({ videoType: 'desktop' });
    const conf = {
      _participantsMap: new Map([['alice', { _id: 'alice', name: 'Alice' }]]),
      jitsiConf: {
        getParticipants: () => [
          participant('alice', [videoTrack({ videoType: 'camera' }), share]),
          participant('bob', [videoTrack({ videoType: 'desktop', muted: true })]),
        ],
      },
    };

    expect(adapterOver(conf).getScreenShares()).toEqual([{ id: 'alice', name: 'Alice', track: share }]);
  });

  test('a share of a participant KTalk has no card for - listed - the display name, else no name', () => {
    const conf = {
      jitsiConf: {
        getParticipants: () => [
          participant('carol', [videoTrack({ videoType: 'desktop' })], 'Carol'),
          participant('dave', [videoTrack({ videoType: 'desktop' })]),
        ],
      },
    };

    const names = adapterOver(conf).getScreenShares().map(
      (share) => share.name
    );

    expect(names).toEqual(['Carol', null]);
  });

  test('no conference - listed - nothing', () => {
    expect(adapterOver(null).getScreenShares()).toEqual([]);
  });
});

describe('isSharingOwnScreen', () => {
  test('KTalk says the user shares - asked - yes', () => {
    expect(adapterOver({ isScreenSharing: true, jitsiConf: {} }).isSharingOwnScreen()).toBe(true);
  });

  test('a live local share track - asked - yes', () => {
    const conf = { jitsiConf: { getLocalTracks: () => [videoTrack({ sourceName: 'me-v1' })] } };

    expect(adapterOver(conf).isSharingOwnScreen()).toBe(true);
  });

  test('a stopped local share and a camera - asked - no', () => {
    const conf = {
      jitsiConf: {
        getLocalTracks: () => [videoTrack({ videoType: 'desktop', muted: true }), videoTrack({ videoType: 'camera' })],
      },
    };

    expect(adapterOver(conf).isSharingOwnScreen()).toBe(false);
    expect(adapterOver(null).isSharingOwnScreen()).toBe(false);
  });
});
