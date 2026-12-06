/**
 * The notice that Chrome runs an older load of the extension than the files
 * on disk: when it is due, its text, and where it goes in each Recog panel.
 *
 * @jest-environment jsdom
 */

import { jest } from '@jest/globals';

import { isStaleLoad, showStaleExtensionNotice, staleExtensionText } from './stale_extension.js';
import { createFloatingPanel } from './ui-vas3k.js';

const STAMP = '1.4.3 build 0123456789ab';
const EXTENSION_SRC = 'chrome-extension://id/injected.js';

beforeEach(() => {
  document.body.innerHTML = '';
  jest.spyOn(console, 'warn').mockImplementation(() => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

function ktalkPanel() {
  const panel = document.createElement('div');
  panel.className = 'ktalk-ai-panel';
  const subnav = document.createElement('div');
  subnav.className = 'ktalk-ai-subnav';
  const body = document.createElement('div');
  body.className = 'ktalk-ai-panel-body';
  panel.append(subnav, body);
  document.body.append(panel);
  return panel;
}

function notices() {
  return document.querySelectorAll('.recog-stale-extension');
}

describe('isStaleLoad', () => {
  test('stamps equal - checking - not stale', () => {
    expect(isStaleLoad({ scriptSrc: EXTENSION_SRC, loadedBuild: STAMP, filesBuild: STAMP })).toBe(false);
  });

  test('stamps differ - checking - stale', () => {
    expect(isStaleLoad({ scriptSrc: EXTENSION_SRC, loadedBuild: '1.4.3 build ffffffffffff', filesBuild: STAMP })).toBe(true);
  });

  test('no stamp passed (older content script) - checking - stale', () => {
    expect(isStaleLoad({ scriptSrc: EXTENSION_SRC, loadedBuild: undefined, filesBuild: STAMP })).toBe(true);
  });

  test('page script not loaded by the extension (desktop) - checking - not stale', () => {
    expect(isStaleLoad({ scriptSrc: '', loadedBuild: undefined, filesBuild: STAMP })).toBe(false);
  });

  test('bundle without a stamp - checking - not stale', () => {
    expect(isStaleLoad({ scriptSrc: EXTENSION_SRC, loadedBuild: undefined, filesBuild: '' })).toBe(false);
  });
});

test('the extension name - wording the notice - names it and says what to do', () => {
  expect(staleExtensionText('Jitsi Speaker Detector')).toBe(
    'Chrome работает со старой загрузкой расширения «Jitsi Speaker Detector». '
    + 'Откройте chrome://extensions и нажмите ↻ у этого расширения, а эту вкладку обновите после звонка.',
  );
});

describe('showStaleExtensionNotice', () => {
  test('KTalk panel and a stale load - showing the notice - it sits between the switches and the panel body', () => {
    const panel = ktalkPanel();

    showStaleExtensionNotice(true);

    expect([...panel.children].map((child) => child.className)).toEqual([
      'ktalk-ai-subnav', 'recog-stale-extension', 'ktalk-ai-panel-body',
    ]);
    expect(notices()[0].getAttribute('role')).toBe('status');
    expect(document.getElementById('recog-stale-extension-styles')).not.toBeNull();
  });

  test('notice already shown - showing it again - still one notice', () => {
    ktalkPanel();

    showStaleExtensionNotice(true);
    showStaleExtensionNotice(true);

    expect(notices()).toHaveLength(1);
    expect(document.querySelectorAll('#recog-stale-extension-styles')).toHaveLength(1);
  });

  test('KTalk rebuilt the panel - showing the notice - it is back', () => {
    ktalkPanel();
    showStaleExtensionNotice(true);
    document.querySelector('.ktalk-ai-panel').remove();
    ktalkPanel();

    showStaleExtensionNotice(true);

    expect(document.querySelector('.ktalk-ai-panel > .recog-stale-extension')).not.toBeNull();
  });

  test('floating panel and a stale load - showing the notice - it follows the header', () => {
    createFloatingPanel();

    showStaleExtensionNotice(true);

    const header = document.querySelector('.jitsi-transcript-panel > .jitsi-transcript-header');
    expect(header.nextElementSibling.className).toBe('recog-stale-extension');
    expect(notices()).toHaveLength(1);
  });

  test('current load - showing the notice - nothing is added', () => {
    ktalkPanel();

    showStaleExtensionNotice(false);

    expect(notices()).toHaveLength(0);
    expect(console.warn).not.toHaveBeenCalled();
  });

  test('no panel on the page - showing the notice - nothing is added and nothing throws', () => {
    expect(() => showStaleExtensionNotice(true)).not.toThrow();
    expect(notices()).toHaveLength(0);
  });
});

describe('the loading script', () => {
  async function loadWith(loadedBuild) {
    const script = document.createElement('script');
    script.src = EXTENSION_SRC;
    script.dataset.recogBuild = loadedBuild;
    jest.spyOn(document, 'currentScript', 'get').mockReturnValue(script);
    globalThis.__RECOG_EXTENSION_BUILD__ = STAMP;
    globalThis.__RECOG_EXTENSION_NAME__ = 'Jitsi Speaker Detector';
    let module;
    await jest.isolateModulesAsync(async () => {
      module = await import('./stale_extension.js');
    });
    delete globalThis.__RECOG_EXTENSION_BUILD__;
    delete globalThis.__RECOG_EXTENSION_NAME__;
    return module;
  }

  test('loading script with the same stamp - showing the notice - nothing is added', async () => {
    const { showStaleExtensionNotice: show } = await loadWith(STAMP);
    ktalkPanel();

    show();

    expect(notices()).toHaveLength(0);
  });

  test('loading script with another stamp - showing the notice - the notice is added', async () => {
    const { showStaleExtensionNotice: show } = await loadWith('1.4.3 build ffffffffffff');
    ktalkPanel();

    show();

    expect(notices()[0].textContent).toBe(staleExtensionText('Jitsi Speaker Detector'));
    expect(console.warn).toHaveBeenCalledTimes(1);
  });
});
