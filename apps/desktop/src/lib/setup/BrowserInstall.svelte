<!--
  Adding the browser extension from its store, for setup's browser step and Settings > Setup.
  The store opens in the default browser; the link can be copied for another.
-->
<script lang="ts">
  import { onMount } from 'svelte';
  import { getConnections, openExtensionStore, type ExtensionStore } from '#lib/api.ts';
  import { preview, wait } from '#lib/settings/account.svelte.ts';

  let { connected = $bindable(false) }: { connected?: boolean } = $props();

  // `ExtensionStore::url` in the app has the same addresses.
  const STORES: { id: ExtensionStore; browsers: string; url: string }[] = [
    {
      id: 'chrome',
      browsers: 'Chrome, Edge, Brave and others',
      url: 'https://chromewebstore.google.com/detail/hindsight/nkdnjmhfkikhggffefagblfhabglcjpl'
    },
    {
      id: 'firefox',
      browsers: 'Firefox, Zen and others',
      url: 'https://addons.mozilla.org/firefox/addon/hindsight@hackclub.com/'
    }
  ];

  let error = $state<string | null>(null);
  let copied = $state<ExtensionStore | null>(null);
  let uncopy: ReturnType<typeof setTimeout> | undefined;

  async function copy(store: (typeof STORES)[number]) {
    try {
      await navigator.clipboard.writeText(store.url);
      clearTimeout(uncopy);
      copied = store.id;
      uncopy = setTimeout(() => (copied = null), 1800);
    } catch {
      error = 'Couldn’t copy the link.';
    }
  }

  async function openStore(store: (typeof STORES)[number]) {
    try {
      if (preview) window.open(store.url, '_blank', 'noopener');
      else await openExtensionStore(store.id);
      error = null;
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    let alive = true;
    void (async () => {
      // The extension says hello as soon as the browser has added it.
      while (alive && !connected) {
        if (preview) await wait(6000);
        const list = preview ? [{ id: 'browser', connected: true }] : await getConnections().catch(() => []);
        if (!alive) return;
        if (list.some((c) => c.id === 'browser' && c.connected)) connected = true;
        else await wait(2000);
      }
    })();
    return () => {
      alive = false;
      clearTimeout(uncopy);
    };
  });
</script>

<ul class="rows">
  {#each STORES as store (store.id)}
    <li>
      <span class="st-label name">{store.browsers}</span>
      <span class="actions">
        <button class="icon-btn" type="button" onclick={() => copy(store)} aria-label={copied === store.id ? 'Copied' : `Copy the link for ${store.browsers}`} title="Copy the link for another browser">
          {#if copied === store.id}
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8.5l3 3 7-7" /></svg>
          {:else}
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" /><path d="M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2" /></svg>
          {/if}
        </button>
        <button class="btn btn--sm" type="button" onclick={() => openStore(store)} aria-label={`Open the store for ${store.browsers}`}>Open the store</button>
      </span>
    </li>
  {/each}
  <li role="status">
    {#if connected}
      <span class="tick"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5" /></svg></span>
      <span class="st-label">Connected</span>
    {:else}
      <span class="spinner" aria-hidden="true"></span>
      <span class="st-label waiting">Waiting for your browser…</span>
    {/if}
  </li>
</ul>
{#if error}<p class="st-status st-status--error" role="alert">{error}</p>{/if}

<style>
  .rows {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: grid;
    grid-template-columns: 26px minmax(0, 1fr) auto;
    align-items: center;
    gap: 10px var(--s-4);
    min-height: 64px;
    padding: 12px 0;
    border-top: 1px solid var(--line);
  }

  li:first-child {
    border-top: 0;
  }

  .name {
    grid-column: 1 / 3;
  }

  .actions {
    display: flex;
    align-items: center;
    gap: var(--s-2);
  }

  .tick {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    border-radius: 50%;
    background: var(--ok);
    color: #fff;
    animation: tick-in 320ms var(--ease-enter) both;
  }

  .waiting {
    color: var(--muted);
  }

  .spinner {
    justify-self: center;
    width: 20px;
    height: 20px;
    border-radius: 50%;
    border: 2.5px solid var(--faint);
    border-top-color: var(--accent);
    animation: spin 900ms linear infinite;
  }

  .tick svg {
    width: 15px;
    height: 15px;
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }

  @keyframes tick-in {
    from {
      opacity: 0;
      transform: scale(0.5);
    }
    60% {
      transform: scale(1.12);
    }
  }

  @container (max-width: 420px) {
    .name,
    .actions {
      grid-column: 1 / -1;
    }
  }
</style>
