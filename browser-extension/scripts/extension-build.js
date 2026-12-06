import { createHash } from 'node:crypto';

// content.js carries this literal; the build replaces it with the stamp. Chrome
// keeps the content.js it loaded until the extension is reloaded, while the page
// script is read from disk at every page load, so the two stamps differ exactly
// when Chrome runs an older load of the extension.
const PLACEHOLDER = "'@RECOG_EXTENSION_BUILD@'";

// What Chrome reads once at load: the manifest and the content script.
// The installation's hosts are not part of it.
export function extensionBuild(manifestText, contentScriptText) {
  const digest = createHash('sha256').update(manifestText).update('\0').update(contentScriptText).digest('hex');
  return `${JSON.parse(manifestText).version} build ${digest.slice(0, 12)}`;
}

export function stampContentScript(text, stamp) {
  const parts = text.split(PLACEHOLDER);
  if (parts.length !== 2) {
    throw new Error(`content.js must hold the build placeholder ${PLACEHOLDER} exactly once, found ${parts.length - 1}`);
  }
  return parts.join(`'${stamp}'`);
}
