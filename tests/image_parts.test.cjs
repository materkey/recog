// The shared rules of images sent in parts over the bridge
// (crates/recog-web/static/image-parts.js): the size and format an image is sent
// in, the parts, and the send loop that stops at the first part it cannot send.

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const SOURCE = path.join(__dirname, '../crates/recog-web/static/image-parts.js');
const ImageParts = require(SOURCE);

const { LIMITS } = ImageParts;

test('a large picture - scaled for its profile - keeps its proportions within the longest side', () => {
    assert.deepEqual(ImageParts.scaledSize(1920, 1080, 2560), { width: 1920, height: 1080 });
    assert.deepEqual(ImageParts.scaledSize(5120, 2880, 2560), { width: 2560, height: 1440 });
    assert.deepEqual(ImageParts.scaledSize(1000, 3000, 2000), { width: 667, height: 2000 });
    assert.deepEqual(ImageParts.scaledSize(1, 10000, 2000), { width: 1, height: 2000 });
});

function fakeCanvas(sizes) {
    const calls = [];
    return {
        calls,
        render(source, size) {
            calls.push(['render', size.width, size.height]);
            return { size };
        },
        async encode(drawn, type, quality) {
            calls.push(['encode', type, quality]);
            return new Uint8Array(sizes[type]);
        },
    };
}

test('a PNG within the profile - encoded - stays PNG', async () => {
    const canvas = fakeCanvas({ 'image/png': 100 });

    const image = await ImageParts.encodeImage({ width: 5120, height: 2880 }, ImageParts.SNAPSHOT, canvas);

    assert.equal(image.mimeType, 'image/png');
    assert.equal(image.bytes.length, 100);
    assert.deepEqual([image.width, image.height], [2560, 1440]);
    assert.deepEqual(canvas.calls, [['render', 2560, 1440], ['encode', 'image/png', undefined]]);
});

test('a PNG past the profile - encoded - becomes a JPEG of quality 0.9', async () => {
    const canvas = fakeCanvas({ 'image/png': LIMITS.MAX_IMAGE_BYTES + 1, 'image/jpeg': 500 });

    const image = await ImageParts.encodeImage({ width: 800, height: 600 }, ImageParts.SNAPSHOT, canvas);

    assert.equal(image.mimeType, 'image/jpeg');
    assert.equal(image.bytes.length, 500);
    assert.deepEqual(canvas.calls.at(-1), ['encode', 'image/jpeg', 0.9]);
});

test('a pasted picture - encoded for the chat - at most 2000 points, JPEG past 1 MiB, nothing past 3 MiB', async () => {
    const MiB = 1024 * 1024;
    const png = fakeCanvas({ 'image/png': MiB });
    const jpeg = fakeCanvas({ 'image/png': MiB + 1, 'image/jpeg': 3 * MiB });
    const tooLarge = fakeCanvas({ 'image/png': MiB + 1, 'image/jpeg': 3 * MiB + 1 });

    const kept = await ImageParts.encodeImage({ width: 4000, height: 3000 }, ImageParts.PASTE, png);
    const reencoded = await ImageParts.encodeImage({ width: 800, height: 600 }, ImageParts.PASTE, jpeg);
    const refused = await ImageParts.encodeImage({ width: 800, height: 600 }, ImageParts.PASTE, tooLarge);

    assert.deepEqual([kept.mimeType, kept.width, kept.height], ['image/png', 2000, 1500]);
    assert.equal(reencoded.mimeType, 'image/jpeg');
    assert.equal(refused, null);
    assert.ok(ImageParts.PASTE.maxBytes * LIMITS.MAX_IMAGES <= LIMITS.MAX_REQUEST_BYTES);
});

test('a JPEG still past the profile - encoded - gives nothing', async () => {
    const big = LIMITS.MAX_IMAGE_BYTES + 1;
    const canvas = fakeCanvas({ 'image/png': big, 'image/jpeg': big });

    assert.equal(await ImageParts.encodeImage({ width: 800, height: 600 }, ImageParts.SNAPSHOT, canvas), null);
});

test('bytes across the chunk boundary - written in base64 - same as Node writes them', () => {
    const bytes = new Uint8Array(0x8000 * 2 + 7);
    for (let i = 0; i < bytes.length; i++) bytes[i] = (i * 31 + 7) % 256;

    assert.equal(ImageParts.base64Of(bytes), Buffer.from(bytes).toString('base64'));
});

test('bytes of two parts and a bit - cut - three parts, only the last marked', () => {
    const bytes = new Uint8Array(LIMITS.PART_BYTES * 2 + 5);

    const parts = ImageParts.cutParts(bytes);

    assert.deepEqual(
        parts.map(
            part => [part.seq, part.last, part.bytes.length]
        ),
        [[0, false, LIMITS.PART_BYTES], [1, false, LIMITS.PART_BYTES], [2, true, 5]]
    );
});

function sender({ openFor = Infinity } = {}) {
    const frames = [];
    let pauses = 0;
    return {
        frames,
        pauses: () => pauses,
        send: text => frames.push(JSON.parse(text)),
        isOpen: () => frames.length < openFor,
        pause: async () => {
            pauses += 1;
        },
    };
}

test('an image of three parts - sent - each part in its own frame with a pause after it', async () => {
    const bytes = new Uint8Array(LIMITS.PART_BYTES * 2 + 5).fill(65);
    const s = sender();

    const result = await ImageParts.sendParts({
        type: 'screen_share_snapshot_part', requestId: 'r1', index: 1, bytes, send: s.send, isOpen: s.isOpen, pause: s.pause,
    });

    assert.deepEqual(result, { sent: true, parts: 3 });
    assert.equal(s.pauses(), 3);
    assert.deepEqual(
        s.frames.map(
            f => [f.type, f.request_id, f.index, f.seq, f.last]
        ),
        [
            ['screen_share_snapshot_part', 'r1', 1, 0, false],
            ['screen_share_snapshot_part', 'r1', 1, 1, false],
            ['screen_share_snapshot_part', 'r1', 1, 2, true],
        ]
    );
    assert.equal(Buffer.from(s.frames[2].data, 'base64').toString(), 'AAAAA');
});

test('a socket that closes after one part - sent - stops before the second', async () => {
    const s = sender({ openFor: 1 });

    const result = await ImageParts.sendParts({
        type: 't', requestId: 'r1', index: 0, bytes: new Uint8Array(LIMITS.PART_BYTES + 1), send: s.send, isOpen: s.isOpen, pause: s.pause,
    });

    assert.deepEqual(result, { sent: false, parts: 1 });
    assert.equal(s.frames.length, 1);
});

test('a part whose frame would pass the bridge limit - sent - nothing goes out', async () => {
    const s = sender();

    const result = await ImageParts.sendParts({
        type: 't', requestId: 'r1', index: 0, bytes: new Uint8Array(900 * 1024), send: s.send, isOpen: s.isOpen, pause: s.pause, partBytes: 900 * 1024,
    });

    assert.deepEqual(result, { sent: false, parts: 0 });
    assert.equal(s.frames.length, 0);
});

test('two images of a question - sent - the parts of each in order, with its index', async () => {
    const s = sender();
    const images = [{ bytes: new Uint8Array(10) }, { bytes: new Uint8Array(LIMITS.PART_BYTES + 1) }];

    const sent = await ImageParts.sendImages({
        type: 'copilot_chat_image_part', requestId: 'q1', images, send: s.send, isOpen: s.isOpen, pause: s.pause,
    });

    assert.equal(sent, true);
    assert.deepEqual(
        s.frames.map(
            f => [f.request_id, f.index, f.seq, f.last]
        ),
        [['q1', 0, 0, true], ['q1', 1, 0, false], ['q1', 1, 1, true]]
    );
});

test('a socket that closes after the first image - the question\'s images sent - stops and says so', async () => {
    const s = sender({ openFor: 1 });
    const images = [{ bytes: new Uint8Array(1) }, { bytes: new Uint8Array(1) }];

    const sent = await ImageParts.sendImages({
        type: 't', requestId: 'q1', images, send: s.send, isOpen: s.isOpen, pause: s.pause,
    });

    assert.equal(sent, false);
    assert.equal(s.frames.length, 1);
});

test('a paste of text, a file and two images - read - only the images, in order', () => {
    const data = {
        items: [['string', 'text/plain', null], ['file', 'application/pdf', 'doc'], ['file', 'image/png', 'a'], ['file', 'image/jpeg', 'b']].map(
            ([kind, type, file]) => ({ kind, type, getAsFile: () => file })
        ),
    };

    assert.deepEqual(ImageParts.pastedImageFiles(data), ['a', 'b']);
    assert.deepEqual(ImageParts.pastedImageFiles(null), []);
});

// Decodes every file to a bitmap of the given size; encodes to `sizes` bytes of each type.
function pasteDeps({ width = 800, height = 600, sizes = { 'image/png': 1000 } } = {}) {
    const closed = [];
    return {
        closed,
        decode: async file => {
            if (file === 'broken') throw new Error('cannot decode');
            return { width, height, close: () => closed.push(file) };
        },
        canvas: {
            render: (source, size) => ({ ...size }),
            encode: async (drawn, type) => new Uint8Array(sizes[type] ?? 0),
        },
    };
}

test('a pasted picture - attached - kept as its PNG with a small preview and its bitmap released', async () => {
    const deps = pasteDeps({ width: 4000, height: 3000 });
    const list = [];

    const error = await ImageParts.attachPasted(list, ['a'], deps);

    assert.equal(error, null);
    assert.equal(list.length, 1);
    assert.deepEqual([list[0].mimeType, list[0].width, list[0].height, list[0].bytes.length], ['image/png', 2000, 1500, 1000]);
    assert.deepEqual(list[0].preview, { width: 96, height: 72 });
    assert.deepEqual(deps.closed, ['a']);
});

test('three pictures attached - two more pasted - the fourth kept, the fifth refused with the limit named', async () => {
    const list = [{}, {}, {}];

    const error = await ImageParts.attachPasted(list, ['a', 'b'], pasteDeps());

    assert.equal(error, ImageParts.PASTE_ERRORS.tooMany);
    assert.equal(list.length, LIMITS.MAX_IMAGES);
    assert.match(error, new RegExp(String(LIMITS.MAX_IMAGES)));
});

// Decoding waits until `release()`: a paste caught while it is prepared.
function slowDeps() {
    const deps = pasteDeps();
    let release;
    const gate = new Promise(
        resolve => {
            release = resolve;
        }
    );
    const decode = deps.decode;
    deps.decode = async file => {
        await gate;
        return decode(file);
    };
    return { deps, release: () => release() };
}

test('three pictures attached - two pastes of one prepared at once - one kept, the other refused with the limit', async () => {
    const list = [{}, {}, {}];
    const { deps, release } = slowDeps();

    const first = ImageParts.attachPasted(list, ['a'], deps);
    const second = ImageParts.attachPasted(list, ['b'], deps);
    release();

    assert.deepEqual(await Promise.all([first, second]), [null, ImageParts.PASTE_ERRORS.tooMany]);
    assert.equal(list.length, LIMITS.MAX_IMAGES);
    assert.equal(ImageParts.preparing(list), false);
});

test('a picture being prepared - asked - its place taken at once and it is said to be preparing', async () => {
    const list = [];
    const { deps, release } = slowDeps();

    const pasted = ImageParts.attachPasted(list, ['a'], deps);

    assert.equal(list.length, 1);
    assert.equal(ImageParts.preparing(list), true);
    release();
    assert.equal(await pasted, null);
    assert.equal(ImageParts.preparing(list), false);
    assert.equal(list[0].mimeType, 'image/png');
});

test('a picture removed while it is prepared - prepared - not put back', async () => {
    const list = [];
    const { deps, release } = slowDeps();
    const pasted = ImageParts.attachPasted(list, ['a'], deps);

    list.splice(0);
    release();
    await pasted;

    assert.deepEqual(list, []);
});

test('a picture too large even as JPEG, or unreadable - attached - refused, its bitmap released', async () => {
    const big = ImageParts.PASTE.maxBytes + 1;
    const deps = pasteDeps({ sizes: { 'image/png': big, 'image/jpeg': big } });
    const list = [];

    assert.equal(await ImageParts.attachPasted(list, ['a'], deps), ImageParts.PASTE_ERRORS.tooLarge);
    assert.equal(await ImageParts.attachPasted(list, ['broken'], deps), ImageParts.PASTE_ERRORS.unreadable);
    assert.deepEqual(list, []);
    assert.deepEqual(deps.closed, ['a']);
});

test('a canvas that throws while drawing or encoding - attached - refused as unreadable, its place freed and its bitmap released', async () => {
    for (const broken of ['render', 'encode']) {
        const deps = pasteDeps();
        deps.canvas[broken] = () => {
            throw new Error('canvas lost');
        };
        const list = [];

        const error = await ImageParts.attachPasted(list, ['a'], deps);

        assert.equal(error, ImageParts.PASTE_ERRORS.unreadable, broken);
        assert.deepEqual(list, [], broken);
        assert.deepEqual(deps.closed, ['a'], broken);
    }
});

test('a count of images - labelled - in Russian', () => {
    assert.equal(ImageParts.imagesLabel(1), '1 изображение');
    assert.equal(ImageParts.imagesLabel(4), '4 изображения');
});

test('the default pause - awaited - resolves through a message channel', async () => {
    await ImageParts.yieldToPage();
});

test('the shared file - read - never uses setTimeout, which a hidden tab clamps to a second', () => {
    assert.doesNotMatch(fs.readFileSync(SOURCE, 'utf8'), /setTimeout/);
});
