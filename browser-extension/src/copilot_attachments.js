// Pictures pasted into the Copilot chat input of the extension panel
// (docs/plans/2026-12-04-screen-share-snapshot.md, B3). The rules (which pasted
// items count, size, format, limits, parts) are the shared `image-parts.js`; this
// file holds the page's canvas and the panel's own messages.

import ImageParts from '../../crates/recog-web/static/image-parts.js';

export const PART_TYPE = 'copilot_chat_image_part';

export const STALE_SERVICES =
  'Картинки не отправлены: служба Recog старше расширения. Выполните `cargo setup` и вне звонка ' +
  '`recog service restart`.';
export const LOST = 'Картинки не отправлены: соединение с Recog прервано.';

export const PREPARING = ImageParts.PASTE_ERRORS.preparing;

export const { pastedImageFiles, imagesLabel, preparing } = ImageParts;

const pageDeps = {
  decode: (file) => createImageBitmap(file),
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

// Adds the pasted `files` to `list`; the message for the first one refused, else null.
export function addImages(list, files) {
  return ImageParts.attachPasted(list, files, pageDeps);
}

// Sends the parts of each image of request `requestId`; false at the first that could not go.
export function sendImages(requestId, images, { send, isOpen }) {
  return ImageParts.sendImages({ type: PART_TYPE, requestId, images, send, isOpen });
}

// A `<canvas>` showing `preview` at its size.
export function previewCanvas(preview) {
  const canvas = document.createElement('canvas');
  // A picture still being prepared has no preview yet: an empty square.
  canvas.width = canvas.height = ImageParts.PREVIEW_SIDE;
  if (!preview) return canvas;
  canvas.width = preview.width;
  canvas.height = preview.height;
  try {
    canvas.getContext('2d')?.drawImage(preview, 0, 0);
  } catch (err) {
    console.log('[KTalk Copilot] preview not drawn', err);
  }
  return canvas;
}
