// Tells the Hindsight daemon on this computer which page is in front, when it's one served
// from this computer. Chrome only gives this extension the addresses of such pages (see
// host_permissions in manifest.json), so for every other page it says "none" and nothing
// else. It reads no page and measures no time: the daemon does, from the input the system
// saw while the browser was in front.

import { localPage } from './page.js';

const DAEMON = 'http://127.0.0.1:5292/v1/site';
const REPEAT = 'repeat';

/** What the daemon was last told, so moving between other pages doesn't repeat "none". */
let told;

async function openPage() {
  const window = await chrome.windows.getLastFocused().catch(() => null);
  if (!window) return { focused: false, page: null };
  const [tab] = await chrome.tabs.query({ active: true, windowId: window.id });
  // `url` is missing unless the page is on this computer.
  return { focused: window.focused, page: tab?.url ? localPage(tab.url) : null };
}

/** Says which page is open. `project`: what testing it counts for. */
async function tell(page) {
  try {
    const res = await fetch(DAEMON, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ page }),
    });
    if (!res.ok) return { state: 'refused' };
    told = page ? 'page' : 'none';
    return { state: 'ok', page, project: (await res.json()).project };
  } catch {
    told = undefined;
    return { state: 'off' };
  }
}

/** Runs one update at a time, so an older answer can't overtake a newer one. */
let queue = Promise.resolve();
function update() {
  queue = queue.then(async () => {
    const { focused, page } = await openPage();
    const now = focused ? page : null;
    // While one is open the daemon hears it every 30 seconds, or it takes the browser for
    // closed.
    if (now) await chrome.alarms.create(REPEAT, { periodInMinutes: 0.5 });
    else await chrome.alarms.clear(REPEAT);
    if (now || told !== 'none') await tell(now);
  }).catch(() => {});
  return queue;
}

chrome.runtime.onInstalled.addListener(update);
chrome.runtime.onStartup.addListener(update);
chrome.tabs.onActivated.addListener(update);
chrome.tabs.onUpdated.addListener((_id, change, tab) => {
  if (tab.active && (change.url || change.status === 'complete')) update();
});
chrome.windows.onFocusChanged.addListener(update);
chrome.alarms.onAlarm.addListener(update);

// The popup asks what's going on with the page under it.
chrome.runtime.onMessage.addListener((message, _sender, reply) => {
  if (message !== 'status') return false;
  openPage().then(({ page }) => tell(page)).then(reply);
  return true;
});
