/** @jest-environment-options {"url": "https://example.ktalk.ru/artifacts/records"} */
import { jest } from '@jest/globals';

await jest.unstable_mockModule('./ws.js', () => ({ connectWebSocket: jest.fn() }));
await jest.unstable_mockModule('./platforms/index.js', () => ({
  getPlatform: () => 'ktalk',
  getPlatformDisplayName: () => 'KTalk',
  isJitsiPlatform: () => false,
  getPlatformAdapter: () => ({
    supportsTabInjection: () => true,
    isConferenceAvailable: () => false,
    waitForConference: () => new Promise(() => {}),
  }),
}));
const { state } = await import('./state.js');
const { addAiTab, getKtalkChatTabs, removeKtalkUi, handleTranscriptHistory } = await import('./ui.js');
const { init } = await import('./init.js');
const chat = '<div class="slide-menu-wrapper"><div class="tl-tabset__content"><div class="tl-tab">General</div></div><div class="content"><chat-widget class="native-chat">Messages</chat-widget></div></div>';
const members = '<div class="slide-menu-wrapper"><div class="tl-tabset__content"><div class="tl-tab">Members</div><div class="tl-tab">Moderators</div></div><div class="content"><conference-members-modal>People</conference-members-modal></div></div>';
let observers;
// Since December 2026 the chat's tabs sit in the header of the chat's own card.
const CARD = '<div class="nav-screen-card"><screen-header><div class="tl-tabset__content">'
  + '<div class="tl-tab"><div class="link _active">General</div></div></div></screen-header>'
  + '<div class="nav-screen-card__body">Messages</div></div>';
const shown = (el) => getComputedStyle(el).display !== 'none';

async function openCardChat() {
  window.$conf = { jitsiConf: {} };
  document.body.innerHTML = `<div class="slide-menu-wrapper"><div class="content"><chat-widget>${CARD}</chat-widget></div></div>`;
  init();
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
}

beforeEach(() => {
  jest.useFakeTimers();
  document.body.innerHTML = '';
  delete window.$conf;
  state.transcriptContentElement = null;
  state.copilotContentElement = null;
  state.debugPanelElement = null;
  state.lastAiView = 'transcript';
  state.transcriptLines = [];
  state.isCopilotActive = false;
  state.wsConnected = false;
  observers = [];
  const Observer = window.MutationObserver;
  jest.spyOn(window, 'MutationObserver').mockImplementation(callback => {
    const observer = new Observer(callback);
    observers.push(observer);
    return observer;
  });
});

afterEach(() => {
  observers.forEach(observer => observer.disconnect());
  jest.restoreAllMocks();
  jest.clearAllTimers();
  jest.useRealTimers();
});

test('artifact tabs without a meeting - periodic recovery - never adds Recog', async () => {
  document.body.innerHTML = '<div class="tl-tabset__content">All / My records</div>';
  init();
  jest.advanceTimersByTime(4000);
  await Promise.resolve();
  expect(getKtalkChatTabs()).toBeNull();
  expect(document.querySelector('.ktalk-ai-tab')).toBeNull();
  expect(document.querySelector('.ktalk-ai-panel')).toBeNull();
});

test('chat-shaped sidebar without a conference - tab injection - is refused', () => {
  document.body.innerHTML = chat;
  expect(addAiTab()).toBe(false);
  expect(document.querySelector('.ktalk-ai-tab')).toBeNull();
});

test('conference without chat content - tab injection - does not create an empty destination', () => {
  window.$conf = { jitsiConf: {} };
  document.body.innerHTML = '<div class="slide-menu-wrapper"><div class="tl-tabset__content"></div></div>';
  expect(addAiTab()).toBe(false);
});

test('members sidebar in a conference - periodic recovery - never adds Recog', async () => {
  window.$conf = { jitsiConf: {} };
  document.body.innerHTML = members;
  init();
  jest.advanceTimersByTime(4000);
  await Promise.resolve();
  expect(getKtalkChatTabs()).toBeNull();
  expect(document.querySelector('.ktalk-ai-tab')).toBeNull();
  expect(document.querySelector('.ktalk-ai-panel')).toBeNull();
});

test('chat replaced by members - recovery - removes Recog tab and panel', async () => {
  window.$conf = { jitsiConf: {} };
  document.body.innerHTML = chat;
  init();
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  expect(document.querySelector('.ktalk-ai-tab')).not.toBeNull();
  const wrapper = document.querySelector('.slide-menu-wrapper');
  wrapper.querySelector('.tl-tab:not(.ktalk-ai-tab-wrapper)').textContent = 'Members';
  wrapper.querySelector('chat-widget').replaceWith(document.createElement('conference-members-modal'));
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  expect(document.querySelector('.ktalk-ai-tab')).toBeNull();
  expect(document.querySelector('.ktalk-ai-panel')).toBeNull();
});

test('meeting chat alongside artifact tabs - recovery and click - opens content only inside chat', async () => {
  window.$conf = { jitsiConf: {} };
  document.body.innerHTML = '<div id="artifacts" class="tl-tabset__content">All</div>' + chat;
  init();
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  expect(document.querySelector('#artifacts .ktalk-ai-tab')).toBeNull();
  const tab = document.querySelector('.slide-menu-wrapper .ktalk-ai-tab');
  expect(tab).not.toBeNull();
  tab.click();
  expect(document.querySelector('.ktalk-ai-panel.active .ktalk-transcript-content.active')).not.toBeNull();
  expect(shown(document.querySelector('.native-chat'))).toBe(false);
  delete window.$conf;
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  expect(document.querySelector('.ktalk-ai-tab')).toBeNull();
  expect(document.querySelector('.ktalk-ai-panel')).toBeNull();
  expect(shown(document.querySelector('.native-chat'))).toBe(true);
  expect(state.transcriptContentElement).toBeNull();
});

test('chat tabs in the header of the chat card - opening Recog then General - keeps the tabs and swaps only the chat body', async () => {
  await openCardChat();
  const body = document.querySelector('.nav-screen-card__body');

  document.querySelector('.ktalk-ai-tab').click();

  expect(document.querySelector('.nav-screen-card > .ktalk-ai-panel.active .ktalk-transcript-content.active')).not.toBeNull();
  expect(shown(body)).toBe(false);
  expect(shown(document.querySelector('screen-header'))).toBe(true);

  document.querySelector('.tl-tab:not(.ktalk-ai-tab-wrapper)').click();

  expect(shown(body)).toBe(true);
  expect(document.querySelector('.ktalk-ai-panel.active')).toBeNull();
});

test('Recog open in the chat card - KTalk replaces the chat body - the new body stays hidden until General', async () => {
  await openCardChat();
  document.querySelector('.ktalk-ai-tab').click();

  const fresh = document.createElement('div');
  fresh.className = 'nav-screen-card__body';
  document.querySelector('.nav-screen-card__body').replaceWith(fresh);

  expect(shown(fresh)).toBe(false);
  document.querySelector('.tl-tab:not(.ktalk-ai-tab-wrapper)').click();
  expect(shown(fresh)).toBe(true);
});

test('Copilot open in the chat card - KTalk redraws the whole card - recovery returns to the chat with one closed Recog', async () => {
  await openCardChat();
  document.querySelector('.ktalk-ai-subtab[data-view="copilot"]').click();
  expect(state.isCopilotActive).toBe(true);

  document.querySelector('.nav-screen-card').outerHTML = CARD;
  jest.advanceTimersByTime(2000);
  await Promise.resolve();

  expect(document.querySelectorAll('.ktalk-ai-tab')).toHaveLength(1);
  expect(document.querySelectorAll('.nav-screen-card > .ktalk-ai-panel')).toHaveLength(1);
  expect(document.querySelector('.ktalk-ai-panel.active')).toBeNull();
  expect(state.isCopilotActive).toBe(false);
  expect(shown(document.querySelector('.nav-screen-card__body'))).toBe(true);
});

test('transcript lines received - KTalk redraws the whole card - the rebuilt transcript shows them', async () => {
  await openCardChat();
  handleTranscriptHistory({ segments: [{ id: 1, speaker: 'Speaker A', text: 'hello', ts_display: '10:00:00' }] });
  expect(document.querySelectorAll('.ktalk-msg')).toHaveLength(1);

  document.querySelector('.nav-screen-card').outerHTML = CARD;
  jest.advanceTimersByTime(2000);
  await Promise.resolve();

  expect(document.querySelectorAll('.ktalk-msg')).toHaveLength(1);
  expect(document.querySelector('.ktalk-transcript-empty')).toBeNull();
});

test('Copilot open with a draft - KTalk redraws only the header - the panel, the draft and the selected tab stay', async () => {
  await openCardChat();
  document.querySelector('.ktalk-ai-subtab[data-view="copilot"]').click();
  document.querySelector('.ktalk-copilot-input').value = 'draft';

  document.querySelector('screen-header').outerHTML = '<screen-header><div class="tl-tabset__content">'
    + '<div class="tl-tab"><div class="link _active">General</div></div></div></screen-header>';
  jest.advanceTimersByTime(2000);
  await Promise.resolve();

  expect(document.querySelector('.ktalk-copilot-input').value).toBe('draft');
  expect(document.querySelector('.ktalk-ai-panel.active .ktalk-copilot-content.active')).not.toBeNull();
  expect(document.querySelector('screen-header .ktalk-ai-tab._active')).not.toBeNull();
  expect(state.isCopilotActive).toBe(true);
});

test('Copilot open - KTalk keeps the header and redraws the rest of the card - Recog closes as a whole', async () => {
  await openCardChat();
  document.querySelector('.ktalk-ai-subtab[data-view="copilot"]').click();
  const card = document.querySelector('.nav-screen-card');
  const body = document.createElement('div');
  body.className = 'nav-screen-card__body';

  card.replaceChildren(card.querySelector('screen-header'), body);
  jest.advanceTimersByTime(2000);
  await Promise.resolve();

  expect(document.querySelector('.ktalk-ai-tab._active')).toBeNull();
  expect(document.querySelector('.ktalk-ai-panel.active')).toBeNull();
  expect(state.isCopilotActive).toBe(false);
  expect(shown(body)).toBe(true);
});

test('Follow on and history drawn in a rebuilt hidden panel - opening Recog - shows the newest line, and later checks leave the scroll alone', async () => {
  state.autoScrollEnabled = true;
  await openCardChat();
  handleTranscriptHistory({ segments: [{ id: 1, speaker: 'Speaker A', text: 'hello', ts_display: '10:00:00' }] });
  document.querySelector('.nav-screen-card').outerHTML = CARD;
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  const container = document.querySelector('.ktalk-transcript-messages');
  Object.defineProperty(container, 'scrollHeight', { configurable: true, value: 600 });

  document.querySelector('.ktalk-ai-tab').click();
  expect(container.scrollTop).toBe(600);

  container.scrollTop = 100;
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  expect(container.scrollTop).toBe(100);
});

test('Transcript open here - another tab chooses Copilot - the background check keeps that choice', async () => {
  localStorage.clear();
  await openCardChat();
  document.querySelector('.ktalk-ai-tab').click();
  expect(localStorage.getItem('ktalk-ai-last-view')).toBe('transcript');

  localStorage.setItem('ktalk-ai-last-view', 'copilot');
  jest.advanceTimersByTime(2000);
  await Promise.resolve();

  expect(localStorage.getItem('ktalk-ai-last-view')).toBe('copilot');
});

test('a second chat card before the first - recovery - moves Recog into the new card', async () => {
  await openCardChat();
  const old = document.querySelector('.nav-screen-card');
  old.insertAdjacentHTML('beforebegin', CARD);
  old.hidden = true;
  jest.advanceTimersByTime(2000);
  await Promise.resolve();

  expect(old.querySelector('.ktalk-ai-tab, .ktalk-ai-panel')).toBeNull();
  document.querySelector('.ktalk-ai-tab').click();
  const card = document.querySelector('.nav-screen-card');
  expect(card.querySelector(':scope > .ktalk-ai-panel.active')).not.toBeNull();
  expect(shown(card.querySelector('.nav-screen-card__body'))).toBe(false);
});

test('leaving then joining another meeting - DOM recovery - creates one working tab again', async () => {
  init();
  window.$conf = { jitsiConf: {} };
  document.body.innerHTML = chat;
  await Promise.resolve();
  expect(document.querySelectorAll('.ktalk-ai-tab')).toHaveLength(1);
  delete window.$conf;
  document.body.innerHTML = '<div class="tl-tabset__content">Recordings</div>';
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  expect(document.querySelector('.ktalk-ai-tab')).toBeNull();
  window.$conf = { jitsiConf: {} };
  document.body.innerHTML = chat;
  await Promise.resolve();
  const tab = document.querySelector('.ktalk-ai-tab');
  expect(document.querySelectorAll('.ktalk-ai-tab')).toHaveLength(1);
  tab.click();
  expect(document.querySelector('.ktalk-transcript-content.active')).not.toBeNull();
});

test('stale injected artifact tab - recovery - removes the orphaned control', async () => {
  document.body.innerHTML = '<div class="tl-tabset__content"><div class="ktalk-ai-tab-wrapper"><button class="ktalk-ai-tab">Recog</button></div></div>';
  init();
  jest.advanceTimersByTime(2000);
  await Promise.resolve();
  expect(document.querySelector('.ktalk-ai-tab-wrapper')).toBeNull();
  removeKtalkUi();
  expect(document.querySelector('.tl-tabset__content')).not.toBeNull();
});
