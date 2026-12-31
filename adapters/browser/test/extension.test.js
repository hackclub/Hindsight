import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { test } from 'node:test';

import { forFirefox } from '../../../scripts/firefox/manifest.mjs';
import { localPage } from '../src/page.js';
import { words } from '../src/words.js';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const manifest = JSON.parse(read('../manifest.json'));

test('only pages on this computer have a name', () => {
  assert.deepEqual(localPage('http://localhost:5173/about?token=1#top'), { port: 5173, path: '/about' });
  assert.deepEqual(localPage('http://127.0.0.1/'), { port: 80, path: '/' });
  assert.deepEqual(localPage('https://shop.localhost/'), { port: 443, path: '/' });
  for (const other of [
    'https://example.com/',
    'http://localhost.example.com:5173/',
    'http://notlocalhost:3000/',
    'file:///C:/index.html',
    'chrome://extensions',
    '',
  ]) {
    assert.equal(localPage(other), null, other);
  }
});

test('the extension may see pages on this computer and nothing else', () => {
  assert.deepEqual(manifest.permissions, ['alarms']);
  for (const pattern of manifest.host_permissions) {
    assert.ok(localPage(pattern.replace('*.', 'a.').replace('/*', '/')), pattern);
  }
  assert.equal(manifest.content_scripts, undefined);
});

test("Firefox gets the same extension, in its own manifest's terms", () => {
  const firefox = forFirefox(manifest);
  for (const same of ['version', 'permissions', 'host_permissions', 'action', 'icons']) {
    assert.deepEqual(firefox[same], manifest[same], same);
  }
  assert.deepEqual(firefox.background, { scripts: ['src/background.js'], type: 'module' });
  for (const chromes of ['key', 'minimum_chrome_version']) assert.equal(firefox[chromes], undefined);
});

test("the daemon knows this extension by the id its key gives it", () => {
  const digest = createHash('sha256').update(Buffer.from(manifest.key, 'base64')).digest('hex');
  const id = [...digest.slice(0, 32)].map((c) => String.fromCharCode(97 + parseInt(c, 16))).join('');
  assert.ok(read('../../../crates/hindsight-daemon/src/site.rs').includes(`"${id}"`), id);
});

test('the popup says whether testing the page counts', () => {
  const page = { port: 5173, path: '/' };
  const counts = { state: 'ok', page, project: 'shop' };
  assert.deepEqual(words(counts), { mood: 'happy', text: 'Testing', project: 'shop' });
  const others = [
    { state: 'off' },
    { state: 'refused' },
    { state: 'ok', page: null, project: null },
    { state: 'ok', page, project: null },
  ];
  for (const status of others) assert.equal(words(status).project, undefined);
  for (const status of [counts, ...others]) {
    const { mood } = words(status);
    assert.ok(existsSync(new URL(`../byte/${mood}.png`, import.meta.url)), mood);
  }
});
