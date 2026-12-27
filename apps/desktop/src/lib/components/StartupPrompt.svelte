<script lang="ts">
  import { closeStartupPrompt, startup, switchStartup } from '#lib/startup.svelte.ts';

  const why = 'Hindsight won’t open when your computer starts, and until you open it some of your time isn’t counted.';
</script>

<!-- Icons: Lucide power and x (lucide.dev, ISC licence). -->
{#if startup.ask}
  <section class="startup" aria-labelledby="startup-h">
    <div class="head" title={why}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 2v10" /><path d="M18.4 6.6a9 9 0 1 1-12.77.04" /></svg>
      <h2 id="startup-h">Start at login is off</h2>
    </div>
    <button type="button" class="icon-btn close" aria-label="Don’t show this again" title="Don’t show this again" onclick={closeStartupPrompt}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 6 6 18" /><path d="m6 6 12 12" /></svg>
    </button>
    <button type="button" class="btn turn-on" disabled={startup.busy} onclick={() => switchStartup(true)}>Turn on</button>
    {#if startup.error}<p class="error" role="alert">{startup.error}</p>{/if}
  </section>
{/if}

<style>
  .startup {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    gap: 8px;
    padding: 8px 8px 10px 12px;
    border-radius: 14px;
    background: var(--surface);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .head svg {
    width: 16px;
    height: 16px;
    flex-shrink: 0;
    color: var(--muted);
  }

  h2 {
    margin: 0;
    font-size: 13px;
    font-weight: 600;
    white-space: nowrap;
  }

  .close {
    width: 28px;
    height: 28px;
  }

  .close svg {
    width: 14px;
    height: 14px;
  }

  .turn-on {
    grid-column: 1 / -1;
    min-height: 36px;
    margin: 0 2px 0 -4px;
    font-size: 14px;
  }

  .error {
    grid-column: 1 / -1;
    font-size: 13px;
    color: var(--off);
  }

  @media (hover: hover) and (pointer: fine) {
    .close:hover {
      background: var(--raised);
    }
  }

  /* Under the tabs in a narrow window: one line. */
  @media (max-width: 860px) {
    .startup {
      grid-template-columns: minmax(0, 1fr) auto auto;
      margin-bottom: 12px;
      padding: 6px 8px 6px 12px;
    }

    .turn-on {
      grid-column: 2;
      grid-row: 1;
      min-height: 32px;
      margin: 0;
      padding: 0 14px;
    }

    .close {
      grid-column: 3;
      grid-row: 1;
    }
  }
</style>
