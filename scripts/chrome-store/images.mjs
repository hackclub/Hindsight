#!/usr/bin/env node
// Draws the Chrome Web Store's pictures from images.html:
//
//   node scripts/chrome-store/images.mjs <chrome-headless-shell> [name...]
//
// Byte comes from the landing page's own code and the popup is the extension's own, so the
// pictures follow both.

import { execFile } from 'node:child_process';
import { mkdirSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { dirname, extname, join, normalize } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const SIZES = {
  'screenshot-1': [1280, 800],
  'screenshot-2': [1280, 800],
  'screenshot-3': [1280, 800],
  'promo-small': [440, 280],
  'promo-marquee': [1400, 560],
};
const TYPES = { '.html': 'text/html', '.css': 'text/css', '.js': 'text/javascript', '.png': 'image/png' };

const [browser, ...only] = process.argv.slice(2);
if (!browser) {
  console.error('usage: node scripts/chrome-store/images.mjs <chrome-headless-shell> [name...]');
  process.exit(2);
}
const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '../..');

/** The part of the landing page that turns Byte's drawings into dots. */
function byte() {
  const page = readFileSync(join(root, 'website/index.html'), 'utf8').replaceAll('\r\n', '\n');
  const from = page.indexOf('/* ---- Byte in dots, for the header ---- */');
  const to = page.indexOf('/* ---- the header: Byte and what he counts', from);
  if (from < 0 || to < 0) throw new Error("website/index.html doesn't draw Byte where it used to");
  return `const clamp = (v, a, b) => Math.min(b, Math.max(a, v)); const dpr = () => devicePixelRatio;
${page.slice(from, to).replaceAll('img/byte-', '/website/img/byte-')}
export { BAYER, INKS, SH, SIZES, SW, clamp, dot, drawBins, faceFor, facesRead, newBins, shade };`;
}

const server = createServer((req, res) => {
  const { pathname, searchParams } = new URL(req.url, 'http://localhost');
  try {
    let body;
    if (pathname === '/byte.js') body = byte();
    else {
      body = readFileSync(join(root, normalize(pathname)));
      // The popup asks the extension what's open. Here the picture says.
      if (pathname.endsWith('/popup.html')) {
        const status = searchParams.get('status');
        body = String(body).replace('<head>', `<head><style>:root { color-scheme: dark !important; }</style>
          <script>window.chrome = { runtime: { sendMessage: async () => (${JSON.stringify(JSON.parse(status))}) } };</script>`);
      }
    }
    res.writeHead(200, { 'Content-Type': TYPES[extname(pathname)] ?? 'application/octet-stream' });
    res.end(body);
  } catch (e) {
    res.writeHead(404).end(String(e));
  }
});
await new Promise((done) => server.listen(0, '127.0.0.1', done));

const run = promisify(execFile);
const names = only.length ? only : Object.keys(SIZES);
mkdirSync(join(here, 'images'), { recursive: true });
try {
  await Promise.all(names.map(async (name) => {
    await run(browser, [
      '--headless', '--hide-scrollbars', '--force-prefers-reduced-motion', '--force-device-scale-factor=1', '--virtual-time-budget=6000',
      `--window-size=${SIZES[name].join(',')}`,
      `--screenshot=${join(here, 'images', `${name}.png`)}`,
      `http://127.0.0.1:${server.address().port}/scripts/chrome-store/images.html?${name}`,
    ], { timeout: 45_000 });
    console.log(name);
  }));
} finally {
  server.close();
}
