<script lang="ts">
  import { refreshSlack } from '#lib/api.ts';
  import { keepProfile, preview, profile, reachable, signedIn, wait } from './account.svelte';

  const p = $derived(profile());
  const isIn = $derived(signedIn());
  const canAct = $derived(reachable());

  let busy = $state(false);
  let note = $state<{ text: string; error: boolean } | null>(null);

  async function useSlack() {
    busy = true;
    note = null;
    try {
      if (preview) await wait(600);
      else keepProfile(await refreshSlack());
      note = { text: 'Your name and picture now match Slack.', error: false };
    } catch (e) {
      note = { text: String(e), error: true };
    } finally {
      busy = false;
    }
  }
</script>

<div class="st-stack">
  <section class="st-group" aria-labelledby="conn-h">
    <h2 id="conn-h" class="st-group-title">Accounts</h2>
    <div class="st-card st-card--rows">
      <div class="conn">
        <span class="st-brand"><img src="/icons/slack.svg" alt="" width="24" height="24" /></span>
        <div class="st-row-text">
          <span class="conn-name">
            Slack
            {#if isIn && p?.slack_id}<span class="st-pill st-pill--accent">Linked</span>{/if}
          </span>
          <span class="st-hint">
            {#if !isIn}
              Linked when you sign in with Hack Club.
            {:else if p?.slack_id}
              <span class="mono">{p.slack_id}</span>, through Hack Club.
            {:else}
              No Slack on your Hack Club account.
            {/if}
          </span>
        </div>
        {#if isIn && p?.slack_id}
          <div class="st-control">
            <button class="btn btn--sm" type="button" disabled={busy || !canAct} onclick={useSlack}>
              {busy ? 'Copying…' : 'Use Slack name and picture'}
            </button>
          </div>
        {/if}
        {#if note}<p class="st-status conn-note" class:st-status--error={note.error} class:st-status--ok={!note.error} role="status">{note.text}</p>{/if}
      </div>

      <div class="conn">
        <span class="st-brand"><img src="/icons/github.svg" alt="" width="24" height="24" /></span>
        <div class="st-row-text">
          <span class="conn-name">GitHub <span class="st-pill">Coming soon</span></span>
          <span class="st-hint">Matches the commits you push to you.</span>
        </div>
        <div class="st-control">
          <button class="btn btn--sm" type="button" disabled>Connect GitHub</button>
        </div>
      </div>
    </div>
  </section>
</div>

<style>
  .conn {
    display: grid;
    grid-template-columns: 44px minmax(0, 1fr) auto;
    align-items: center;
    gap: var(--s-2) var(--s-4);
    min-height: 72px;
    padding: 14px 0;
    border-top: 1px solid var(--line);
  }

  .conn:first-child {
    border-top: 0;
  }

  .conn-name {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 15px;
    font-weight: 500;
  }

  .conn-note {
    grid-column: 2 / -1;
  }

  @container (max-width: 560px) {
    .conn {
      grid-template-columns: 44px minmax(0, 1fr);
    }

    .conn .st-control {
      grid-column: 2;
      justify-content: flex-start;
    }
  }
</style>
