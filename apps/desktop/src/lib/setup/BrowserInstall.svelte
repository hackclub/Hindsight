<!--
  Adding the browser extension by hand, for setup's browser step and Settings > Setup. The
  extension's folder comes with the app; the browser has to load it itself, because no app may
  add an extension or open `chrome://` pages for you.
-->
<script lang="ts">
  import { onMount } from 'svelte';
  import { browserExtensionFolder, getConnections, showBrowserExtension } from '#lib/api.ts';
  import { preview, wait } from '#lib/settings/account.svelte.ts';

  let { connected = $bindable(false) }: { connected?: boolean } = $props();

  /** Edge, Brave and the others turn this into their own page. */
  const PAGE = 'chrome://extensions';

  let folder = $state<string | null>(null);
  let error = $state<string | null>(null);

  async function load() {
    try {
      folder = preview ? 'C:\\Users\\orpheus\\AppData\\Local\\hackclub\\hindsight\\data\\browser-extension' : await browserExtensionFolder();
      error = null;
    } catch (e) {
      error = String(e);
    }
  }

  let copied = $state<'page' | 'folder' | null>(null);
  let uncopy: ReturnType<typeof setTimeout> | undefined;

  async function copy(what: 'page' | 'folder') {
    try {
      await navigator.clipboard.writeText(what === 'page' ? PAGE : (folder ?? ''));
      clearTimeout(uncopy);
      copied = what;
      uncopy = setTimeout(() => (copied = null), 1800);
    } catch {
      // clipboard blocked: the text can still be selected
    }
  }

  async function show() {
    if (preview) return;
    try {
      await showBrowserExtension();
      error = null;
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    let alive = true;
    void (async () => {
      // The extension says hello as soon as the browser has loaded it.
      while (alive && !connected) {
        // Again if the tracker wasn't up yet.
        if (folder === null) await load();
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

{#snippet copyButton(what: 'page' | 'folder', label: string)}
  <button class="icon-btn" type="button" onclick={() => copy(what)} aria-label={copied === what ? 'Copied' : label} title={label}>
    {#if copied === what}
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8.5l3 3 7-7" /></svg>
    {:else}
      <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" /><path d="M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2" /></svg>
    {/if}
  </button>
{/snippet}

<ol class="steps">
  <li>
    <span class="n" aria-hidden="true">1</span>
    <span class="st-label">Open this page in your browser</span>
    <span class="value"><code>{PAGE}</code>{@render copyButton('page', 'Copy the address')}</span>
  </li>
  <li>
    <span class="n" aria-hidden="true">2</span>
    <span class="st-label">Turn on <b>Developer mode</b></span>
  </li>
  <li>
    <span class="n" aria-hidden="true">3</span>
    <span class="st-label">Press <b>Load unpacked</b> and pick this folder</span>
    <button class="btn btn--sm show" type="button" disabled={!folder} onclick={show}>Show folder</button>
    {#if folder}
      <span class="value wide"><code title={folder}>{folder}</code>{@render copyButton('folder', 'Copy the path')}</span>
    {/if}
  </li>
  <li role="status">
    {#if connected}
      <span class="tick"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5" /></svg></span>
      <span class="st-label">Connected</span>
    {:else}
      <span class="spinner" aria-hidden="true"></span>
      <span class="st-label waiting">Waiting for your browser…</span>
    {/if}
  </li>
</ol>
{#if error}<p class="st-status st-status--error" role="alert">{error}</p>{/if}

<style>
  .steps {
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

  b {
    font-weight: 600;
  }

  .n,
  .tick {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    border-radius: 50%;
    font-size: 13px;
    font-weight: 600;
  }

  .n {
    background: var(--raised);
    color: var(--muted);
  }

  .value {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    padding: 2px 2px 2px 12px;
    border-radius: var(--r-control);
    background: var(--raised);
  }

  .wide {
    grid-column: 2 / -1;
  }

  code {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
    font-size: 13px;
    user-select: all;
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

  .tick {
    background: var(--ok);
    color: #fff;
    animation: tick-in 320ms var(--ease-enter) both;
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
    .value,
    .show {
      grid-column: 2 / -1;
      justify-self: start;
      max-width: 100%;
    }
  }
</style>
