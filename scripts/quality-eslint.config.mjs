// ESLint configuration of the quality gate (docs/quality.md). The tools are
// pinned in deploy/node and resolved from there, so this file stays beside the
// other quality configurations instead of next to an installation.
import { createRequire } from 'node:module';

const require = createRequire(new URL('../deploy/node/package.json', import.meta.url));
const js = require('@eslint/js');
const globals = require('globals');

// `_` names a deliberately ignored binding, and a caught error may go unused.
const unused = {
  args: 'after-used',
  caughtErrors: 'none',
  argsIgnorePattern: '^_',
  varsIgnorePattern: '^_',
  destructuredArrayIgnorePattern: '^_',
};

// Rules beyond eslint:recommended that catch mistakes rather than enforce a
// taste. `==` stays allowed against null, which also matches undefined.
const strict = {
  'array-callback-return': 'error',
  curly: ['error', 'multi-line'],
  'default-case-last': 'error',
  eqeqeq: ['error', 'always', { null: 'ignore' }],
  'no-constructor-return': 'error',
  'no-else-return': 'error',
  'no-lonely-if': 'error',
  'no-self-compare': 'error',
  'no-sequences': 'error',
  'no-shadow': 'error',
  'no-throw-literal': 'error',
  'no-unmodified-loop-condition': 'error',
  'no-unreachable-loop': 'error',
  'no-useless-concat': 'error',
  'no-useless-return': 'error',
  'prefer-const': 'error',
  radix: 'error',
};

export default [
  {
    ignores: ['**/node_modules/**', 'browser-extension/dist/**', 'browser-extension/injected.js'],
  },
  {
    files: ['**/*.js', '**/*.cjs', '**/*.mjs'],
    ...js.configs.recommended,
    rules: { ...js.configs.recommended.rules, ...strict, 'no-unused-vars': ['error', unused] },
  },
  {
    // Bundled by webpack into the conference page, the extension's own pages
    // and the audio worklet.
    files: ['browser-extension/src/**/*.js'],
    languageOptions: {
      sourceType: 'module',
      globals: {
        ...globals.browser,
        ...globals.webextensions,
        // webpack.DefinePlugin constants.
        __RECOG_CONFERENCE_HOSTS__: 'readonly',
        __RECOG_RUNTIME_VERSION__: 'readonly',
        __RECOG_EXTENSION_BUILD__: 'readonly',
        __RECOG_EXTENSION_NAME__: 'readonly',
      },
    },
  },
  {
    // Google Meet enforces Trusted Types: a plain string assigned as HTML
    // throws there, while jsdom in the tests accepts it.
    files: ['browser-extension/src/**/*.js'],
    ignores: ['browser-extension/src/**/*.test.js'],
    rules: {
      'no-restricted-syntax': ['error',
        {
          selector: "AssignmentExpression[left.property.name=/^(innerHTML|outerHTML)$/]:not([right.callee.name='toTrustedHtml'])",
          message: 'Wrap HTML in toTrustedHtml() from utils.js: Google Meet enforces Trusted Types.',
        },
        {
          selector: "CallExpression[callee.property.name='insertAdjacentHTML']:not([arguments.1.callee.name='toTrustedHtml'])",
          message: 'Wrap HTML in toTrustedHtml() from utils.js: Google Meet enforces Trusted Types.',
        },
      ],
    },
  },
  {
    files: ['browser-extension/src/audio-worklet/**/*.js'],
    languageOptions: { globals: globals.audioWorklet },
  },
  {
    files: ['browser-extension/src/**/*.test.js', 'browser-extension/src/test-setup.js'],
    languageOptions: { globals: { ...globals.jest, ...globals.node } },
  },
  {
    files: ['browser-extension/content.js', 'browser-extension/popup.js'],
    languageOptions: {
      sourceType: 'script',
      globals: { ...globals.browser, ...globals.webextensions },
    },
  },
  {
    files: ['browser-extension/*.config.js', 'browser-extension/scripts/**/*.js'],
    languageOptions: { sourceType: 'module', globals: globals.node },
  },
  {
    // Classic scripts of the web UI, loaded in order by index.html: their
    // top-level functions are globals called from markup and later scripts.
    files: ['crates/recog-web/static/**/*.js', 'deploy/landing/**/*.js', 'tests/e2e/**/*.js'],
    languageOptions: {
      sourceType: 'script',
      globals: globals.browser,
    },
    rules: { 'no-unused-vars': ['error', { ...unused, vars: 'local' }] },
  },
  {
    files: ['crates/recog-web/static/app.js'],
    languageOptions: { globals: { DatePicker: 'readonly' } },
  },
  {
    // Evaluated inside the KTalk desktop application's main process, which
    // calls its top-level function.
    files: ['crates/recog-desktop/bootstrap.js'],
    languageOptions: { sourceType: 'script', globals: globals.node },
    rules: { 'no-unused-vars': ['error', { ...unused, vars: 'local' }] },
  },
  {
    files: ['scripts/**/*.mjs'],
    languageOptions: { globals: globals.node },
  },
  {
    files: ['**/*.cjs'],
    languageOptions: { sourceType: 'commonjs', globals: globals.node },
  },
  {
    // A committed `.only` silently skips the rest of its file.
    files: ['**/*.test.js', '**/*.test.cjs', 'tests/**/*.js', 'browser-extension/src/test-setup.js'],
    rules: {
      'no-restricted-properties': ['error',
        ...['describe', 'it', 'test'].map((object) => ({
          object,
          property: 'only',
          message: 'Remove .only before committing: it skips the other tests.',
        })),
      ],
    },
  },
];
