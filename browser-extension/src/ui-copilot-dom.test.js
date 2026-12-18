/**
 * The Copilot chat DOM on KTalk: message buttons, the input's send paths and
 * how a placeholder bubble follows the request's statuses.
 *
 * @jest-environment jsdom
 * @jest-environment-options {"url": "https://ktalk.ru/"}
 */

import { jest } from '@jest/globals';

let state;
let ui;

beforeAll(async () => {
  await jest.unstable_mockModule('./platforms/index.js', () => ({
    __esModule: true,
    getPlatform: jest.fn(() => 'ktalk'),
    getPlatformAdapter: jest.fn(() => null),
    getPlatformDisplayName: jest.fn(() => 'KTalk'),
    detectPlatform: jest.fn(() => 'ktalk'),
    isJitsiPlatform: jest.fn(() => false),
    resetAdapter: jest.fn(),
  }));

  state = (await import('./state.js')).state;
  ui = await import('./ui.js');
});

const realClipboard = navigator.clipboard;

function reset() {
  document.body.innerHTML = `
    <div class="slide-menu-wrapper">
      <div class="tl-tabset__content"><div class="tl-tab">General</div></div>
      <div class="content"><chat-widget class="native-chat"></chat-widget></div>
    </div>
  `;
  state.copilotMessages = [];
  state.copilotMeetingId = null;
  state.previousCopilotChat = null;
  state.copilotUnread = false;
  state.copilotAttachments = [];
  state.copilotPending = new Map();
  state.copilotProactiveMutedUntil = 0;
  state.copilotChannelStatus = 'unknown';
  state.copilotAgentState = 'offline';
  state.copilotLastProactiveAt = 0;
  state.copilotContentElement = null;
  state.transcriptContentElement = null;
  state.isCopilotActive = false;
  state.transcriptLines = [];
  state.currentMeetingId = null;
  state.transcriptMeetingId = null;
  state.wsConnected = false;
  state.wsConnection = null;
  navigator.clipboard = realClipboard;
  navigator.clipboard.writeText.mockClear();
  navigator.clipboard.writeText.mockResolvedValue(undefined);
}

function connectWs(send = jest.fn()) {
  state.wsConnected = true;
  state.wsConnection = { readyState: WebSocket.OPEN, send };
  return send;
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const messages = () => [...document.querySelectorAll('.ktalk-copilot-messages .copilot-msg')];
const texts = () => messages().map((el) => el.querySelector('.copilot-msg-text').textContent);

function sendFromInput(content, text) {
  const input = content.querySelector('.ktalk-copilot-input');
  input.value = text;
  content.querySelector('.ktalk-copilot-send-btn').click();
  return input;
}

describe('Copilot message buttons', () => {
  beforeEach(reset);

  test('an assistant message - copy clicked - copies its text and flashes Copied', async () => {
    jest.useFakeTimers();
    try {
      const el = ui.renderCopilotMessage({ id: 'a1', kind: 'assistant', text: 'ответ', time: '10:00:00' });
      const btn = el.querySelector('.copilot-msg-copy-btn');

      btn.click();
      await Promise.resolve();
      await Promise.resolve();

      expect(navigator.clipboard.writeText).toHaveBeenCalledWith('ответ');
      expect(btn.textContent).toBe('Copied');
      expect(btn.classList.contains('copied')).toBe(true);
      jest.advanceTimersByTime(1500);
      expect(btn.textContent).toBe('Copy');
      expect(btn.classList.contains('copied')).toBe(false);
    } finally {
      jest.useRealTimers();
    }
  });

  test('a proactive message without text - copy clicked and refused - keeps the label', async () => {
    navigator.clipboard.writeText.mockRejectedValueOnce(new Error('denied'));
    const el = ui.renderCopilotMessage({ id: 'p1', kind: 'proactive' });
    const btn = el.querySelector('.copilot-msg-copy-btn');

    btn.click();
    await flush();

    expect(navigator.clipboard.writeText).toHaveBeenCalledWith('');
    expect(btn.textContent).toBe('Copy');
  });

  test('no clipboard API - copy clicked - does nothing', () => {
    navigator.clipboard = undefined;
    const el = ui.renderCopilotMessage({ id: 'a1', kind: 'assistant', text: 'x' });

    expect(() => el.querySelector('.copilot-msg-copy-btn').click()).not.toThrow();
    expect(el.querySelector('.copilot-msg-copy-btn').textContent).toBe('Copy');
  });

  test('a pending message without text or time - rendered - shows an ellipsis and the current time', () => {
    const el = ui.renderCopilotMessage({ id: 'w1', kind: 'assistant', status: 'working', request_id: 'r1' });

    const text = el.querySelector('.copilot-msg-text');
    expect(text.textContent).toBe('…');
    expect(text.classList.contains('pending')).toBe(true);
    expect(el.dataset.copilotRequestId).toBe('r1');
    expect(el.querySelector('.copilot-msg-time').textContent).toMatch(/\d\d:\d\d:\d\d/);
  });

  test('a message of an unknown kind - rendered - labels it with the kind', () => {
    const el = ui.renderCopilotMessage({ kind: 'custom', text: 'x' });

    expect(el.querySelector('.copilot-msg-role').textContent).toBe('custom');
    expect(el.dataset.copilotId).toBeUndefined();
    expect(el.querySelector('.copilot-msg-actions')).toBeNull();
  });
});

describe('Copilot input', () => {
  beforeEach(reset);

  test('text typed - Enter pressed - sends it; Shift+Enter and other keys do not', () => {
    const send = connectWs();
    const content = ui.createCopilotContent();
    const input = content.querySelector('.ktalk-copilot-input');
    input.value = 'вопрос';

    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', shiftKey: true }));
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'a' }));
    expect(send).not.toHaveBeenCalled();

    const enter = new KeyboardEvent('keydown', { key: 'Enter', cancelable: true });
    input.dispatchEvent(enter);
    expect(enter.defaultPrevented).toBe(true);
    expect(send).toHaveBeenCalledTimes(1);
    expect(JSON.parse(send.mock.calls[0][0])).toMatchObject({ type: 'copilot_chat_message', text: 'вопрос' });
  });

  test('a blank input - send clicked - sends nothing and adds no bubble', () => {
    const send = connectWs();
    const content = ui.createCopilotContent();

    sendFromInput(content, '   ');

    expect(send).not.toHaveBeenCalled();
    expect(messages()).toHaveLength(0);
  });

  test('the bridge is offline - send clicked - shows an error and keeps the text', () => {
    const content = ui.createCopilotContent();

    const input = sendFromInput(content, 'вопрос');

    expect(texts()).toEqual(['Bridge offline: сообщение не отправлено.']);
    expect(messages()[0].classList.contains('copilot-msg-error')).toBe(true);
    expect(input.value).toBe('вопрос');
  });

  test('the socket is closing - send clicked - shows the offline error', () => {
    state.wsConnected = true;
    state.wsConnection = { readyState: WebSocket.CLOSING, send: jest.fn() };
    const content = ui.createCopilotContent();

    sendFromInput(content, 'вопрос');

    expect(texts()).toEqual(['Bridge offline: сообщение не отправлено.']);
    expect(state.wsConnection.send).not.toHaveBeenCalled();
  });

  test('the socket throws on send - send clicked - shows a send error and tracks nothing', () => {
    connectWs(jest.fn(() => { throw new Error('boom'); }));
    const content = ui.createCopilotContent();

    sendFromInput(content, 'вопрос');

    expect(texts()).toEqual(['Не удалось отправить сообщение в Copilot.']);
    expect(state.copilotPending.size).toBe(0);
  });

  test('the bridge is up - send clicked - shows the question and a waiting placeholder', () => {
    const send = connectWs();
    const content = ui.createCopilotContent();

    const input = sendFromInput(content, '  вопрос  ');

    const frame = JSON.parse(send.mock.calls[0][0]);
    expect(frame.text).toBe('вопрос');
    expect(texts()).toEqual(['вопрос', 'Жду ответа Claude…']);
    const [user, placeholder] = messages();
    expect(user.classList.contains('copilot-msg-user')).toBe(true);
    expect(placeholder.querySelector('.copilot-msg-text').classList.contains('pending')).toBe(true);
    expect(user.dataset.copilotRequestId).toBe(frame.request_id);
    expect([...state.copilotPending.keys()]).toEqual([frame.request_id]);
    expect(input.value).toBe('');
  });

  test('transcript lines with missing fields - send clicked - sends the window with empty defaults', () => {
    const send = connectWs();
    const content = ui.createCopilotContent();
    state.transcriptLines = [
      { speaker: 'A', text: 'x', time: 't', segment_id: 3 },
      { timestamp: 'T' },
      {},
    ];

    sendFromInput(content, 'вопрос');

    expect(JSON.parse(send.mock.calls[0][0]).transcript_window).toEqual([
      { speaker: 'A', text: 'x', timestamp: 't', segment_id: 3 },
      { speaker: '', text: '', timestamp: 'T', segment_id: 0 },
      { speaker: '', text: '', timestamp: '', segment_id: 0 },
    ]);
  });

  test('transcript lines that are not a list - send clicked - sends an empty window', () => {
    const send = connectWs();
    const content = ui.createCopilotContent();
    state.transcriptLines = null;

    sendFromInput(content, 'вопрос');

    expect(JSON.parse(send.mock.calls[0][0]).transcript_window).toEqual([]);
  });
});

describe('Copilot across meetings', () => {
  const join = (id) => ui.handleTranscriptHistory({ meeting_id: id, segments: [] });

  beforeEach(() => {
    reset();
    connectWs();
    join('first');
  });

  test('a call ends - another starts in the same tab - only the new chat survives a sidebar redraw', () => {
    const content = ui.createCopilotContent();
    const input = sendFromInput(content, 'old question');
    input.value = 'old draft';
    ui.handleCopilotReply({ kind: 'proactive', text: 'old hint', meeting_id: 'first' });
    ui.appendCopilotSystemMessage('Встреча закончилась');
    ui.handleNewMeeting({ meeting_id: 'background' });
    expect(texts()).toEqual([]);

    join('second');

    expect(texts()).toEqual([]);
    expect(content.querySelector('.ktalk-copilot-empty')).not.toBeNull();
    expect(input.value).toBe('');
    expect(state.copilotPending.size).toBe(0);
    expect(state.copilotUnread).toBe(false);
    ui.handleCopilotReply({ kind: 'proactive', text: 'new hint', meeting_id: 'second' });
    content.remove();
    ui.createCopilotContent();
    expect(texts()).toEqual(['new hint']);
  });

  test('a call reconnects or reopens after leave - the same meeting is confirmed - chat stays', () => {
    ui.handleCopilotReply({ text: 'answer', meeting_id: 'first' });
    join('first');
    expect(texts()).toEqual(['answer']);
    ui.handleNewMeeting({ meeting_id: 'background' });
    state.copilotContentElement.remove();
    ui.createCopilotContent();
    expect(texts()).toEqual([]);
    join('first');

    expect(texts()).toEqual(['answer']);
  });

  test('the sidebar is closed during a switch - Copilot opens in the next call - no old messages replay', () => {
    ui.handleCopilotReply({ text: 'old answer', meeting_id: 'first' });
    ui.removeKtalkUi();
    ui.handleNewMeeting({ meeting_id: 'background' });
    join('second');

    ui.createCopilotContent();

    expect(texts()).toEqual([]);
    expect(state.previousCopilotChat).toBeNull();
  });

  test('a question is pending - the call ends and the same call is rejoined - its placeholder says it was cut off', () => {
    sendFromInput(ui.createCopilotContent(), 'question');
    const [request_id] = state.copilotPending.keys();
    ui.handleNewMeeting({ meeting_id: 'background' });
    join('first');

    ui.handleCopilotStatus({ status: 'error', message: 'late error', request_id });

    expect(texts()).toEqual(['question', 'Встреча закончилась до получения ответа.']);
    expect(state.copilotPending.size).toBe(0);
  });

  test('a question is pending in the call - its answer carries another meeting id - the answer replaces its placeholder', () => {
    sendFromInput(ui.createCopilotContent(), 'question');
    const [request_id] = state.copilotPending.keys();

    ui.handleCopilotReply({ kind: 'reply', meeting_id: 'other', text: 'answer', request_id });

    expect(texts()).toEqual(['question', 'answer']);
    expect(state.copilotPending.size).toBe(0);
  });

  test('a switch without a leave - old replies and a late error arrive - the new chat stays empty', () => {
    sendFromInput(ui.createCopilotContent(), 'old question');
    const [request_id] = state.copilotPending.keys();
    join('second');

    ui.handleCopilotReply({ meeting_id: 'first', text: 'old answer', request_id });
    ui.handleCopilotReply({ meeting_id: null, kind: 'reply', text: 'untagged old answer', request_id });
    ui.handleCopilotStatus({ status: 'error', message: 'old error', request_id });

    expect(texts()).toEqual([]);
    expect(state.copilotMessages).toEqual([]);
  });
});

describe('Copilot outside a confirmed call', () => {
  beforeEach(() => {
    reset();
    connectWs();
  });

  test.each([
    ['before a join, the manual agent answers', null],
    ['after a refused join, the bridge stamps the joined tab\'s call', 'owner'],
  ])('no confirmed call - this tab asks and %s - the answer replaces its placeholder', (_, meeting_id) => {
    sendFromInput(ui.createCopilotContent(), 'question');
    const [request_id] = state.copilotPending.keys();

    ui.handleCopilotReply({ kind: 'reply', meeting_id, text: 'answer', request_id });

    expect(texts()).toEqual(['question', 'answer']);
    expect(state.copilotPending.size).toBe(0);
  });

  test.each([
    ['an untagged hint', { kind: 'proactive', text: 'hint' }],
    ['a hint of another call', { kind: 'proactive', meeting_id: 'owner', text: 'hint' }],
    ['another tab\'s answer', { kind: 'reply', meeting_id: 'owner', text: 'answer', request_id: 'other-tab' }],
    ['another tab\'s untagged answer', { kind: 'reply', meeting_id: null, text: 'answer', request_id: 'other-tab' }],
  ])('no confirmed call - %s arrives - the chat stays empty', (_, frame) => {
    const content = ui.createCopilotContent();

    ui.handleCopilotReply(frame);

    expect(texts()).toEqual([]);
    expect(state.copilotMessages).toEqual([]);
    expect(content.querySelector('.ktalk-copilot-empty')).not.toBeNull();
  });
});

describe('Copilot placeholder updates', () => {
  let requestId;

  beforeEach(() => {
    reset();
    const send = connectWs();
    const content = ui.createCopilotContent();
    sendFromInput(content, 'вопрос');
    requestId = JSON.parse(send.mock.calls[0][0]).request_id;
  });

  const placeholder = () => messages()[1];

  test('a working status - received - says Claude is thinking and stays pending', () => {
    ui.handleCopilotStatus({ status: 'working', request_id: requestId });

    expect(placeholder().querySelector('.copilot-msg-text').textContent).toBe('Claude думает…');
    expect(placeholder().querySelector('.copilot-msg-text').classList.contains('pending')).toBe(true);
  });

  test('another status - received - shows it and drops the pending look', () => {
    ui.handleCopilotStatus({ status: 'queued', request_id: requestId });

    expect(placeholder().querySelector('.copilot-msg-text').textContent).toBe('Status: queued');
    expect(placeholder().querySelector('.copilot-msg-text').classList.contains('pending')).toBe(false);
  });

  test('a status frame without a status - received - shows it as unknown', () => {
    ui.handleCopilotStatus({ request_id: requestId });

    expect(placeholder().querySelector('.copilot-msg-text').textContent).toBe('Status: unknown');
  });

  test('a status for another request - received - leaves the placeholder', () => {
    ui.handleCopilotStatus({ status: 'working', request_id: 'other' });
    ui.handleCopilotStatus(null);

    expect(placeholder().querySelector('.copilot-msg-text').textContent).toBe('Жду ответа Claude…');
  });

  test('a done status with a message - received - turns the placeholder into a status without buttons', () => {
    ui.handleCopilotStatus({ status: 'done', request_id: requestId, message: 'готово' });

    const el = placeholder();
    expect(el.classList.contains('copilot-msg-status')).toBe(true);
    expect(el.classList.contains('copilot-msg-assistant')).toBe(false);
    expect(el.querySelector('.copilot-msg-role').textContent).toBe('Status');
    expect(el.querySelector('.copilot-msg-text').textContent).toBe('готово');
    expect(el.querySelector('.copilot-msg-actions')).toBeNull();
    expect(state.copilotPending.size).toBe(0);
  });

  test('a done status for an unknown request - received - adds nothing', () => {
    ui.handleCopilotStatus({ status: 'done', request_id: 'other' });

    expect(messages()).toHaveLength(2);
    expect(state.copilotPending.size).toBe(1);
  });

  test('an error status without a message - received - shows the default error', () => {
    ui.handleCopilotStatus({ status: 'error', request_id: requestId });

    expect(placeholder().querySelector('.copilot-msg-role').textContent).toBe('Error');
    expect(placeholder().querySelector('.copilot-msg-text').textContent).toBe('Claude не смог ответить.');
  });

  test('an error status for no request - received - appends an error bubble', () => {
    ui.handleCopilotStatus({ status: 'error', message: 'сбой' });

    expect(texts()).toEqual(['вопрос', 'Жду ответа Claude…', 'сбой']);
    expect(state.copilotPending.size).toBe(1);
  });

  test('channel offline with nothing pending - received - appends one offline bubble', () => {
    state.copilotPending.clear();

    ui.handleCopilotStatus({ status: 'channel_disconnected' });

    expect(texts()[2]).toBe('Channel offline: Claude не подключён.');
    expect(state.copilotChannelStatus).toBe('channel_disconnected');
  });

  test('a pending entry without a placeholder id - channel offline - is dropped silently', () => {
    state.copilotPending.set('ghost', {});

    ui.handleCopilotStatus({ status: 'channel_disconnected' });

    expect(state.copilotPending.size).toBe(0);
    expect(placeholder().querySelector('.copilot-msg-text').textContent).toBe('Channel offline: Claude не подключён.');
  });

  test('a reply - received - fills the placeholder and copy then copies the reply', async () => {
    ui.handleCopilotReply({ request_id: requestId, text: 'ответ' });

    const el = placeholder();
    expect(el.querySelector('.copilot-msg-text').textContent).toBe('ответ');
    expect(el.querySelector('.copilot-msg-text').classList.contains('pending')).toBe(false);
    expect(el.querySelectorAll('.copilot-msg-actions')).toHaveLength(1);
    el.querySelector('.copilot-msg-copy-btn').click();
    await flush();
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith('ответ');
  });

  test('a bridge disconnect with a pending entry lacking its placeholder id - received - clears it', () => {
    state.copilotPending.set('ghost', null);

    ui.handleCopilotBridgeDisconnect();

    expect(state.copilotPending.size).toBe(0);
    expect(placeholder().querySelector('.copilot-msg-text').textContent).toBe('Bridge offline: соединение прервано.');
  });
});

describe('Copilot pasted images', () => {
  const realGetContext = HTMLCanvasElement.prototype.getContext;

  beforeEach(() => {
    reset();
    state.copilotAttachments = [];
    state.copilotChatImages = true;
    globalThis.createImageBitmap = jest.fn(async () => ({ width: 800, height: 600, close: jest.fn() }));
    globalThis.OffscreenCanvas = class {
      constructor(width, height) {
        Object.assign(this, { width, height });
      }

      getContext() {
        return { drawImage: () => {} };
      }

      async convertToBlob() {
        return { arrayBuffer: async () => new Uint8Array(100).buffer };
      }
    };
    HTMLCanvasElement.prototype.getContext = () => ({ drawImage: () => {} });
    // jsdom has none; the parts yield to the page through one between them.
    globalThis.MessageChannel = class {
      constructor() {
        this.port1 = { onmessage: null, close: () => {} };
        this.port2 = {
          postMessage: () => Promise.resolve().then(
            () => this.port1.onmessage?.({})
          ),
        };
      }
    };
  });

  afterEach(() => {
    HTMLCanvasElement.prototype.getContext = realGetContext;
    delete globalThis.MessageChannel;
  });

  function paste(target, items) {
    const event = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', {
      value: {
        items: items.map(
          ([kind, type]) => ({ kind, type, getAsFile: () => ({ type }) })
        ),
      },
    });
    target.dispatchEvent(event);
    return event;
  }

  async function settle() {
    for (let i = 0; i < 20; i++) await flush();
  }

  const strip = (content) => content.querySelectorAll('.ktalk-copilot-attachment');

  test('pasted images - meeting changes during send - neither the question nor the next draft crosses over', async () => {
    const send = connectWs();
    ui.handleTranscriptHistory({ meeting_id: 'first', segments: [] });
    const content = ui.createCopilotContent();
    const input = content.querySelector('.ktalk-copilot-input');
    paste(input, [['file', 'image/png']]);
    await settle();
    sendFromInput(content, 'old question');
    paste(input, [['file', 'image/png']]);

    ui.handleTranscriptHistory({ meeting_id: 'second', segments: [] });
    await settle();

    expect(send.mock.calls.map(([raw]) => JSON.parse(raw).type)).toEqual(['copilot_chat_image_part']);
    expect(state.copilotAttachments).toEqual([]);
    expect(strip(content)).toHaveLength(0);
    expect(texts()).toEqual([]);
  });

  test('a paste fails - the meeting changes before it is read - its error stays out of the new chat', async () => {
    connectWs();
    ui.handleTranscriptHistory({ meeting_id: 'first', segments: [] });
    const content = ui.createCopilotContent();
    globalThis.createImageBitmap.mockRejectedValueOnce(new Error('broken'));
    paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png']]);

    ui.handleTranscriptHistory({ meeting_id: 'second', segments: [] });
    await settle();

    expect(texts()).toEqual([]);
    expect(state.copilotMessages).toEqual([]);
  });

  test('an image pasted into the input - pasted - attached to the next question and kept from the page', async () => {
    const content = ui.createCopilotContent();
    const pageListener = jest.fn();
    document.addEventListener('paste', pageListener);

    const event = paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png']]);
    await settle();

    expect(event.defaultPrevented).toBe(true);
    expect(pageListener).not.toHaveBeenCalled();
    expect(state.copilotAttachments).toHaveLength(1);
    expect(strip(content)).toHaveLength(1);
    document.removeEventListener('paste', pageListener);
  });

  test('a preview the page will not let be drawn - pasted - attached, its square left empty', async () => {
    HTMLCanvasElement.prototype.getContext = () => ({
      drawImage: () => {
        throw new Error('tainted');
      },
    });
    const content = ui.createCopilotContent();

    paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png']]);
    await settle();

    expect(state.copilotAttachments).toHaveLength(1);
    expect(strip(content)[0].querySelector('canvas')).not.toBeNull();
  });

  test('services older than the extension - image pasted - refused with how to update them', async () => {
    state.copilotChatImages = false;
    const content = ui.createCopilotContent();

    const event = paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png']]);
    await settle();

    expect(event.defaultPrevented).toBe(true);
    expect(state.copilotAttachments).toEqual([]);
    expect(texts().at(-1)).toContain('recog service restart');
  });

  test('text pasted, or an image pasted elsewhere - pasted - left to the input and the page', async () => {
    const content = ui.createCopilotContent();
    document.body.insertAdjacentHTML('beforeend', '<textarea class="page-chat"></textarea>');

    const text = paste(content.querySelector('.ktalk-copilot-input'), [['string', 'text/plain']]);
    const elsewhere = paste(document.querySelector('.page-chat'), [['file', 'image/png']]);
    await settle();

    expect(text.defaultPrevented).toBe(false);
    expect(elsewhere.defaultPrevented).toBe(false);
    expect(state.copilotAttachments).toEqual([]);
  });

  test('five images pasted at once - pasted - four attached and the limit shown', async () => {
    const content = ui.createCopilotContent();

    paste(content.querySelector('.ktalk-copilot-input'), Array.from({ length: 5 }, () => ['file', 'image/png']));
    await settle();

    expect(state.copilotAttachments).toHaveLength(4);
    expect(strip(content)).toHaveLength(4);
    expect(texts().at(-1)).toBe('Можно приложить не больше 4 картинок.');
  });

  test('an attachment - its remove button clicked - gone from the question and the strip', async () => {
    const content = ui.createCopilotContent();
    paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png'], ['file', 'image/png']]);
    await settle();

    strip(content)[0].querySelector('.ktalk-copilot-attachment-remove').click();

    expect(state.copilotAttachments).toHaveLength(1);
    expect(strip(content)).toHaveLength(1);
  });

  test('images without text - sent - placeholder first, then the parts, then the question with its count', async () => {
    const pendingAtFirstSend = [];
    const send = connectWs(jest.fn(
      () => pendingAtFirstSend.push(state.copilotPending.size)
    ));
    const content = ui.createCopilotContent();
    paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png']]);
    await settle();

    sendFromInput(content, '');
    await settle();

    const frames = send.mock.calls.map(
      ([text]) => JSON.parse(text)
    );
    expect(pendingAtFirstSend[0]).toBe(1);
    expect(frames.map(
      (f) => f.type
    )).toEqual(['copilot_chat_image_part', 'copilot_chat_message']);
    expect(frames[1]).toMatchObject({ text: '', image_count: 1, request_id: frames[0].request_id });
    expect(state.copilotAttachments).toEqual([]);
    expect(strip(content)).toHaveLength(0);
    expect(document.querySelectorAll('.copilot-msg-user .copilot-msg-images canvas')).toHaveLength(1);
  });

  test('a picture still being prepared - sent - refused, nothing sent and the question kept', async () => {
    const send = connectWs(jest.fn());
    globalThis.createImageBitmap = jest.fn(
      () => new Promise(() => {})
    );
    const content = ui.createCopilotContent();
    paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png']]);
    await settle();

    sendFromInput(content, 'что здесь?');
    await settle();

    expect(send).not.toHaveBeenCalled();
    expect(state.copilotPending.size).toBe(0);
    expect(state.copilotAttachments).toHaveLength(1);
    expect(content.querySelector('.ktalk-copilot-input').value).toBe('что здесь?');
    expect(texts().at(-1)).toBe('Картинка ещё готовится: отправьте вопрос через секунду.');
  });

  test('the connection closing after the first part - sent - the placeholder fails and no question goes', async () => {
    const send = connectWs(jest.fn(
      () => {
        state.wsConnection.readyState = WebSocket.CLOSED;
      }
    ));
    const content = ui.createCopilotContent();
    paste(content.querySelector('.ktalk-copilot-input'), [['file', 'image/png']]);
    await settle();

    sendFromInput(content, 'что здесь?');
    await settle();

    expect(send).toHaveBeenCalledTimes(1);
    expect(state.copilotPending.size).toBe(0);
    expect(texts().at(-1)).toBe('Картинки не отправлены: соединение с Recog прервано.');
  });

  test('an agent state primer saying chat_images - received - images may be pasted', () => {
    state.copilotChatImages = false;

    ui.handleCopilotStatus({ type: 'copilot_status', status: 'agent_state', agent_state: 'online', chat_images: true });

    expect(state.copilotChatImages).toBe(true);
  });

  test('an agent state without chat_images - received - images may no longer be pasted', () => {
    state.copilotChatImages = true;

    ui.handleCopilotStatus({ type: 'copilot_status', status: 'agent_state', agent_state: 'online' });

    expect(state.copilotChatImages).toBe(false);
  });
});
