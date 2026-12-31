#!/usr/bin/env node
// Packs the browser extension for the Chrome Web Store:
//
//   node scripts/chrome-store/zip.mjs [out.zip]
//
// The same files the daemon carries, except for the manifest's `key`: the store refuses an
// upload that has one, and gives the extension an id of its own. That id has to be in
// EXTENSIONS in crates/hindsight-daemon/src/site.rs, or the daemon won't answer.

import { manifest, pack } from '../extension/pack.mjs';

const { key: _key, ...forStore } = manifest();
pack(forStore, 'chrome-store', process.argv[2]);
