# Hindsight for your browser

Counts the time you spend testing your own site on `localhost` as Testing in
[Hindsight](../../README.md). For Chrome, Edge, Brave and other Chromium browsers.

## Install

Add it from the
[Chrome Web Store](https://chromewebstore.google.com/detail/hindsight/nkdnjmhfkikhggffefagblfhabglcjpl).
Setup in the desktop app takes you there, and so does **Add to browser** in Settings > Setup.

To load your own copy instead:

1. Open `chrome://extensions` and turn on **Developer mode**.
2. Press **Load unpacked** and pick this folder.
3. Open your site on `localhost` and click the extension. It names the project the time goes to.

### Firefox and Zen

Not on [addons.mozilla.org](https://addons.mozilla.org) yet. To try it in Firefox 140 or newer,
or a browser made from it:

1. Run `node scripts/firefox/zip.mjs` in the repo. It prints where the zip is.
2. Open `about:debugging#/runtime/this-firefox`, press **Load Temporary Add-on** and pick the zip.

It's gone once the browser closes. The daemon answers it since the version after 0.2.2.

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
notice it, and upload the new package to the store.

The `key` in the manifest keeps the extension's id the same on every computer. The copy in the
Chrome Web Store has another one, and the daemon answers only those two: `EXTENSIONS` in
[site.rs](../../crates/hindsight-daemon/src/site.rs). The store's package, pictures and texts
come from [scripts/chrome-store](../../scripts/chrome-store/LISTING.md).

Firefox runs the same files. Only the manifest differs, and
[scripts/firefox](../../scripts/firefox/LISTING.md) makes that one from Chrome's. There an
extension has another id on every computer, so the daemon answers any extension the browser
lets reach it.
