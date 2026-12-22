<script lang="ts">
  import { tick } from 'svelte';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import '#lib/settings/settings.css';
  import ProfileTab from '#lib/settings/ProfileTab.svelte';
  import AppearanceTab from '#lib/settings/AppearanceTab.svelte';
  import SetupTab from '#lib/settings/SetupTab.svelte';
  import ConnectionsTab from '#lib/settings/ConnectionsTab.svelte';
  import TrackingTab from '#lib/settings/TrackingTab.svelte';
  import PrivacyTab from '#lib/settings/PrivacyTab.svelte';

  const tabs = [
    { id: 'profile', label: 'Profile' },
    { id: 'appearance', label: 'Appearance' },
    { id: 'setup', label: 'Setup' },
    { id: 'connections', label: 'Connections' },
    { id: 'tracking', label: 'Tracking' },
    { id: 'privacy', label: 'Privacy' }
  ] as const;
  type TabId = (typeof tabs)[number]['id'];

  // The open tab lives in the address (`/settings?tab=setup`), so a link can open one.
  const current = $derived.by<TabId>(() => {
    const t = page.url.searchParams.get('tab');
    return tabs.some((x) => x.id === t) ? (t as TabId) : 'profile';
  });

  function open(id: TabId, focus = false) {
    const url = new URL(page.url.href);
    if (id === 'profile') url.searchParams.delete('tab');
    else url.searchParams.set('tab', id);
    void goto(url, { replace: true, reset: false }).then(() => {
      if (focus) document.getElementById(`tab-${id}`)?.focus();
    });
  }

  // Arrow keys, Home and End move between tabs, as in any tab list.
  function onKey(e: KeyboardEvent) {
    const i = tabs.findIndex((t) => t.id === current);
    let j = -1;
    if (e.key === 'ArrowRight') j = (i + 1) % tabs.length;
    else if (e.key === 'ArrowLeft') j = (i - 1 + tabs.length) % tabs.length;
    else if (e.key === 'Home') j = 0;
    else if (e.key === 'End') j = tabs.length - 1;
    if (j < 0) return;
    e.preventDefault();
    open(tabs[j].id, true);
  }

  // One bar slides under the open tab: it takes the new tab's width at once and moves by
  // transform alone.
  let list = $state<HTMLDivElement>();
  let bar = $state({ x: 0, w: 0, ready: false });

  async function place() {
    await tick();
    const el = list?.querySelector<HTMLElement>(`#tab-${current}`);
    if (!el) return;
    bar = { x: el.offsetLeft, w: el.offsetWidth, ready: bar.w > 0 };
    // Keep the open tab in view when the row scrolls (narrow windows).
    el.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }

  $effect(() => {
    void current;
    void place();
  });

  $effect(() => {
    if (!list) return;
    const ro = new ResizeObserver(() => void place());
    ro.observe(list);
    return () => ro.disconnect();
  });
</script>

<svelte:head><title>Settings · Hindsight</title></svelte:head>

<header class="page-head">
  <h1 class="page-title">Settings</h1>
</header>

<div class="settings">
  <div class="tabs" role="tablist" aria-label="Settings" bind:this={list} tabindex="-1" onkeydown={onKey}>
    {#each tabs as t (t.id)}
      <button
        id="tab-{t.id}"
        type="button"
        role="tab"
        class="tab"
        aria-selected={current === t.id}
        aria-controls="panel-{t.id}"
        tabindex={current === t.id ? 0 : -1}
        onclick={() => open(t.id)}
      >
        {t.label}
      </button>
    {/each}
    <span
      class="bar"
      class:ready={bar.ready}
      style:width="{bar.w}px"
      style:transform="translateX({bar.x}px)"
      aria-hidden="true"
    ></span>
  </div>

  <div class="panel" id="panel-{current}" role="tabpanel" aria-labelledby="tab-{current}" tabindex="-1">
    {#key current}
      <div class="panel-in">
        {#if current === 'profile'}
          <ProfileTab />
        {:else if current === 'appearance'}
          <AppearanceTab />
        {:else if current === 'setup'}
          <SetupTab />
        {:else if current === 'connections'}
          <ConnectionsTab />
        {:else if current === 'tracking'}
          <TrackingTab />
        {:else}
          <PrivacyTab />
        {/if}
      </div>
    {/key}
  </div>
</div>

<style>
  .settings {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    max-width: 760px;
  }

  .tabs {
    position: relative;
    display: flex;
    gap: 4px;
    margin-top: calc(var(--s-1) * -1);
    border-bottom: 1px solid var(--line);
    overflow-x: auto;
    scrollbar-width: none;
    outline: none;
  }

  .tabs::-webkit-scrollbar {
    display: none;
  }

  .tab {
    flex-shrink: 0;
    min-height: 44px;
    padding: 0 12px;
    border: 0;
    border-radius: 8px 8px 0 0;
    background: transparent;
    font-size: 15px;
    color: var(--muted);
    transition: color var(--m-out) var(--ease);
  }

  .tab[aria-selected='true'] {
    color: var(--ink);
    font-weight: 600;
  }

  @media (hover: hover) and (pointer: fine) {
    .tab[aria-selected='false']:hover {
      color: var(--ink);
      transition-duration: var(--m-in);
    }
  }

  .tab:focus-visible {
    outline-offset: -2px;
  }

  .bar {
    position: absolute;
    left: 0;
    bottom: -1px;
    height: 2px;
    border-radius: 2px 2px 0 0;
    background: var(--ink);
    pointer-events: none;
  }

  .bar.ready {
    transition: transform 240ms var(--ease);
  }

  .panel {
    outline: none;
  }

  .panel-in {
    animation: panel-in 200ms var(--ease-enter);
  }

  @keyframes panel-in {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .panel-in {
      animation: none;
    }
  }
</style>
