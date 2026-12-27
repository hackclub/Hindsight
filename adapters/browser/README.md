# Hindsight for your browser

Counts the time you spend testing your own site on `localhost` as Testing in
[Hindsight](../../README.md). For Chrome, Edge, Brave and other Chromium browsers.

## Install

Setup in the desktop app walks you through it, and so does **Add to browser** in Settings >
Setup. The daemon carries these files and writes them to `browser-extension` in its data
folder (see [browser.rs](../../crates/hindsight-daemon/src/browser.rs)), and you load that
folder in the browser.

To load your own copy instead:

1. Open `chrome://extensions` and turn on **Developer mode**.
2. Press **Load unpacked** and pick this folder.
3. Open your site on `localhost` and click the extension. It names the project the time goes to.

## What it can see

Only the addresses of pages on `localhost`, `*.localhost` and `127.0.0.1`: the browser
gives it no others (`host_permissions` in [manifest.json](manifest.json)). It reads no page
and asks for no history. While such a page is in front it tells the daemon the port and the
path, without the query, at `POST http://127.0.0.1:5292/v1/site`. The daemon keeps a keyed
hash of that and works out the time from the input the system saw.

[The docs](../../docs/content/counting/testing.mdx) say how much testing counts.

## Working on it

`npm test` runs the tests, with no packages to install.

A new file goes in `FILES` in `browser.rs` too; a test there fails until it does. Raise the
`version` in the manifest with every change, so browsers that already have the extension
notice it.

The `key` in the manifest keeps the extension's id the same on every computer, and the daemon
answers only that id. A copy from the Chrome Web Store gets another one, which has to be
added to `EXTENSIONS` in [site.rs](../../crates/hindsight-daemon/src/site.rs). The store's package, pictures
and texts come from [scripts/chrome-store](../../scripts/chrome-store/LISTING.md).
