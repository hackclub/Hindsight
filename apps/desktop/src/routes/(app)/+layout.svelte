<script lang="ts">
  import { onMount } from 'svelte';
  import { afterNavigate } from '$app/navigation';
  import { page } from '$app/state';
  import { dashboard, displayName, live, startPolling } from '#lib/live.svelte.ts';
  import { inTauri } from '#lib/api.ts';
  import { streaks } from '#lib/dashboard.ts';
  import { loadStartup } from '#lib/startup.svelte.ts';
  import StartupPrompt from '#lib/components/StartupPrompt.svelte';
  import StreakFlame, { flameLit } from '#lib/components/StreakFlame.svelte';
  import TitleBar from '#lib/components/TitleBar.svelte';

  let { children } = $props();

  // Each tab's icon, left of its name: Lucide's house, calendar-days, folder-git-2,
  // chart-column-stacked, trophy, scroll-text and camera (lucide.dev, v1.82.0, ISC licence), the same
  // as the web dashboard's sidebar.
  const nav = [
    { href: '/', label: 'Home', icon: '<path d="M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8"/><path d="M3 10a2 2 0 0 1 .709-1.528l7-6a2 2 0 0 1 2.582 0l7 6A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>' },
    { href: '/today', label: 'Today', icon: '<path d="M8 2v3"/><path d="M16 2v3"/><rect x="3" y="3" width="18" height="18" rx="2"/><path d="M3 9h18"/><path d="M8 13h.01"/><path d="M12 13h.01"/><path d="M16 13h.01"/><path d="M8 17h.01"/><path d="M12 17h.01"/><path d="M16 17h.01"/>' },
    { href: '/projects', label: 'Projects', icon: '<path d="M18 19a5 5 0 0 1-5-5v8"/><path d="M9 20H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v5"/><circle cx="13" cy="12" r="2"/><circle cx="20" cy="19" r="2"/>' },
    { href: '/usage', label: 'Usage', icon: '<path d="M11 13H7"/><path d="M19 9h-4"/><path d="M3 3v16a2 2 0 0 0 2 2h16"/><rect x="15" y="5" width="4" height="12" rx="1"/><rect x="7" y="8" width="4" height="9" rx="1"/>' },
    { href: '/leaderboard', label: 'Leaderboard', icon: '<path d="M10 14.66V17a1 1 0 0 1-1 1 2 2 0 0 0-2 2v2"/><path d="M14 14.66V17a1 1 0 0 0 1 1 2 2 0 0 1 2 2v2"/><path d="M17.916 10H19.5A2.5 2.5 0 0 0 22 7.5V5a1 1 0 0 0-1-1h-3"/><path d="M4 22h16"/><path d="M6 9a6 6 0 0 0 12 0V3a1 1 0 0 0-1-1H7a1 1 0 0 0-1 1z"/><path d="M6.084 10H4.5A2.5 2.5 0 0 1 2 7.5V5a1 1 0 0 1 1-1h3"/>' },
    { href: '/recaps', label: 'Recaps', icon: '<path d="M15 12h-5"/><path d="M15 8h-5"/><path d="M19 17V5a2 2 0 0 0-2-2H4"/><path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3"/>' },
    { href: '/snapshots', label: 'Snapshots', icon: '<path d="M13.997 4a2 2 0 0 1 1.76 1.05l.486.9A2 2 0 0 0 18.003 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2h1.997a2 2 0 0 0 1.759-1.048l.489-.904A2 2 0 0 1 10.004 4z"/><circle cx="12" cy="13" r="3"/>' }
  ];

  const running = $derived(live.loaded && !live.error);
  // Browser preview shows a sample profile; the app shows who this computer is signed in as.
  const name = $derived(live.inApp ? displayName() : 'Orpheus');
  const picture = $derived(live.inApp ? (live.profile?.avatar_url ?? null) : null);
  let pictureFailed = $state(false);
  $effect(() => {
    void picture;
    pictureFailed = false; // a new picture gets a fresh try
  });
  const signedIn = $derived(live.inApp ? !!live.status?.logged_in : true);
  // Only a problem earns a line under the name; when all is well the name stands alone.
  const subline = $derived(
    !live.loaded ? null : !running ? 'Tracker not running' : signedIn ? null : 'Not signed in'
  );
  // The streak beside the name: the same count as Home's Habits card, taken straight from the
  // daemon's days rather than building the whole dashboard. Null until the history loads.
  const streak = $derived.by(() => {
    const days = live.inApp ? live.history?.days : dashboard()?.activity;
    return days ? streaks(days).current : null;
  });
  const streakLabel = $derived(`${streak} day${streak === 1 ? '' : 's'} in a row`);
  const onSettings = $derived(page.url.pathname === '/settings');
  // The app window has no native frame, so it draws its own title bar.
  const framed = inTauri();
  // Linux leaves a frameless window's corners square, so the window there is transparent
  // (lib.rs) and the frame rounds itself, except when maximized.
  const rounded = framed && /Linux/i.test(navigator.userAgent);
  let maximized = $state(false);

  // A section's own pages (a project under Projects) keep its nav item current.
  const current = (href: string) =>
    page.url.pathname === href || (href !== '/' && page.url.pathname.startsWith(`${href}/`));

  // The shell scrolls, not the window, so a new page starts at its top by hand.
  let shell = $state<HTMLDivElement>();
  afterNavigate(({ type }) => {
    if (type !== 'popstate' && type !== 'enter') shell?.scrollTo({ top: 0 });
  });

  onMount(() => {
    if (rounded) document.documentElement.classList.add('transparent-window');
    void loadStartup();
    return startPolling();
  });
</script>

<svelte:window onfocus={() => void loadStartup()} />

<div class="frame" class:framed class:rounded={rounded && !maximized}>
{#if framed}
  <TitleBar bind:maximized />
{/if}
<div class="shell" bind:this={shell}>
  <aside class="side-col">
  <div class="side">
    <a class="brand" href="/">
      <img src="/byte/byte-wave.png" alt="" width="38" height="36" draggable="false" />
      <span>Hindsight</span>
    </a>

    <nav aria-label="Main">
      {#each nav as item (item.href)}
        <a href={item.href} aria-current={current(item.href) ? 'page' : undefined}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{@html item.icon}</svg>
          {item.label}
        </a>
      {/each}
    </nav>

    <div class="foot">
    <StartupPrompt />
    <div class="profile">
      <span class="avatar" aria-hidden="true">
        {#if picture && !pictureFailed}
          <img src={picture} alt="" width="36" height="36" referrerpolicy="no-referrer" onerror={() => (pictureFailed = true)} />
        {:else if name}
          {name.slice(0, 1).toUpperCase()}
        {:else}
          <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6"><circle cx="10" cy="7.5" r="3.2" /><path d="M3.8 17c.9-3 3.3-4.6 6.2-4.6s5.3 1.6 6.2 4.6" stroke-linecap="round" /></svg>
        {/if}
      </span>
      <span class="who">
        <span class="name-row">
          <span class="name">{name ?? (signedIn ? 'Signed in' : 'Not signed in')}</span>
          {#if streak !== null}
            <!-- The flame alone: with the count too, even a short name gets cut off here. The
                 count is on hover and in Home's Habits card. Under 3 days the Ember stays,
                 unlit. -->
            <span class="streak" class:streak--out={!flameLit(streak)} role="img" aria-label={streakLabel} title={streakLabel}>
              <StreakFlame days={streak} />
            </span>
          {/if}
        </span>
        {#if subline}
          <span class="sub" role="status">
            <span class="dot" class:dot--off={!running} class:dot--idle={running && !signedIn}></span>
            {subline}
          </span>
        {/if}
      </span>
      <a class="icon-btn gear" href="/settings" aria-label="Settings" aria-current={onSettings ? 'page' : undefined}>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915" /><circle cx="12" cy="12" r="3" /></svg>
      </a>
    </div>
    </div>
  </div>
  </aside>

  <main class="main">
    <div class="content">
      {@render children()}
    </div>
  </main>
</div>
</div>

<style>
  .frame {
    --titlebar-h: 0px;
    height: 100vh;
    display: flex;
    flex-direction: column;
  }

  .frame.framed {
    --titlebar-h: 40px;
  }

  .frame.rounded {
    position: relative;
    overflow: hidden;
    border-radius: var(--r-window);
    background: var(--bg);
  }

  /* A hairline edge, so the window doesn't melt into a light desktop. */
  .frame.rounded::after {
    content: '';
    position: absolute;
    inset: 0;
    z-index: 1000;
    border: 1px solid var(--line-strong);
    border-radius: inherit;
    pointer-events: none;
  }

  /* The shell scrolls, not the page, so the scrollbar starts below the title bar. */
  .shell {
    /* Contains absolutely positioned descendants (e.g. .visually-hidden labels); without it
       they resolve against the page and stretch it, giving the page a second scrollbar. */
    position: relative;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: grid;
    grid-template-columns: 240px minmax(0, 1fr);
  }

  /* ---- sidebar ---- */

  .side-col {
    border-right: 1px solid var(--line);
  }

  .side {
    position: sticky;
    top: 0;
    height: calc(100vh - var(--titlebar-h));
    overflow-y: auto; /* a short window */
    scrollbar-width: none;
    padding: 28px 20px;
    display: flex;
    flex-direction: column;
    gap: 28px;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 8px;
    color: var(--ink);
    text-decoration: none;
  }

  .brand img {
    width: 38px;
    height: auto;
  }

  .brand span {
    font-size: 20px;
    font-weight: 600;
    letter-spacing: -0.03em;
  }

  nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  nav a {
    display: flex;
    align-items: center;
    min-height: 44px;
    padding: 0 12px;
    border-radius: var(--r-control);
    font-size: 15px;
    color: var(--muted);
    text-decoration: none;
    transition:
      background-color var(--m-out) var(--ease),
      color var(--m-out) var(--ease);
  }

  nav a svg {
    width: 18px;
    height: 18px;
    margin-right: 10px;
    flex-shrink: 0;
  }

  nav a[aria-current='page'] {
    background: var(--surface);
    color: var(--ink);
    font-weight: 600;
  }

  @media (hover: hover) and (pointer: fine) {
    nav a:not([aria-current='page']):hover {
      color: var(--ink);
      background: color-mix(in srgb, var(--surface) 55%, transparent);
    }
  }

  .foot {
    margin-top: auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .profile {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 10px 10px 12px;
    border-radius: 14px;
    background: var(--surface);
  }

  .avatar {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    flex-shrink: 0;
    border-radius: 50%;
    background: var(--ink);
    color: var(--bg);
    font-size: 15px;
    font-weight: 600;
  }

  .avatar img {
    width: 100%;
    height: 100%;
    border-radius: 50%;
    object-fit: cover;
  }

  .avatar svg {
    width: 20px;
    height: 20px;
  }

  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  /* The flame, cut to its own outline (StreakFlame), centres on the name. */
  .name-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .name {
    min-width: 0;
    font-size: 14px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* The name gives way first: the flame never shrinks. */
  .streak {
    display: flex;
    flex-shrink: 0;
    color: var(--accent);
  }

  .streak--out {
    color: var(--muted);
  }

  .sub {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 13px;
    color: var(--muted);
  }

  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--ok);
    flex-shrink: 0;
  }

  .dot--idle {
    background: var(--faint);
  }

  .dot--off {
    background: var(--off);
  }

  .gear {
    width: 36px;
    height: 36px;
    flex-shrink: 0;
  }

  .gear svg {
    width: 20px;
    height: 20px;
  }

  .gear[aria-current='page'] {
    background: var(--raised);
    color: var(--ink);
  }

  /* ---- content ---- */

  .main {
    min-width: 0;
    padding: 32px 40px 48px;
  }

  /* Under the title bar the strip itself gives the top breathing room. */
  @media (min-width: 861px) {
    .framed .side,
    .framed .main {
      padding-top: 12px;
    }
  }

  @media (max-width: 860px) {
    .framed .side {
      padding-top: 4px;
    }
  }

  .content {
    max-width: 1120px;
    margin: 0 auto;
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
  }

  /* Narrow windows: the sidebar becomes a top bar with a scrolling tab row. */
  @media (max-width: 860px) {
    .shell {
      grid-template-columns: minmax(0, 1fr);
    }

    .side-col {
      border-right: 0;
      border-bottom: 1px solid var(--line);
    }

    .side {
      position: static;
      height: auto;
      overflow: visible;
      padding: 16px 16px 0;
      gap: 12px;
    }

    .brand {
      padding: 0;
    }

    nav {
      flex-direction: row;
      gap: 4px;
      margin: 0 -16px;
      padding: 0 16px 12px;
      overflow-x: auto;
      scrollbar-width: none;
    }

    nav a {
      flex-shrink: 0;
      min-height: 40px;
    }

    .side {
      position: relative;
    }

    .profile {
      position: absolute;
      top: 12px;
      right: 16px;
      padding: 4px;
      gap: 4px;
    }

    .who {
      display: none;
    }

    .avatar {
      width: 32px;
      height: 32px;
      font-size: 14px;
    }

    .main {
      padding: 24px 24px 40px;
    }
  }

  @media (max-width: 640px) {
    .main {
      padding: 20px 16px 32px;
    }
  }
</style>
