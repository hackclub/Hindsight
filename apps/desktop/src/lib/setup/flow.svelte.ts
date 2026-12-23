// First-run setup (`/welcome`): which step is open, and what Byte is saying about it.
// Whether this computer has finished setup is kept in localStorage, like the theme: it is a
// fact about this app install, not the account.

import { getStatus, inTauri, type ByteMood } from '#lib/api.ts';

const KEY = 'hs-setup-done';

export function setupDone(): boolean {
  try {
    return localStorage.getItem(KEY) === '1';
  } catch {
    return true; // storage blocked: never trap anyone in setup
  }
}

export function markSetupDone(): void {
  try {
    localStorage.setItem(KEY, '1');
  } catch {
    // storage blocked: setup shows again next time, which is harmless
  }
}

/**
 * Should the app open on setup? Once on every install, signed in or not (someone who signed
 * in before setup existed still has their tools, time zone and preferences to go through; the
 * sign-in step just says they're in). After that, whenever this computer isn't signed in, as
 * nothing counts without an account. A daemon that is still starting (a fresh install) gets a
 * few seconds; if it never answers, setup opens and waits for it there, unless setup was
 * finished before (then the dashboard says the tracker is down).
 */
export async function needsSetup(): Promise<boolean> {
  if (!inTauri()) return false;
  for (let i = 0; i < 6; i++) {
    const status = await getStatus().catch(() => null);
    if (status) return !setupDone() || !status.logged_in;
    await new Promise((r) => setTimeout(r, 500));
  }
  return !setupDone();
}

export const steps = [
  { id: 'hello', label: 'Welcome' },
  { id: 'signin', label: 'Sign in' },
  { id: 'tools', label: 'Your tools' },
  { id: 'browser', label: 'Your browser' },
  { id: 'about', label: 'About you' },
  { id: 'prefs', label: 'Preferences' },
  { id: 'privacy', label: 'Privacy' },
  { id: 'done', label: 'Done' }
] as const;

export type StepId = (typeof steps)[number]['id'];

/** The steps the progress bar shows: all but the welcome and the end. */
export const counted = steps.slice(1, -1);

export const flow = $state({
  index: 0,
  /** The furthest step reached; the progress bar jumps back to any step up to it. */
  furthest: 0,
  mood: 'wave' as ByteMood,
  line: ''
});

/** Byte's expression and line for what is on screen now. */
export function say(mood: ByteMood, line: string): void {
  flow.mood = mood;
  flow.line = line;
}

export function go(index: number): void {
  flow.index = Math.max(0, Math.min(steps.length - 1, index));
  flow.furthest = Math.max(flow.furthest, flow.index);
}

/** Start again from the welcome (Settings > Setup > Run setup again). */
export function restart(): void {
  flow.index = 0;
  flow.furthest = 0;
}

export const next = () => go(flow.index + 1);
export const back = () => go(flow.index - 1);
