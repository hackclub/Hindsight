// The dashboard settings (plan price, day summaries, snapshot pictures) as setup and Settings
// read and write them. The daemon keeps them with the history; the browser preview keeps its own.

import type { Settings } from '#lib/api.ts';
import { live, saveSettings } from '#lib/live.svelte.ts';
import { preview } from '#lib/settings/account.svelte.ts';

const fallback: Settings = { plan_monthly_usd: null, summaries: true, upload_pictures: true, summary_agent: null };

export const previewSettings = $state<Settings>({ ...fallback, plan_monthly_usd: 20 });

/** The saved settings are known. Until then `current()` is a guess, and nothing can change. */
export function ready(): boolean {
  return preview || !!live.history;
}

export function current(): Settings {
  return preview ? previewSettings : (live.history?.settings ?? fallback);
}

/** Save a change, and only that; every page sees it. */
export async function change(patch: Partial<Settings>): Promise<void> {
  if (preview) Object.assign(previewSettings, patch);
  else await saveSettings(patch);
}
