# Stale extension load hint Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Tell the user, in Recog's panel on a call page, when Chrome still runs an older load of the extension than the files on disk, and how to fix it.

**Architecture:** The webpack build computes a build stamp from the manifest template and the source `content.js`. It writes the stamp into the page bundle (`DefinePlugin`) and, when it copies `content.js` to `dist/`, replaces a placeholder literal there with the same stamp. Chrome keeps the `content.js` it loaded until the extension is reloaded, but reads `injected.js` from disk at every page load. `content.js` hands its own stamp to the page; a new page module compares the two and, when they differ, adds one notice line to whichever Recog panel is on the page. The manifest and the release installer (`configure_extension`) do not change.

**Tech Stack:** plain JavaScript (ES modules, webpack 5, jest + jsdom), Node `crypto`.

**Spec:** `docs/plans/2026-12-06-extension-stale-hint-design.md`

## Global Constraints

- Stamp: `"<template version> build <first 12 hex of sha256(manifest template text + "\0" + source content.js text)>"`, e.g. `1.4.3 build 0f3a9c1b2d4e`. Installation hosts are not part of it. One build writes it into `dist/injected.js` (`__RECOG_EXTENSION_BUILD__`) and `dist/content.js`, where it replaces the literal `'@RECOG_EXTENSION_BUILD@'`; the build fails unless that literal occurs exactly once.
- The check runs only when the page bundle was loaded by a `<script>` whose `src` starts with `chrome-extension://`; a bundle without a stamp (`__RECOG_EXTENSION_BUILD__` undefined or empty) never reports stale. A `data-recog-build` that is absent (a `content.js` from before this change) counts as stale.
- Notice copy, verbatim: `Chrome работает со старой загрузкой расширения «${name}». Откройте chrome://extensions и нажмите ↻ у этого расширения, а эту вкладку обновите после звонка.` where `name` is the manifest template's `name` (`Jitsi Speaker Detector`).
- Do not edit `browser-extension/src/ui.js` or `ui-vas3k.js`: the notice is a separate module with its own `<style>` element. Build DOM with `createElement`/`textContent` only (Google Meet enforces Trusted Types).
- JavaScript style: a callback starts on its own line; tests named given–when–then; every function cyclomatic complexity ≤ 10 and CRAP ≤ 10 (`docs/quality.md`). New `DefinePlugin` constants are declared as ESLint globals (`scripts/quality-eslint.config.mjs`) and read behind a `typeof` guard.
- Public repository: example hosts only in tests; no private tool or machine names in code, docs or commit messages.

## Review Focus

- KTalk Desktop: the loader's own injection evaluates the bundle without a `<script>` element (`document.currentScript` is null), so no check; the desktop's native content script loads a snapshot of one `dist`, so its two stamps are equal. Tests in Task 2 (`scriptSrc` empty; equal stamps).
- KTalk redraws the chat and Recog's panel is rebuilt: the notice comes back at once, never twice. Tests in Task 2.
- A developer rebuilds with `content.js` and the manifest unchanged: the stamp is the same, no notice after `npm run build` alone. Test in Task 1.
- A reload that re-reads scripts but not the manifest clears the notice even if only the manifest changed. Chrome's own Reload reloads both, so users are covered.
- The Copilot view: the notice sits outside both views, so both show it. A collapsed floating panel clips everything below its header (`overflow: hidden`, `max-height: 44px`), so there the notice appears when the panel is expanded; the console warning is logged regardless.

---

### Task 1: Build stamp in the page bundle and the emitted content script

**Files:**
- Create: `browser-extension/scripts/extension-build.js`
- Create: `browser-extension/src/extension-build.test.js`
- Modify: `browser-extension/webpack.config.js`
- Modify: `browser-extension/content.js` (beside the `recogPlatform` lines)
- Modify: `browser-extension/src/content.test.js`
- Modify: `scripts/quality-eslint.config.mjs` (globals)

**Interfaces:**
- Produces: `extensionBuild(manifestText: string, contentScriptText: string): string` (stamp format above); `stampContentScript(text: string, stamp: string): string`, which replaces the one placeholder and throws on zero or several; `DefinePlugin` constants `__RECOG_EXTENSION_BUILD__` (the stamp) and `__RECOG_EXTENSION_NAME__` (template `name`); the `<script>` that loads `injected.js` carries `data-recog-build` = `content.js`'s `EXTENSION_BUILD` literal.

- [ ] **Step 1: Write the failing tests**
  - `extension-build.test.js` (reads the real `manifest.json` and `content.js` text):
    - `the same manifest and content script - building twice - gives the same stamp`
    - `the shipped manifest - building - gives its version and twelve hex digits` → `toMatch(/^\d+\.\d+\.\d+ build [0-9a-f]{12}$/)` and starts with the template's `version`
    - `content script text changed - building - gives another stamp`
    - `manifest text changed - building - gives another stamp`
    - `the shipped content script - stamping - the stamp replaces its placeholder` → result contains the stamp, not `@RECOG_EXTENSION_BUILD@`
    - `content script without the placeholder - stamping - throws`; `content script with the placeholder twice - stamping - throws`
  - `content.test.js`: `source content script - injecting the page script - hands it its build literal` → `expect(injected.dataset.recogBuild).toBe('@RECOG_EXTENSION_BUILD@')`.
- [ ] **Step 2: Run** `npm test --prefix browser-extension -- extension-build content` → the new tests fail.
- [ ] **Step 3: Implement** both functions with `node:crypto` `createHash('sha256')`. In `webpack.config.js` compute the stamp once from the template text and the source `content.js`, emit `content.js` through `stampContentScript` instead of the plain copy, and add both constants to the existing `DefinePlugin`. In `content.js` add `const EXTENSION_BUILD = '@RECOG_EXTENSION_BUILD@';` and `script.dataset.recogBuild = EXTENSION_BUILD;`. Add `__RECOG_EXTENSION_BUILD__: 'readonly'` and `__RECOG_EXTENSION_NAME__: 'readonly'` beside the existing `DefinePlugin` globals in `scripts/quality-eslint.config.mjs`.
- [ ] **Step 4: Run** the two test files → pass; `npm run build --prefix browser-extension`, then `dist/content.js` and `dist/injected.js` contain the same stamp and `dist/content.js` no longer contains the placeholder.
- [ ] **Step 5: Commit** `Stamp the extension build in its page script and its content script`.

### Task 2: Compare the loaded stamp with the files' stamp and show the notice

**Files:**
- Create: `browser-extension/src/stale_extension.js`
- Create: `browser-extension/src/stale_extension.test.js`
- Modify: `browser-extension/src/init.js` (import; call at the end of `recoverKtalkUi()` and inside the 2 s `setInterval` of `init()` after the panel recovery branch)
- Modify: `CHANGELOG.md` (under `## 2026-12-06` → `### Changed`, last bullet), in this task's commit

**Interfaces:**
- Consumes: `__RECOG_EXTENSION_BUILD__`, `__RECOG_EXTENSION_NAME__`, `data-recog-build` (Task 1).
- Produces:
  - `isStaleLoad({ scriptSrc: string, loadedBuild: string | undefined, filesBuild: string }): boolean`
  - `staleExtensionText(name: string): string` (copy above)
  - `showStaleExtensionNotice(stale: boolean = STALE_LOAD): void` where `STALE_LOAD` is computed once at module evaluation from `document.currentScript` (`src`, `dataset.recogBuild`) and the constant, like `installedPlatform` in `platforms/index.js`. Both constants are read as `typeof __RECOG_EXTENSION_BUILD__ === 'undefined' ? '' : __RECOG_EXTENSION_BUILD__` (likewise the name). Logs one `console.warn('[Recog] Chrome runs an older load of the extension …')` the first time it is stale.
  - Notice element: `div.recog-stale-extension` (role `status`); KTalk: inside `.ktalk-ai-panel`, right before `.ktalk-ai-panel-body`; floating panel: inside `.jitsi-transcript-panel`, right after `.jitsi-transcript-header`. Styles in `<style id="recog-stale-extension-styles">`: 12px/16px text, `rgba(255,255,255,0.85)`, background `rgba(244,163,81,0.08)`, left border `2px solid rgb(244,163,81)`, border-radius `8px` (the `.copilot-msg-proactive` warning style in `ui.js`), padding `8px 12px`, margin `8px 16px 0` in KTalk, `8px 12px 0` floating, `user-select: text`, `flex: 0 0 auto`.

- [ ] **Step 1: Write the failing tests** in `stale_extension.test.js`:
  - `isStaleLoad`: `stamps equal - checking - not stale`; `stamps differ - checking - stale`; `no stamp passed (older content script) - checking - stale`; `page script not loaded by the extension (desktop) - checking - not stale`; `bundle without a stamp - checking - not stale`.
  - `staleExtensionText('Jitsi Speaker Detector')` equals the copy verbatim.
  - DOM (fixtures: the floating panel from the exported `createFloatingPanel()`; KTalk hand-built `div.ktalk-ai-panel > div.ktalk-ai-subnav + div.ktalk-ai-panel-body`, since `ensureAiPanelBody` is not exported; no edits to the builders):
    - `KTalk panel and a stale load - showing the notice - it sits between the switches and the panel body`
    - `notice already shown - showing it again - still one notice`
    - `KTalk rebuilt the panel - showing the notice - it is back`
    - `floating panel and a stale load - showing the notice - it follows the header`
    - `current load - showing the notice - nothing is added`
    - `no panel on the page - showing the notice - nothing is added and nothing throws`
  - Module wiring (stub `document.currentScript` with `src: 'chrome-extension://id/injected.js'` and a `dataset.recogBuild`, set `globalThis.__RECOG_EXTENSION_BUILD__`, import the module inside `jest.isolateModulesAsync`, call `showStaleExtensionNotice()` without an argument): `loading script with the same stamp - showing the notice - nothing is added`; `loading script with another stamp - showing the notice - the notice is added`.
- [ ] **Step 2: Run** `npm test --prefix browser-extension -- stale_extension` → fail (module missing).
- [ ] **Step 3: Implement** the module; one small function per panel kind plus one that ensures the style element. Call `showStaleExtensionNotice()` at the end of `recoverKtalkUi()` (the MutationObserver and the interval both reach it) and in `init()`'s interval after the floating panel branch.
- [ ] **Step 4: Write the changelog entry:** what the panel now says and when; that the first update to this version shows it until the extension is reloaded, because its content script changed; after `git pull`: `cargo setup`, then Reload in `chrome://extensions` and reload open call tabs; release installations: Reload in `chrome://extensions` once after updating.
- [ ] **Step 5: Run** the whole suite `npm test --prefix browser-extension` → all pass (init tests import `init.js`, the module must evaluate under jest with the constants undefined).
- [ ] **Step 6: Commit** `Say in Recog's panel when Chrome runs an older load of the extension`.

### After landing

- Live check in a KTalk test room. Build the extension from the main checkout without reloading it in Chrome, open a room and open Recog: the notice is there, because the loaded `content.js` predates the stamp. Reload the extension and the room tab: no notice. Leave the room and close the tab.
