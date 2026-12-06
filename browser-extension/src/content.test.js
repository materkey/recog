/**
 * The content script: what it hands the page world and what it keeps in
 * chrome.storage.local for the popup.
 *
 * @jest-environment jsdom
 */

import { jest } from '@jest/globals';

const origin = window.location.origin;
const set = jest.fn();

globalThis.chrome = {
  runtime: {
    getURL: jest.fn((path) => `chrome-extension://id/${path}`),
    getManifest: () => ({
      content_scripts: [
        { matches: ['https://example.ktalk.ru/*'] },
        { matches: [`${origin}/*`] },
        { matches: [`${origin}/widgets/element-call/*`] },
      ],
    }),
  },
  storage: { local: { set } },
};

let injected;

// test-setup.js replaces window.dispatchEvent with a mock; these events must reach the listeners.
const dispatch = (type, detail) => EventTarget.prototype.dispatchEvent.call(window, new CustomEvent(type, { detail }));

beforeAll(async () => {
  jest.spyOn(console, 'log').mockImplementation(() => {});
  jest.spyOn(console, 'debug').mockImplementation(() => {});
  await import('../content.js');
  injected = document.querySelector('script[src="chrome-extension://id/injected.js"]');
});

beforeEach(() => {
  set.mockReset();
});

describe('content script', () => {
  test('a conference page - loaded - injects the page script with the worklet URL and the platform', () => {
    expect(document.documentElement.getAttribute('data-pcm-worklet-url')).toBe(
      'chrome-extension://id/src/audio-worklet/downsampler.js',
    );
    expect(injected).not.toBeNull();
    // The installation's Element entry comes after its Jitsi one and wins.
    expect(injected.dataset.recogPlatform).toBe('matrix');
  });

  test('source content script - injecting the page script - hands it its build literal', () => {
    expect(injected.dataset.recogBuild).toBe('@RECOG_EXTENSION_BUILD@');
  });

  test('the injected script - loaded - removes its tag', () => {
    injected.onload();
    expect(document.querySelector('script[src="chrome-extension://id/injected.js"]')).toBeNull();
  });

  test('page events - dispatched - are kept for the popup', () => {
    dispatch('ktalk-speaker-update', { currentSpeaker: 'Alice', speakerHistory: [], participants: ['Alice'] });
    dispatch('ktalk-connection-status', { connected: false });
    dispatch('ktalk-transcript-update', { transcriptLines: ['hi'] });

    expect(set.mock.calls).toEqual([
      [{ currentSpeaker: 'Alice', speakerHistory: [], participants: ['Alice'], connected: true }],
      [{ connected: false }],
      [{ transcriptLines: ['hi'] }],
    ]);
  });

  test('an invalidated extension context - page events - are skipped without an error', () => {
    set.mockImplementation(() => {
      throw new Error('Extension context invalidated.');
    });
    for (const type of ['ktalk-speaker-update', 'ktalk-connection-status', 'ktalk-transcript-update']) {
      dispatch(type, {});
    }
    expect(set).toHaveBeenCalledTimes(3);
    expect(console.debug).toHaveBeenCalledTimes(3);
  });
});
