// What Settings knows about the account, shared by its tabs. In the app it comes from the
// daemon (`live`); the browser preview (`vite dev`, no daemon) acts it out with a sample
// account so every tab can be seen. `?signed=out` starts the preview signed out, `?listed=off` off the
// leaderboard.

import { inTauri, type Device, type Profile } from '#lib/api.ts';
import { live } from '#lib/live.svelte.ts';

export const preview = typeof window !== 'undefined' && !inTauri();

const sampleProfile: Profile = {
  username: 'orpheus',
  display_name: 'Orpheus',
  avatar_url: null,
  slack_id: 'U062UG485EE',
  country: 'US',
  timezone: 'America/New_York',
  public_profile: true,
  on_leaderboard:
    typeof location === 'undefined' || new URLSearchParams(location.search).get('listed') !== 'off',
  username_locked_until: null
};

const hours = (h: number) => new Date(Date.now() - h * 3_600_000).toISOString();

export const sampleDevices: Device[] = [
  { id: '0b8f6f1e-6c1e-4b8a-9d3a-2f1c0e7a9b10', name: 'Orpheus’s desktop', platform: 'windows', created_at: hours(24 * 40), last_seen_at: hours(0), this_device: true },
  { id: '5d2a9c44-1f0b-4e7e-8a51-7c3d2e9f0a21', name: 'MacBook Air', platform: 'macos', created_at: hours(24 * 12), last_seen_at: hours(26), this_device: false },
  { id: '9e4b1a77-3c2d-4f6e-b8a9-1d0c5e7f3b32', name: 'school-laptop', platform: 'linux', created_at: hours(24 * 90), last_seen_at: hours(24 * 21), this_device: false }
];

export const account = $state({
  previewSignedIn:
    typeof location === 'undefined' || new URLSearchParams(location.search).get('signed') !== 'out',
  previewProfile: { ...sampleProfile } as Profile
});

/** The tracker answers; without it nothing in Settings can change. */
export function reachable(): boolean {
  return preview || (live.loaded && !live.error && !!live.status);
}

export function signedIn(): boolean {
  return preview ? account.previewSignedIn : !!live.status?.logged_in;
}

/** The profile, once known; null signed out or while it loads. */
export function profile(): Profile | null {
  if (preview) return account.previewSignedIn ? account.previewProfile : null;
  return live.profile;
}

/** Put a profile the server answered with where every page reads it. */
export function keepProfile(p: Profile): void {
  if (preview) account.previewProfile = p;
  else live.profile = p;
}

export const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
