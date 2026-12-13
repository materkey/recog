// Pictures pasted into the Copilot chat of the web panel
// (crates/recog-web/static/copilot-images.js with app.js): the paste, the strip,
// the parts sent ahead of the question, and the echo that shows the bridge took them.

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { loadPage, makeEvent } = require('./web_page.cjs');

const markup = fs.readFileSync(path.join(__dirname, '../crates/recog-web/static/index.html'), 'utf8');

class FakeOffscreenCanvas {
    constructor(width, height) {
        Object.assign(this, { width, height });
    }

    getContext() {
        return { drawImage() {} };
    }

    async convertToBlob() {
        return { arrayBuffer: async () => new ArrayBuffer(100) };
    }
}

// The live view, its stream opened and initialised; `chatImages` is what the
// frontend service's init says.
function livePage({ chatImages = true } = {}) {
    const page = loadPage({ hash: '#/live', ready: true });
    Object.assign(page.context, {
        MessageChannel,
        btoa,
        OffscreenCanvas: FakeOffscreenCanvas,
        createImageBitmap: async () => ({ width: 800, height: 600, close() {} }),
    });
    const createElement = page.document.createElement;
    page.document.createElement = tag => {
        const element = createElement(tag);
        if (tag === 'canvas') element.getContext = () => ({ drawImage() {} });
        return element;
    };
    const socket = page.socket();
    socket.open();
    const init = { type: 'init', meeting: null, segments: [] };
    socket.receive(chatImages ? { ...init, chat_images: true } : init);
    const input = page.$('copilot-input');
    const settle = async () => {
        for (let i = 0; i < 20; i++) await page.flush();
    };
    return {
        ...page,
        socket,
        input,
        settle,
        paste(items) {
            const event = makeEvent('paste', {
                clipboardData: {
                    items: items.map(
                        ([kind, type]) => ({ kind, type, getAsFile: () => ({ type }) })
                    ),
                },
            });
            input.dispatchEvent(event);
            return event;
        },
        strip: () => page.document.querySelectorAll('#copilot-attachments .copilot-attachment'),
        bubbles: () => page.document.querySelectorAll('#copilot-messages .copilot-msg').map(
            bubble => page.words(bubble)
        ),
        pending: () => page.evaluate('copilotState.pending.size'),
        frames: () => socket.sent,
        async ask(text) {
            input.value = text;
            page.$('copilot-send-btn').click();
            await settle();
        },
    };
}

test('the page markup - read - loads the shared rules and the paste before app.js, with a strip above the field', () => {
    const order = ['image-parts.js', 'copilot-images.js', 'app.js'].map(
        name => markup.indexOf(`/static/${name}`)
    );
    assert.ok(order.every(
        at => at > 0
    ));
    assert.deepEqual([...order].sort((a, b) => a - b), order);
    assert.ok(markup.indexOf('id="copilot-attachments"') < markup.indexOf('id="copilot-input"'));
});

test('an image pasted into the question field - pasted - attached and shown in the strip', async () => {
    const p = livePage();

    const event = p.paste([['file', 'image/png']]);
    await p.settle();

    assert.equal(event.defaultPrevented, true);
    assert.equal(p.strip().length, 1);
});

test('a preview the page will not let be drawn - pasted - attached, its square left empty and the failure logged', async () => {
    const p = livePage();
    const createElement = p.document.createElement;
    p.document.createElement = tag => {
        const element = createElement(tag);
        if (tag === 'canvas') {
            element.getContext = () => ({
                drawImage() {
                    throw new Error('tainted');
                },
            });
        }
        return element;
    };

    p.paste([['file', 'image/png']]);
    await p.settle();

    assert.equal(p.strip().length, 1);
    assert.ok(p.errors.some(
        args => args[0] === '[copilot] preview not drawn'
    ));
});

test('text pasted - pasted - left to the field', async () => {
    const p = livePage();

    const event = p.paste([['string', 'text/plain']]);
    await p.settle();

    assert.equal(event.defaultPrevented, false);
    assert.equal(p.strip().length, 0);
});

test('a frontend service older than the page - image pasted - refused with how to update it', async () => {
    const p = livePage({ chatImages: false });

    const event = p.paste([['file', 'image/png']]);
    await p.settle();

    assert.equal(event.defaultPrevented, true);
    assert.equal(p.strip().length, 0);
    assert.match(p.bubbles().at(-1), /recog service restart/);
});

test('a reconnect to an old web service with a new bridge - image pasted - refused', async () => {
    const p = livePage();

    p.socket.receive({ type: 'init', meeting: null, segments: [] });
    p.socket.receive({ type: 'copilot_status', status: 'agent_state', agent_state: 'online', chat_images: true });
    p.paste([['file', 'image/png']]);
    await p.settle();

    assert.equal(p.strip().length, 0);
});

test('a bridge that came up after init - its agent_state says images can be pasted - pasted then attached', async () => {
    const p = livePage();
    p.socket.receive({ type: 'init', meeting: null, segments: [], chat_images: false });

    p.socket.receive({ type: 'copilot_status', status: 'agent_state', agent_state: 'online', chat_images: true });
    p.paste([['file', 'image/png']]);
    await p.settle();

    assert.equal(p.strip().length, 1);
});

test('a picture still being prepared - question sent - refused, nothing sent and the question kept', async () => {
    const p = livePage();
    p.context.createImageBitmap = () => new Promise(
        () => {}
    );
    p.paste([['file', 'image/png']]);
    await p.settle();

    await p.ask('что здесь?');

    assert.deepEqual(p.frames(), []);
    assert.equal(p.pending(), 0);
    assert.equal(p.input.value, 'что здесь?');
    assert.match(p.bubbles().at(-1), /Картинка ещё готовится: отправьте вопрос через секунду\./);
});

test('an older bridge coming back - its agent_state without the word - paste refused', async () => {
    const p = livePage();

    p.socket.receive({ type: 'copilot_status', status: 'agent_state', agent_state: 'online' });
    p.paste([['file', 'image/png']]);
    await p.settle();

    assert.equal(p.strip().length, 0);
    assert.match(p.bubbles().at(-1), /recog service restart/);
});

test('five images pasted - pasted - four attached and the limit shown', async () => {
    const p = livePage();

    p.paste(Array.from({ length: 5 }, () => ['file', 'image/png']));
    await p.settle();

    assert.equal(p.strip().length, 4);
    assert.match(p.bubbles().at(-1), /Можно приложить не больше 4 картинок\./);
});

test('an attachment - its remove button clicked - gone from the strip and the question', async () => {
    const p = livePage();
    p.paste([['file', 'image/png'], ['file', 'image/png']]);
    await p.settle();

    p.strip()[0].querySelector('.copilot-attachment-remove').click();
    await p.ask('что здесь?');

    assert.equal(p.strip().length, 0);
    assert.equal(p.frames().at(-1).image_count, 1);
});

test('images without text - sent - placeholder first, then the parts, then the question with its count', async () => {
    const p = livePage();
    const pendingAtSend = [];
    const send = p.socket.send;
    p.socket.send = function sendAndNote(raw) {
        pendingAtSend.push(p.pending());
        send.call(this, raw);
    };
    p.paste([['file', 'image/png']]);
    await p.settle();

    await p.ask('');

    const [part, question] = p.frames();
    assert.deepEqual(pendingAtSend, [1, 1]);
    assert.deepEqual([part.type, part.index, part.seq, part.last], ['copilot_chat_image_part', 0, 0, true]);
    assert.deepEqual([question.type, question.text, question.image_count], ['copilot_chat_message', '', 1]);
    assert.equal(question.request_id, part.request_id);
    assert.equal(p.strip().length, 0);
    assert.equal(p.document.querySelectorAll('#copilot-messages .copilot-msg-user .copilot-msg-images canvas').length, 1);
});

test('a stream closing after the first part - sent - the placeholder fails and no question goes', async () => {
    const p = livePage();
    const send = p.socket.send;
    p.socket.send = function sendOnce(raw) {
        send.call(this, raw);
        this.readyState = 3;
    };
    p.paste([['file', 'image/png']]);
    await p.settle();

    await p.ask('что здесь?');

    assert.equal(p.frames().length, 1);
    assert.equal(p.pending(), 0);
    assert.match(p.bubbles().at(-1), /Картинки не отправлены: соединение с Recog прервано\./);
});

async function askWithImages(p) {
    p.paste([['file', 'image/png'], ['file', 'image/png']]);
    await p.settle();
    await p.ask('что здесь?');
    return p.frames().at(-1);
}

test('a question with images - no echo within 15 s - the placeholder says the images did not reach the Copilot', async () => {
    const p = livePage();
    await askWithImages(p);

    p.timers.advance(14999);
    assert.equal(p.pending(), 1);
    p.timers.advance(1);

    assert.equal(p.pending(), 0);
    assert.match(p.bubbles().at(-1), /Картинки не дошли до Copilot/);
});

test('a question with images - its echo with the count arrives, then 15 s pass - the placeholder keeps waiting', async () => {
    const p = livePage();
    const question = await askWithImages(p);

    p.socket.receive({ type: 'copilot_chat_echo', dialog_id: 'd1', request_id: question.request_id, text: 'что здесь?', image_count: 2 });
    p.timers.advance(15000);

    assert.equal(p.pending(), 1);
    assert.equal(p.document.querySelectorAll('#copilot-messages .copilot-msg-user').length, 1);
});

test('a question with images - its echo comes without the count - the placeholder fails at once', async () => {
    const p = livePage();
    const question = await askWithImages(p);

    p.socket.receive({ type: 'copilot_chat_echo', dialog_id: 'd1', request_id: question.request_id, text: 'что здесь?' });

    assert.equal(p.pending(), 0);
    assert.match(p.bubbles().at(-1), /Картинки не дошли до Copilot/);
});

test('another tab\'s question with images - echoed - shown with the count of its images', () => {
    const p = livePage();

    p.socket.receive({ type: 'copilot_chat_echo', dialog_id: 'd1', request_id: 'other', text: 'а это?', image_count: 2 });

    assert.match(p.bubbles().at(-1), /а это\? 2 изображения$/);
});

test('manual dialog expires - fresh agent takes 20 seconds - image question still receives its answer', async () => {
    const p = livePage();
    const q = await askWithImages(p);
    p.socket.receive({ type: 'copilot_dialog_reset', dialog_id: 'new', request_id: q.request_id });
    p.socket.receive({ type: 'copilot_status', status: 'waiting_for_agent', request_id: q.request_id, ready_timeout_ms: 30000 });
    p.timers.advance(20000);
    assert.equal(p.pending(), 1);
    p.socket.receive({ ...q, type: 'copilot_chat_echo', dialog_id: 'echo' });
    p.socket.receive({ type: 'copilot_reply', dialog_id: 'reply', request_id: q.request_id, text: 'готово' });
    assert.equal(p.pending(), 0);
    assert.equal(p.bubbles().length, 2);
    assert.match(p.bubbles()[1], /готово/);
});
