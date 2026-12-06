import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import webpack from 'webpack';
import { createManifest, loadConferenceHosts } from './scripts/conference-hosts.js';
import { extensionBuild, stampContentScript } from './scripts/extension-build.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const packageVersion = JSON.parse(fs.readFileSync(path.join(__dirname, 'package.json'), 'utf8')).version;
const hosts = loadConferenceHosts();
const manifestText = fs.readFileSync(path.join(__dirname, 'manifest.json'), 'utf8');
const manifest = createManifest(JSON.parse(manifestText), hosts);
const contentScript = fs.readFileSync(path.join(__dirname, 'content.js'), 'utf8');
const build = extensionBuild(manifestText, contentScript);
const assets = ['popup.html', 'popup.js', 'src/audio-worklet/downsampler.js',
  'icons/icon16.png', 'icons/icon48.png', 'icons/icon128.png'];

export default {
  mode: 'development',
  context: __dirname,
  entry: './src/index.js',
  output: {
    path: path.join(__dirname, 'dist'),
    filename: 'injected.js'
  },
  module: {
    rules: [
      // The web UI's classic scripts the extension imports (image-parts.js) export
      // through module.exports. Webpack would otherwise take this package's
      // "type": "module" for them too and find no exports.
      { test: /[\\/]crates[\\/]recog-web[\\/]static[\\/][^\\/]+\.js$/, type: 'javascript/auto' },
    ],
  },
  plugins: [
    new webpack.DefinePlugin({
      __RECOG_CONFERENCE_HOSTS__: JSON.stringify(hosts),
      __RECOG_RUNTIME_VERSION__: JSON.stringify(packageVersion),
      __RECOG_EXTENSION_BUILD__: JSON.stringify(build),
      __RECOG_EXTENSION_NAME__: JSON.stringify(manifest.name),
    }),
    {
      apply(compiler) {
        compiler.hooks.thisCompilation.tap('ExtensionAssets', compilation => {
          compilation.hooks.processAssets.tap({
            name: 'ExtensionAssets',
            stage: webpack.Compilation.PROCESS_ASSETS_STAGE_ADDITIONAL,
          }, () => {
            compilation.emitAsset('manifest.json', new webpack.sources.RawSource(JSON.stringify(manifest, null, 2) + '\n'));
            compilation.emitAsset('content.js', new webpack.sources.RawSource(stampContentScript(contentScript, build)));
            for (const asset of assets) {
              compilation.emitAsset(asset, new webpack.sources.RawSource(fs.readFileSync(path.join(__dirname, asset))));
            }
          });
        });
      },
    },
  ],
  devtool: false
};
