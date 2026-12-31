# Firefox listing

What to put in each field on [addons.mozilla.org](https://addons.mozilla.org/developers/).
`node scripts/firefox/zip.mjs` makes the package. Zen, LibreWolf and the other browsers made
from Firefox install from the same page.

Publish it only once an app release has the daemon that answers it, one above 0.2.2. With an
older one the extension says "Update Hindsight to use this extension".

## Uploading

**Where:** On this site. **Compatible with:** Firefox, not Firefox for Android.
**Source code:** No, nothing is minified, bundled or generated.

The validator warns that Android needs version 142. It doesn't matter: this isn't for Android.

## Listing

**Name:** Hindsight. **Add-on URL:** `hindsight-hackclub` (`hindsight` is someone else's).

**Summary**

```
Counts the time you spend testing your own site on localhost in Hindsight. Can't see any other page.
```

**Description**

```
Counts the time you spend testing your own site on localhost in Hindsight.

Hindsight is a free, open source app that tracks the time you spend coding, by hand and with your agent. With this extension, trying out your site in the browser counts too. Click it to see which project the time goes to.

It only sees localhost. The browser gives it no other page's address, and it never reads what's on a page. While one of your local pages is in front, it tells the Hindsight app on your computer the page's port and path, and nothing else.

You need the Hindsight app for Windows, macOS or Linux: https://hindsight.hackclub.com
Source code: https://github.com/hackclub/Hindsight
```

**Category:** Web Development.
**Homepage:** https://hindsight.hackclub.com
**Support website:** https://github.com/hackclub/Hindsight/issues
**License:** GNU Affero General Public License v3.0 only
**Privacy policy:** the text of https://hindsight.hackclub.com/docs/privacy/browser-extension
**Icon:** `adapters/browser/icons/128.png`
**Pictures:** the three screenshots in `scripts/chrome-store/images/`.

Data collection is in the manifest: `browsingActivity`, because the port and path of local pages
go to the Hindsight app. Firefox shows it when someone adds the extension.

## Notes to reviewer

```
The extension only talks to the Hindsight app on the same computer, at http://127.0.0.1:5292.

1. Install Hindsight from https://hindsight.hackclub.com and open it.
2. Serve any page from your computer, for example: npx serve -l 5173
3. Open http://localhost:5173 and click the extension. It says "Work on a project first, then test it here", or "Testing" and a project's name once you have edited code in a git repository with Hindsight's editor extension.
4. Open any other site and click it. It says "This page isn't on your computer".

Without the app, the extension says "Hindsight isn't running".
```

## Once it's public

- Setup and Settings > Setup in the app link only to the Chrome Web Store: `BrowserInstall.svelte`,
  `BrowserStep.svelte` and `open_extension_store` in the desktop app.
- The docs: `tools/browser`, "What isn't seen" in `counting/testing`, `dashboard/settings`,
  `getting-started/quick-start`, and the README in `adapters/browser`.
