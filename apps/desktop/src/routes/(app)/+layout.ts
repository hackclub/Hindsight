import { redirect } from '@sveltejs/kit';
import { needsSetup } from '#lib/setup/flow.svelte.ts';

// The first time the app opens on a computer, it opens on setup instead of the dashboard.
export async function load() {
  if (await needsSetup()) redirect(307, '/welcome');
}
