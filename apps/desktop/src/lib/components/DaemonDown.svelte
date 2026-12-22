<script lang="ts">
  import { onMount } from 'svelte';
  import { daemonInfo, inTauri, startDaemon, type DaemonInfo } from '#lib/api.ts';

  let { onretry }: { onretry: () => void | Promise<void> } = $props();

  // An installed app runs the daemon itself; a development build leaves it to you.
  let info = $state<DaemonInfo | null>(null);
  onMount(() => {
    if (inTauri()) daemonInfo().then((i) => (info = i)).catch(() => {});
  });
  const command = $derived(`${info?.command ?? 'hindsight-daemon'} run`);
  let copied = $state(false);
  let checking = $state(false);

  async function copy() {
    try {
      await navigator.clipboard.writeText(command);
      copied = true;
      setTimeout(() => (copied = false), 1800);
    } catch {
      /* clipboard blocked: the command is still selectable */
    }
  }

  async function retry() {
    checking = true;
    try {
      if (info?.managed && (await startDaemon().catch(() => false))) {
        // Give it a moment to open its port.
        await new Promise((r) => setTimeout(r, 1500));
      }
      await onretry();
    } finally {
      checking = false;
    }
  }
</script>

<section class="down" role="alert">
  <img src="/byte/byte-dumb.png" alt="" width="84" height="80" draggable="false" />
  <div class="body">
    <h2>Byte can’t find the tracker</h2>
    {#if info?.managed}
      <p>The Hindsight daemon isn’t running, so nothing is being counted. Hindsight starts it again by itself within a minute.</p>
    {:else}
      <p>The Hindsight daemon isn’t running, so nothing is being counted. Start it in a terminal:</p>
    {/if}
    <div class="cmd" class:hidden={info?.managed}>
      <code>{command}</code>
      <button class="icon-btn" type="button" onclick={copy} aria-label={copied ? 'Copied' : 'Copy command'}>
        {#if copied}
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8.5l3 3 7-7" /></svg>
        {:else}
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" /><path d="M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2" /></svg>
        {/if}
      </button>
    </div>
  </div>
  <button class="btn" type="button" onclick={retry} disabled={checking}>
    {checking ? 'Checking…' : info?.managed ? 'Start it now' : 'Check again'}
  </button>
</section>

<style>
  .down {
    display: flex;
    align-items: center;
    gap: var(--s-5);
    padding: var(--s-5);
    border-radius: var(--r-card);
    background: var(--surface);
    box-shadow: inset 4px 0 0 var(--off);
  }

  img {
    width: 84px;
    height: auto;
    flex-shrink: 0;
  }

  .body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  h2 {
    font-size: 17px;
    font-weight: 600;
  }

  p {
    font-size: 14px;
    color: var(--muted);
  }

  .cmd {
    align-self: flex-start;
    display: flex;
    align-items: center;
    gap: 4px;
    margin-top: 4px;
    padding: 4px 4px 4px 12px;
    border-radius: var(--r-control);
    background: var(--raised);
    border: 1px solid var(--line);
  }

  .cmd.hidden {
    display: none;
  }

  code {
    font-family: var(--mono);
    font-size: 13px;
    user-select: all;
  }

  @media (max-width: 640px) {
    .down {
      flex-wrap: wrap;
    }

    img {
      width: 64px;
    }
  }
</style>
