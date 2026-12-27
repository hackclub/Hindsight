// Start at login, shared by Settings' switch and the sidebar's prompt so they always agree.
// The browser preview (`vite dev`) acts it out; `?login=off` starts it switched off.

import { getStartAtLogin, inTauri, setStartAtLogin } from './api';

/** Set once the prompt is closed. Kept in localStorage, like the theme: it's this computer's. */
const KEY = 'hs-startup-prompt';

export const startup = $state({
  /** Null until known, and when this build can't start at login (a development build). */
  on: null as boolean | null,
  /** Whether the sidebar offers to turn it on. */
  ask: false,
  busy: false,
  error: null as string | null
});

let checked = false;

function closedForGood(): boolean {
  try {
    return localStorage.getItem(KEY) === 'closed';
  } catch {
    return false;
  }
}

/** Read it from the system: the tray menu and Task Manager change it too. Only the first read
 * after the app opens can bring the prompt up, so switching it off yourself never does. */
export async function loadStartup(): Promise<void> {
  if (startup.busy) return;
  let on: boolean | null;
  if (inTauri()) {
    on = await getStartAtLogin().catch(() => null);
    if (startup.busy) return; // changed meanwhile: that answer is the newer one
  } else {
    on = startup.on ?? new URLSearchParams(location.search).get('login') !== 'off';
  }
  startup.on = on;
  if (on) startup.ask = false;
  if (on !== null && !checked) {
    checked = true;
    startup.ask = !on && !closedForGood();
  }
}

export async function switchStartup(on: boolean): Promise<void> {
  startup.busy = true;
  startup.error = null;
  try {
    startup.on = inTauri() ? await setStartAtLogin(on) : on;
    if (startup.on !== on) startup.error = 'Your system didn’t take the change.';
  } catch (e) {
    startup.error = String(e);
  } finally {
    startup.busy = false;
  }
  if (!on || startup.on) startup.ask = false;
}

/** Close the prompt and never show it again on this computer. */
export function closeStartupPrompt(): void {
  startup.ask = false;
  try {
    localStorage.setItem(KEY, 'closed');
  } catch {
    // storage blocked: it stays closed until the app restarts
  }
}
