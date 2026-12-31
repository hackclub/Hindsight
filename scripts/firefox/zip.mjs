#!/usr/bin/env node
// Packs the browser extension for addons.mozilla.org, which signs it for Firefox, Zen and the
// others made from Firefox:
//
//   node scripts/firefox/zip.mjs [out.zip]
//
// The same files as Chrome's; only the manifest differs. To try it, open about:debugging, then
// This Firefox > Load Temporary Add-on, and pick the zip. It's gone when the browser closes.

import { manifest, pack } from '../extension/pack.mjs';
import { forFirefox } from './manifest.mjs';

pack(forFirefox(manifest()), 'firefox', process.argv[2]);
