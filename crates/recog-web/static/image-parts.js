// Images that cross the Recog bridge in parts (docs/plans/2026-12-04-screen-share-snapshot.md):
// the limits of `recog_core::image_parts`, the size and format an image is sent in,
// and the parts with their send loop. The extension (webpack imports this file) and
// the web UI (a classic script) share it. Nothing here touches the page: the canvas
// calls are passed in, so the rules are tested without a browser.
/* global module -- defined where the file is bundled or required, absent in the web page */
(function (root) {
    'use strict';

    // The constants of crates/recog-core/src/image_parts.rs, which
    // crates/recog-core/tests/protocol_js.rs holds equal to these.
    const LIMITS = Object.freeze({
        PART_BYTES: 192 * 1024,
        MAX_IMAGES: 4,
        MAX_IMAGE_BYTES: 4 * 1024 * 1024,
        MAX_REQUEST_BYTES: 12 * 1024 * 1024,
        MAX_FRAME_BYTES: 1024 * 1024,
        MAX_SIDE: 8192,
    });

    const JPEG_QUALITY = 0.9;

    // A frame of a screen share: slide text stays readable, so PNG up to the image
    // limit and only then JPEG.
    const SNAPSHOT = Object.freeze({
        maxSide: 2560,
        pngBytes: LIMITS.MAX_IMAGE_BYTES,
        maxBytes: LIMITS.MAX_IMAGE_BYTES,
    });

    // The size a picture is drawn at: its own, or scaled down to `maxSide` on its
    // longest side.
    function scaledSize(width, height, maxSide) {
        const scale = Math.min(1, maxSide / Math.max(width, height));
        return {
            width: Math.max(1, Math.round(width * scale)),
            height: Math.max(1, Math.round(height * scale)),
        };
    }

    // `source` (with its width and height) as `profile` sends it: PNG, or JPEG when
    // the PNG is larger than the profile allows one; null when even the JPEG is too
    // large. `canvas.render(source, size)` draws, `canvas.encode(drawn, type, quality)`
    // gives the bytes.
    async function encodeImage(source, profile, canvas) {
        const size = scaledSize(source.width, source.height, profile.maxSide);
        const drawn = canvas.render(source, size);
        let mimeType = 'image/png';
        let bytes = await canvas.encode(drawn, mimeType);
        if (bytes.length > profile.pngBytes) {
            mimeType = 'image/jpeg';
            bytes = await canvas.encode(drawn, mimeType, JPEG_QUALITY);
        }
        if (bytes.length > profile.maxBytes) return null;
        return { mimeType, bytes, width: size.width, height: size.height };
    }

    function base64Of(bytes) {
        let binary = '';
        for (let at = 0; at < bytes.length; at += 0x8000) {
            binary += String.fromCharCode.apply(null, bytes.subarray(at, at + 0x8000));
        }
        return btoa(binary);
    }

    function cutParts(bytes, partBytes = LIMITS.PART_BYTES) {
        const count = Math.max(1, Math.ceil(bytes.length / partBytes));
        const parts = [];
        for (let seq = 0; seq < count; seq++) {
            const slice = bytes.subarray(seq * partBytes, (seq + 1) * partBytes);
            parts.push({ seq, last: seq === count - 1, bytes: slice });
        }
        return parts;
    }

    // A round trip through a MessageChannel lets the page's own tasks (the time
    // stamps of the audio chunks) run between two parts; a timer would not do, since
    // a hidden tab delays timers to about a second.
    function yieldToPage() {
        return new Promise(
            resolve => {
                const channel = new MessageChannel();
                channel.port1.onmessage = () => {
                    channel.port1.close();
                    resolve();
                };
                channel.port2.postMessage(0);
            }
        );
    }

    // Sends `bytes` as the parts of image `index` of request `requestId`, each a
    // frame `{type, request_id, index, seq, last, data}`; stops at the first part it
    // cannot send: the socket closed, or the frame would pass the bridge's limit.
    async function sendParts({ type, requestId, index, bytes, send, isOpen, pause = yieldToPage, partBytes = LIMITS.PART_BYTES }) {
        const parts = cutParts(bytes, partBytes);
        for (const part of parts) {
            const frame = JSON.stringify({
                type, request_id: requestId, index, seq: part.seq, last: part.last, data: base64Of(part.bytes),
            });
            if (!isOpen() || frame.length > LIMITS.MAX_FRAME_BYTES) return { sent: false, parts: part.seq };
            send(frame);
            await pause();
        }
        return { sent: true, parts: parts.length };
    }

    const api = { LIMITS, JPEG_QUALITY, SNAPSHOT, scaledSize, encodeImage, base64Of, cutParts, yieldToPage, sendParts };
    if (typeof module === 'object' && module.exports) {
        module.exports = api;
    } else {
        root.ImageParts = api;
    }
})(globalThis);
