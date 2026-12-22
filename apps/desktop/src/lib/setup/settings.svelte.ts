// The dashboard settings (plan price, day summaries, snapshot pictures) as setup reads and
// writes them. The daemon keeps them with the history; the browser preview keeps its own.

import { setSettings, type Settings } from '#lib/api.ts';
import { live, loadHistory } from '#lib/live.svelte.ts';
import { preview } from '#lib/settings/account.svelte.ts';

const fallback: Settings = { plan_monthly_usd: null, summaries: true, upload_pictures: true, summary_agent: null };

export const previewSettings = $state<Settings>({ ...fallback });

export function current(): Settings {
  return preview ? previewSettings : (live.history?.settings ?? fallback);
}

/** Save a change; the history is loaded again so every page sees it. */
export async function change(patch: Partial<Settings>): Promise<void> {
  const next = { ...current(), ...patch };
  if (preview) {
    Object.assign(previewSettings, next);
    return;
  }
  await setSettings(next);
  await loadHistory();
}
