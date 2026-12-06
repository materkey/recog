import { readFileSync } from 'node:fs';

import { extensionBuild, stampContentScript } from '../scripts/extension-build.js';

const manifestText = readFileSync(new URL('../manifest.json', import.meta.url), 'utf8');
const contentText = readFileSync(new URL('../content.js', import.meta.url), 'utf8');

describe('extension build stamp', () => {
  test('the same manifest and content script - building twice - gives the same stamp', () => {
    expect(extensionBuild(manifestText, contentText)).toBe(extensionBuild(manifestText, contentText));
  });

  test('the shipped manifest - building - gives its version and twelve hex digits', () => {
    const stamp = extensionBuild(manifestText, contentText);

    expect(stamp).toMatch(/^\d+\.\d+\.\d+ build [0-9a-f]{12}$/);
    expect(stamp.startsWith(`${JSON.parse(manifestText).version} build `)).toBe(true);
  });

  test('content script text changed - building - gives another stamp', () => {
    expect(extensionBuild(manifestText, contentText + '\n')).not.toBe(extensionBuild(manifestText, contentText));
  });

  test('manifest text changed - building - gives another stamp', () => {
    expect(extensionBuild(manifestText + '\n', contentText)).not.toBe(extensionBuild(manifestText, contentText));
  });
});

describe('content script stamping', () => {
  test('the shipped content script - stamping - the stamp replaces its placeholder', () => {
    const stamped = stampContentScript(contentText, '1.4.3 build 0123456789ab');

    expect(stamped).toContain("'1.4.3 build 0123456789ab'");
    expect(stamped).not.toContain('@RECOG_EXTENSION_BUILD@');
  });

  test('content script without the placeholder - stamping - throws', () => {
    expect(() => stampContentScript('const x = 1;\n', '1.4.3 build 0123456789ab')).toThrow(/placeholder/);
  });

  test('content script with the placeholder twice - stamping - throws', () => {
    const twice = "const a = '@RECOG_EXTENSION_BUILD@';\nconst b = '@RECOG_EXTENSION_BUILD@';\n";

    expect(() => stampContentScript(twice, '1.4.3 build 0123456789ab')).toThrow(/placeholder/);
  });
});
