# Chrome Web Store listing

What to put in each field of the [developer dashboard](https://chrome.google.com/webstore/devconsole).
`node scripts/chrome-store/zip.mjs` makes the package and `images.mjs` draws the pictures.

## Store listing

**Description**

```
Counts the time you spend testing your own site on localhost in Hindsight.

Hindsight is a free, open source app that tracks the time you spend coding, by hand and with your agent. With this extension, trying out your site in the browser counts too. Click it to see which project the time goes to.

It only sees localhost. The browser gives it no other page's address, and it never reads what's on a page. While one of your local pages is in front, it tells the Hindsight app on your computer the page's port and path, and nothing else.

You need the Hindsight app for Windows, macOS or Linux: https://hindsight.hackclub.com
Source code: https://github.com/hackclub/Hindsight
```

**Category:** Developer Tools. **Language:** English.
**Homepage URL:** https://hindsight.hackclub.com
**Support URL:** https://github.com/hackclub/Hindsight/issues
**Store icon:** `adapters/browser/icons/128.png`
**Pictures:** `images/`: three screenshots, and the small promo tile and the marquee, which are the website's banner.

## Privacy practices

**Single purpose**

```
Tells the Hindsight app on the same computer when a page on localhost is in front, so the time you spend testing your own site is counted.
```

**alarms**

```
While a localhost page is in front, the extension repeats that to the Hindsight app every 30 seconds. Without the repeat, the app takes the browser for closed and stops counting.
```

**Host permissions**

```
Only localhost, *.localhost and 127.0.0.1. They let the extension read the address of a page the user serves from their own computer, and send its port and path to the Hindsight app at http://127.0.0.1:5292. It has no access to any other site.
```

**Remote code:** No.
**Data collected:** Web history, because of the port and path of local pages. Nothing else.
**Certifications:** all three are true.
**Privacy policy:** https://hindsight.hackclub.com/docs/privacy/browser-extension

## Distribution

Public, all regions, free.

## Test instructions

```
1. Install Hindsight from https://hindsight.hackclub.com and open it. The extension only talks to this app.
2. Serve any page from your computer, for example: npx serve -l 5173
3. Open http://localhost:5173 and click the extension. It says "Work on a project first, then test it here", or "Testing" and a project's name once you have edited code in a git repository with Hindsight's editor extension.
4. Open any other site and click it. It says "This page isn't on your computer".

Without the app, the extension says "Hindsight isn't running".
```
