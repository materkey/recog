/* global ImageParts, appendCopilotMessage, copilotEl */
// Pictures pasted into the Copilot chat of the web panel
// (docs/plans/2026-12-04-screen-share-snapshot.md, B3): attached on a paste into
// the question field, shown in a strip above it, sent in parts ahead of the
// question. The rules (which pasted items count, size, format, limits, parts) are
// the shared image-parts.js; the dialog and its requests are app.js's.
(root => {
    'use strict';

    const PART_TYPE = 'copilot_chat_image_part';
    // How long a question with images waits for its echo, which says the bridge
    // took the images (an old bridge drops them silently).
    const ECHO_TIMEOUT_MS = 15000;

    const UPDATE = 'Выполните `cargo setup` и вне звонка `recog service restart`.';
    const STALE_SERVICES = `Картинки не отправлены: служба Recog старше страницы. ${UPDATE}`;
    const NOT_RELAYED = `Картинки не дошли до Copilot: мост Recog их не принял. ${UPDATE}`;
    const LOST = 'Картинки не отправлены: соединение с Recog прервано.';
    const PREPARING = ImageParts.PASTE_ERRORS.preparing;

    const state = {
        webSupportsImages: false,
        attachments: [],
        // The live stream's init said its services relay pasted images.
        allowed: false,
    };

    const pageDeps = {
        decode: file => createImageBitmap(file),
        canvas: {
            render(source, size) {
                const canvas = new OffscreenCanvas(size.width, size.height);
                canvas.getContext('2d').drawImage(source, 0, 0, size.width, size.height);
                return canvas;
            },
            async encode(canvas, type, quality) {
                const blob = await canvas.convertToBlob({ type, quality });
                return new Uint8Array(await blob.arrayBuffer());
            },
        },
    };

    function onInit(allowed) {
        state.webSupportsImages = typeof allowed === 'boolean';
        setAllowed(allowed);
    }

    function setAllowed(allowed) {
        state.allowed = state.webSupportsImages && allowed === true;
    }

    // On the field itself: it moves with the panel into the floating window.
    async function onPaste(event) {
        const files = ImageParts.pastedImageFiles(event.clipboardData);
        if (files.length === 0) return;
        event.preventDefault();
        if (!state.allowed) {
            appendCopilotMessage({ kind: 'error', text: STALE_SERVICES });
            return;
        }
        const error = await ImageParts.attachPasted(state.attachments, files, pageDeps);
        if (error) appendCopilotMessage({ kind: 'error', text: error });
        renderStrip();
    }

    function previewCanvas(preview) {
        const canvas = document.createElement('canvas');
        // A picture still being prepared has no preview yet: an empty square.
        canvas.width = canvas.height = ImageParts.PREVIEW_SIDE;
        if (!preview) return canvas;
        canvas.width = preview.width;
        canvas.height = preview.height;
        try {
            canvas.getContext('2d')?.drawImage(preview, 0, 0);
        } catch (error) {
            console.error('[copilot] preview not drawn', error);
        }
        return canvas;
    }

    function renderStrip() {
        const strip = copilotEl('copilot-attachments');
        if (!strip) return;
        strip.replaceChildren(...state.attachments.map(chip));
    }

    function chip(image) {
        const item = document.createElement('div');
        item.className = 'copilot-attachment';
        const remove = document.createElement('button');
        remove.type = 'button';
        remove.className = 'copilot-attachment-remove';
        remove.title = 'Убрать картинку';
        remove.textContent = '×';
        remove.addEventListener(
            'click',
            () => removeAttachment(image)
        );
        item.append(previewCanvas(image.preview), remove);
        return item;
    }

    function removeAttachment(image) {
        const at = state.attachments.indexOf(image);
        if (at >= 0) state.attachments.splice(at, 1);
        renderStrip();
    }

    // The attachments of the question being sent; the strip empties.
    function take() {
        const images = state.attachments.splice(0);
        renderStrip();
        return images;
    }

    // The previews of a question's images, or how many there were when they are
    // not at hand (an echo, the history).
    function imagesElement(msg) {
        const images = document.createElement('div');
        images.className = 'copilot-msg-images';
        if (msg.previews?.length) {
            images.append(...msg.previews.map(previewCanvas));
        } else {
            images.textContent = ImageParts.imagesLabel(msg.image_count);
        }
        return images;
    }

    // The parts of each image on `ws`; false at the first that could not go.
    function send(requestId, images, ws) {
        return ImageParts.sendImages({
            type: PART_TYPE,
            requestId,
            images,
            send: frame => ws.send(frame),
            isOpen: () => ws.readyState === WebSocket.OPEN,
        });
    }

    root.CopilotImages = {
        ECHO_TIMEOUT_MS, STALE_SERVICES, NOT_RELAYED, LOST, PREPARING,
        onInit, setAllowed,
        allowed: () => state.allowed,
        count: () => state.attachments.length,
        preparing: () => ImageParts.preparing(state.attachments),
        onPaste, take, imagesElement, send,
    };
})(globalThis);
