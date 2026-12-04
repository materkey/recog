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

test('the default pause - awaited - resolves through a message channel', async () => {
    await ImageParts.yieldToPage();
});

test('the shared file - read - never uses setTimeout, which a hidden tab clamps to a second', () => {
    assert.doesNotMatch(fs.readFileSync(SOURCE, 'utf8'), /setTimeout/);
});
