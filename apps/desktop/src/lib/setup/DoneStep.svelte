<script lang="ts">
  import { goto } from '$app/navigation';
  import { displayName } from '#lib/live.svelte.ts';
  import { preview, profile } from '#lib/settings/account.svelte.ts';
  import { markSetupDone, say } from './flow.svelte';

  // Reaching the end counts as done, even if the window is closed here.
  markSetupDone();
  say('happy', 'Woohoo, you’re all done! I’ll pop up now and then while you work.');

  const name = $derived(preview ? (profile()?.display_name ?? null) : displayName());

  function finish() {
    markSetupDone();
    void goto('/', { replace: true });
  }
</script>

<section class="su-step" aria-labelledby="done-h">
  <header class="su-head">
    <h1 id="done-h" class="su-title">{name ? `You’re all set, ${name}!` : 'You’re all set!'}</h1>
    <p class="su-lede">Hindsight is running in the background now. Just start coding and it takes care of the rest.</p>
  </header>

  <ul class="tips st-card st-card--rows">
    <li class="st-row">
      <span class="st-glyph"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 6 6 18" /><path d="m6 6 12 12" /></svg></span>
      <p>Closing this window doesn’t stop anything. Hindsight keeps running in your tray.</p>
    </li>
    <li class="st-row">
      <span class="st-glyph"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M13.997 4a2 2 0 0 1 1.76 1.05l.486.9A2 2 0 0 0 18.003 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2h1.997a2 2 0 0 0 1.759-1.048l.489-.904A2 2 0 0 1 10.004 4z" /><circle cx="12" cy="13" r="3" /></svg></span>
      <p>Click the tray icon any time to jot down a note, take a snapshot or snooze Byte.</p>
    </li>
  </ul>

  <footer class="su-foot">
    <button class="btn btn--primary" type="button" onclick={finish}>Take me to the dashboard</button>
  </footer>
</section>

<style>
  .tips {
    margin: 0;
    list-style: none;
  }

  .tips .st-row {
    flex-wrap: nowrap;
    justify-content: flex-start;
    gap: var(--s-4);
  }

  /* Inside a grey card the glyph tile goes back to Settings' lifted well. */
  .tips .st-glyph {
    background: var(--raised);
  }

  .tips p {
    font-size: 15px;
    line-height: 1.45;
  }
</style>
