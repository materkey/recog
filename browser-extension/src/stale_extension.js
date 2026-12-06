/**
 * Says in Recog's panel when Chrome runs an older load of the extension than
 * the files on disk.
 *
 * Chrome reads the manifest and content.js once, when it loads the extension,
 * and keeps them until Reload in chrome://extensions; this page script it reads
 * from disk at every page load. The build writes one stamp into both scripts
 * (scripts/extension-build.js), and content.js hands its own to the page on the
 * <script> element that loads this bundle. A content.js older than the stamp
 * hands nothing.
 */

const loadingScript = typeof document === 'undefined' ? null : document.currentScript;
const filesBuild = typeof __RECOG_EXTENSION_BUILD__ === 'undefined' ? '' : __RECOG_EXTENSION_BUILD__;
const extensionName = typeof __RECOG_EXTENSION_NAME__ === 'undefined' ? '' : __RECOG_EXTENSION_NAME__;

const NOTICE_CLASS = 'recog-stale-extension';
const STYLE_ID = 'recog-stale-extension-styles';

// Where the notice goes in each panel: under KTalk's Transcript/Copilot switch,
// under the floating panel's header. Both stay outside the views, so the
// Transcript and the Copilot view show it alike.
const PLACES = [
  {
    anchor: '.ktalk-ai-panel > .ktalk-ai-panel-body',
    insert: (anchor, notice) => anchor.before(notice),
  },
  {
    anchor: '.jitsi-transcript-panel > .jitsi-transcript-header',
    insert: (anchor, notice) => anchor.after(notice),
  },
];

/**
 * A page script loaded by something other than the extension's content.js
 * (the KTalk Desktop loader evaluates it without a <script>) or built without
 * a stamp has nothing to compare.
 */
export function isStaleLoad({ scriptSrc, loadedBuild, filesBuild: build }) {
  if (!build || !scriptSrc.startsWith('chrome-extension://')) return false;
  return loadedBuild !== build;
}

export function staleExtensionText(name) {
  return `Chrome работает со старой загрузкой расширения «${name}». `
    + 'Откройте chrome://extensions и нажмите ↻ у этого расширения, а эту вкладку обновите после звонка.';
}

const STALE_LOAD = isStaleLoad({
  scriptSrc: loadingScript?.src ?? '',
  loadedBuild: loadingScript?.dataset.recogBuild,
  filesBuild,
});

let warned = false;

/** Adds the notice to the Recog panel on the page, once; KTalk may rebuild the panel, so it is called again after each rebuild. */
export function showStaleExtensionNotice(stale = STALE_LOAD) {
  if (!stale) return;
  if (!warned) {
    console.warn('[Recog] Chrome runs an older load of the extension than its files: reload it in chrome://extensions');
    warned = true;
  }
  for (const place of PLACES) {
    placeNotice(place);
  }
}

function placeNotice({ anchor: selector, insert }) {
  const anchor = document.querySelector(selector);
  if (!anchor || anchor.parentElement.querySelector(`:scope > .${NOTICE_CLASS}`)) return;
  ensureStyles();
  insert(anchor, createNotice());
}

function createNotice() {
  const notice = document.createElement('div');
  notice.className = NOTICE_CLASS;
  notice.setAttribute('role', 'status');
  notice.textContent = staleExtensionText(extensionName);
  return notice;
}

// The warning colours of Recog's KTalk panel (.copilot-msg-proactive in ui.js).
function ensureStyles() {
  if (document.getElementById(STYLE_ID)) return;
  const style = document.createElement('style');
  style.id = STYLE_ID;
  style.textContent = `
    .${NOTICE_CLASS} {
      flex: 0 0 auto;
      padding: 8px 12px;
      border-left: 2px solid rgb(244, 163, 81);
      border-radius: 8px;
      background: rgba(244, 163, 81, 0.08);
      color: rgba(255, 255, 255, 0.85);
      font-size: 12px;
      line-height: 16px;
      user-select: text;
    }
    .ktalk-ai-panel > .${NOTICE_CLASS} { margin: 8px 16px 0; }
    .jitsi-transcript-panel > .${NOTICE_CLASS} { margin: 8px 12px 0; }
  `;
  (document.head || document.documentElement).append(style);
}
