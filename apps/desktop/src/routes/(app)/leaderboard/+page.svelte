<script lang="ts">
  import { onMount, tick } from 'svelte';
  import {
    formatDuration,
    formatShortDay,
    getLeaderboard,
    isoDay,
    type Leaderboard,
    type LeaderboardBy,
    type LeaderboardEntry,
    type LeaderboardRange
  } from '#lib/api.ts';
  import { live } from '#lib/live.svelte.ts';
  import {
    amount,
    boardBys,
    boardRange,
    boardRanges,
    drawn,
    effort,
    isBoardBy,
    isBoardRange,
    pageNumbers,
    parts,
    said,
    sampleBoard,
    score
  } from '#lib/leaderboard.ts';
  import { profile } from '#lib/settings/account.svelte.ts';
  import { compactTokens, exact, tokenTotal } from '#lib/usage.ts';

  let range = $state<LeaderboardRange>('7d');
  let by = $state<LeaderboardBy>('time');
  let page = $state(1);
  // The last board stays up while the next one loads, so a switch never blanks the page.
  let board = $state<Leaderboard | null>(null);
  let error = $state<string | null>(null);
  let ready = $state(false);
  const signedOut = $derived(live.inApp && live.loaded && live.status?.logged_in === false);

  let asked = 0;
  // Another page of the list starts at its top, or at your row if that's what led there.
  let turned: 'top' | 'you' | null = null;
  let list = $state<HTMLElement>();
  async function load() {
    const mine = ++asked;
    try {
      const next = live.inApp ? await getLeaderboard(range, by, page) : sampleBoard(range, by, page, !!profile()?.on_leaderboard);
      if (mine !== asked) return; // a later choice is on its way
      board = next;
      error = null;
      if (turned) {
        const you = turned === 'you';
        turned = null;
        await tick();
        if (you) list?.querySelector('.you')?.scrollIntoView({ block: 'center' });
        else list?.scrollIntoView({ block: 'start' });
      }
    } catch (e) {
      if (mine !== asked) return;
      error = String(e);
      // Never the old numbers under the new choice.
      if (board && (turned || board.range !== range || board.by !== by)) board = null;
    }
  }

  // The choice is a per-computer convenience; it may not be stored (private window), which is fine.
  onMount(() => {
    try {
      const r = localStorage.getItem('leaderboard.range');
      const b = localStorage.getItem('leaderboard.by');
      if (isBoardRange(r)) range = r;
      if (isBoardBy(b)) by = b;
    } catch {}
    ready = true;
    const id = setInterval(() => {
      if (live.loaded && !signedOut) void load();
    }, 60_000);
    return () => clearInterval(id);
  });

  $effect(() => {
    void [range, by, page];
    if (ready && live.loaded && !signedOut) void load();
  });

  function keep(key: string, value: string) {
    try {
      localStorage.setItem(`leaderboard.${key}`, value);
    } catch {}
  }

  function setRange(r: LeaderboardRange) {
    range = r;
    page = 1;
    keep('range', r);
  }

  function setBy(b: LeaderboardBy) {
    by = b;
    page = 1;
    keep('by', b);
  }

  function turnTo(n: number, at: 'top' | 'you' = 'top') {
    if (n === board?.page) return;
    page = n;
    turned = at;
  }

  const period = $derived.by(() => {
    const from = new Date(Date.now() - boardRange(range).hours * 3_600_000);
    const day = formatShortDay(isoDay(from));
    if (range !== '24h') return `${day} to now`;
    // A day back isn't midnight, so the hour says which day it is.
    return `${day}, ${from.toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' })} to now`;
  });
  const over = $derived(`last ${boardRange(board?.range ?? range).label}`);

  const me = $derived(board?.me ?? null);
  const mine = $derived(board ? score(board.me, board.by) : 0);
  const peak = $derived(board?.top ?? 1);
  // You're on another page: your row sits past the end that's nearer to it, and leads there.
  const away = $derived<LeaderboardEntry | null>(
    me && me.rank !== null && me.page !== null && me.page !== board?.page ? { ...me, rank: me.rank, you: true } : null
  );

  // Pictures that didn't load give way to the initial.
  let failed = $state<Record<string, boolean>>({});
</script>

<svelte:head><title>Leaderboard · Hindsight</title></svelte:head>

<header class="page-head">
  <div>
    <span class="eyebrow">{period}</span>
    <h1 class="page-title">Leaderboard</h1>
  </div>
  <div class="page-actions">
    <div class="segmented" role="group" aria-label="Rank by">
      {#each boardBys as b (b.id)}
        <button type="button" aria-pressed={by === b.id} onclick={() => setBy(b.id)}>{b.label}</button>
      {/each}
    </div>
    <div class="segmented" role="group" aria-label="Time range">
      {#each boardRanges as r (r.id)}
        <button type="button" aria-pressed={range === r.id} onclick={() => setRange(r.id)}>{r.label}</button>
      {/each}
    </div>
  </div>
</header>

{#snippet near(way: string, n: Leaderboard['me']['ahead'])}
  <div>
    {#if n}
      <dt>{way} #{n.rank} {n.name}</dt>
      <dd class="fact">{amount(board!.by, n.gap)}</dd>
    {:else}
      <dt>{way}</dt>
      <dd class="fact">{mine > 0 ? 'Nobody' : '–'}</dd>
    {/if}
  </div>
{/snippet}

{#snippet eyeOff()}
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49" /><path d="M14.084 14.158a3 3 0 0 1-4.242-4.242" /><path d="M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143" /><path d="m2 2 20 20" /></svg>
{/snippet}

{#snippet row(e: LeaderboardEntry, by: LeaderboardBy, to: number | null = null)}
  <li class="row" class:top={e.rank <= 3} class:you={e.you} aria-current={e.you ? 'true' : undefined}>
    <span class="rank">{e.rank}</span>
    <span class="avatar" aria-hidden="true">
      {#if e.avatar_url && !failed[e.avatar_url]}
        <img src={e.avatar_url} alt="" width="44" height="44" referrerpolicy="no-referrer" decoding="async" onerror={() => (failed[e.avatar_url!] = true)} />
      {:else}
        {e.name.slice(0, 1).toUpperCase()}
      {/if}
    </span>
    <span class="who">
      <span class="name"><span>{e.name}</span>{#if e.you}<span class="tag">You</span>{/if}</span>
      {#if e.name !== e.username}<span class="user">@{e.username}</span>{/if}
    </span>
    <span class="track">
      <span class="bar" style:width="{Math.min(100, (score(e, by) / Math.max(1, peak)) * 100)}%" role="img" aria-label={said(e, by)} title={said(e, by)}>
        {#each drawn(e, by, peak) as p (p.key)}<span class={p.key} style:flex-grow={p.n}></span>{/each}
      </span>
    </span>
    <span class="mono num" class:on={by === 'time'}><span class="visually-hidden">Time </span>{formatDuration(effort(e))}</span>
    <span class="mono num" class:on={by === 'tokens'}><span class="visually-hidden">Tokens </span>{compactTokens(tokenTotal(e.tokens))}</span>
    {#if to}<button type="button" class="jump" aria-label="Go to your place" onclick={() => turnTo(to, 'you')}></button>{/if}
  </li>
{/snippet}

{#if signedOut}
  <section class="card empty" aria-labelledby="out-title">
    <h2 id="out-title" class="card-title card-title--sm">Not signed in</h2>
    <p>Sign in with Hack Club to see the leaderboard and your place on it.</p>
    <a class="btn" href="/settings">Open Settings</a>
  </section>
{:else if !board || !me}
  <p class="not-yet" role="status">{error ? `Couldn’t load the leaderboard: ${error}` : 'Loading the leaderboard…'}</p>
{:else}
  <section class="hero" aria-labelledby="hero-title">
    <div class="total">
      <span class="hero-label" id="hero-title">
        {me.listed || me.rank === null ? 'Your place' : 'Where you’d be'} by {board.by}, {over}
      </span>
      <span class="spot">
        <span class="hero-value">
          {#if me.rank !== null}#{me.rank} <span class="of">of {board.people + (me.listed ? 0 : 1)}</span>{:else}Unranked{/if}
        </span>
        {#if !me.listed}
          <span class="hidden">
            {#if me.on_leaderboard}
              <!-- The switch is on but they aren't listed: a held account, so nothing sends them to it. -->
              <button type="button" class="off" aria-label="Not listed" aria-describedby="off-tip">{@render eyeOff()}</button>
              <span class="tip" id="off-tip" role="tooltip">Only you can see your place.</span>
            {:else}
              <a class="off" href="/settings?tab=privacy" aria-label="Not listed. Open Privacy settings" aria-describedby="off-tip">{@render eyeOff()}</a>
              <span class="tip" id="off-tip" role="tooltip">You’re not on the leaderboard. Only you can see your place.</span>
            {/if}
          </span>
        {/if}
      </span>
      {#if mine > 0}
        <span class="kinds" role="img" aria-label={said(me, board.by)}>
          {#each drawn(me, board.by, mine) as p (p.key)}<span class={p.key} style:flex-grow={p.n}></span>{/each}
        </span>
        <span class="hero-key">
          {#each parts(me, board.by).filter((p) => p.n > 0) as p (p.key)}
            <span><i class={p.key}></i>{p.label} {amount(board.by, p.n)}</span>
          {/each}
        </span>
      {/if}
    </div>

    <dl class="facts">
      <div>
        <dt>Your time</dt>
        <dd class="fact">{formatDuration(effort(me))}</dd>
      </div>
      <div title="{exact(tokenTotal(me.tokens))} tokens">
        <dt>Your tokens</dt>
        <dd class="fact">{compactTokens(tokenTotal(me.tokens))}</dd>
      </div>
      {@render near('Behind', me.ahead)}
      {@render near('Ahead of', me.behind)}
    </dl>
  </section>

  {#if board.rows.length === 0}
    <section class="card empty" aria-labelledby="none-title">
      <h2 id="none-title" class="card-title card-title--sm">Nobody listed for {over.replace('last', 'the last')}</h2>
    </section>
  {:else}
    <section class="card everyone" aria-label="Everyone" bind:this={list}>
      <div class="wrap">
        <div class="cols" aria-hidden="true">
          <span class:on={board.by === 'time'}>Time</span>
          <span class:on={board.by === 'tokens'}>Tokens</span>
        </div>
        {#key `${board.range} ${board.by} ${board.page}`}
          <ol>
            {#if away && me.page! < board.page}
              {@render row(away, board.by, me.page)}
              <li class="gap" aria-hidden="true"></li>
            {/if}
            {#each board.rows as e (e.username)}{@render row(e, board.by)}{/each}
            {#if away && me.page! > board.page}
              <li class="gap" aria-hidden="true"></li>
              {@render row(away, board.by, me.page)}
            {/if}
          </ol>
        {/key}
      </div>
      {#if board.pages > 1}
        {@const at = board.page}
        <nav class="pager" aria-label="Pages">
          <button type="button" aria-label="Previous page" disabled={at === 1} onclick={() => turnTo(at - 1)}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6" /></svg>
          </button>
          {#each pageNumbers(at, board.pages) as n, i (n ?? `gap-${i}`)}
            {#if n}
              <button type="button" aria-label="Page {n}" aria-current={n === at ? 'page' : undefined} onclick={() => turnTo(n)}>{n}</button>
            {:else}
              <span aria-hidden="true">…</span>
            {/if}
          {/each}
          <button type="button" aria-label="Next page" disabled={at === board.pages} onclick={() => turnTo(at + 1)}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m9 18 6-6-6-6" /></svg>
          </button>
        </nav>
      {/if}
    </section>
  {/if}
{/if}

<style>
  /* ---- the dark headline panel, as on Home and Usage ---- */

  .hero {
    --hand: var(--field-ink);
    --tok-cache-read: var(--accent);
    --tok-input: var(--field-ink);
    --tok-cache-write: var(--field-muted);
    --tok-output: color-mix(in oklab, var(--accent) 50%, var(--field-ink));

    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.15fr);
    gap: 40px;
    padding: 32px;
    border-radius: var(--r-card);
    background: var(--field);
    color: var(--field-ink);
  }

  .total {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 10px;
    min-width: 0;
  }

  .hero-label {
    font-size: 14px;
    color: var(--field-muted);
  }

  .hero-value {
    font-size: clamp(48px, 6vw, 76px);
    line-height: 1;
    font-weight: 500;
    letter-spacing: -0.05em;
    font-variant-numeric: tabular-nums;
  }

  .hero-value .of {
    font-size: 20px;
    font-weight: 400;
    letter-spacing: -0.01em;
    color: var(--field-muted);
  }

  /* Not listed: a crossed-out eye beside your place, and what it means when you point at it. */

  .spot {
    position: relative;
    display: flex;
    align-items: center;
    gap: 14px;
  }

  .hidden {
    position: relative;
    display: inline-flex;
  }

  .off {
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: var(--field-line);
    color: var(--field-ink);
  }

  .off svg {
    width: 20px;
    height: 20px;
  }

  .tip {
    position: absolute;
    z-index: 5;
    top: calc(100% + 10px);
    left: 50%;
    width: max-content;
    max-width: 230px;
    padding: 10px 14px;
    border-radius: 10px;
    background: var(--field-ink);
    color: var(--field);
    font-size: 13px;
    line-height: 1.45;
    opacity: 0;
    visibility: hidden;
    transform: translateX(-50%);
    transition: opacity 150ms ease;
    pointer-events: none;
  }

  .off:hover + .tip,
  .off:focus-visible + .tip,
  .off:active + .tip {
    opacity: 1;
    visibility: visible;
  }

  @media (max-width: 640px) {
    .hidden {
      position: static;
    }

    .tip {
      left: 0;
      transform: none;
    }
  }

  .kinds {
    display: flex;
    gap: 2px;
    height: 10px;
    max-width: 440px;
    margin-top: 10px;
  }

  .kinds > span {
    min-width: 3px;
    border-radius: 3px;
  }

  .hero-key {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 18px;
    font-size: 13px;
    color: var(--field-muted);
  }

  .hero-key span {
    display: flex;
    align-items: center;
    gap: 7px;
  }

  .hero-key i {
    width: 10px;
    height: 10px;
    flex-shrink: 0;
    border-radius: 3px;
  }

  .facts {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    margin: 0;
    border-left: 1px solid var(--field-line);
  }

  .facts > div {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 4px;
    min-width: 0;
    padding: 20px 0 20px 28px;
  }

  .facts > div:nth-child(-n + 2) {
    border-bottom: 1px solid var(--field-line);
  }

  .facts dt {
    font-size: 13px;
    color: var(--field-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .facts dd {
    margin: 0;
  }

  .fact {
    font-size: 30px;
    line-height: 1.15;
    font-weight: 500;
    letter-spacing: -0.03em;
    font-variant-numeric: tabular-nums;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* ---- what the bars are made of ---- */

  .hand {
    background: var(--hand, var(--ink));
  }

  .ai {
    background: var(--accent);
  }

  .test {
    background: var(--test);
  }

  .tok-input {
    background: var(--tok-input);
  }

  .tok-output {
    background: var(--tok-output);
  }

  .tok-cache_read {
    background: var(--tok-cache-read);
  }

  .tok-cache_write {
    background: var(--tok-cache-write);
  }

  /* ---- cards ---- */

  .empty {
    align-items: flex-start;
    padding: 32px;
  }

  .empty p {
    max-width: 60ch;
    font-size: 15px;
    color: var(--muted);
  }

  /* ---- everyone ---- */

  /* Rows reach 12px past the card's text on both sides, so your own row's fill has room and
     every picture and number still lines up with the card's text. The top three are a size bigger. */
  .wrap {
    container-type: inline-size;
    min-width: 0;
  }

  ol {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .cols,
  .row {
    display: grid;
    grid-template-columns: 36px 44px minmax(120px, 210px) minmax(0, 1fr) 76px 64px;
    align-items: center;
    column-gap: 12px;
    margin: 0 -12px;
    padding: 0 12px;
  }

  .cols {
    height: 28px;
    font-size: 12px;
    color: var(--muted);
    text-align: right;
  }

  .cols > :first-child {
    grid-column: 5;
  }

  .cols .on {
    color: var(--ink);
  }

  .row {
    position: relative;
    min-height: 52px;
    border-radius: 12px;
  }

  .row.top {
    min-height: 68px;
  }

  .row.top + .row:not(.top) {
    margin-top: 17px;
  }

  .row.top + .row:not(.top)::before {
    content: '';
    position: absolute;
    top: -9px;
    left: 12px;
    right: 12px;
    height: 1px;
    background: var(--line);
  }

  .row.you {
    background: color-mix(in oklab, var(--accent) 11%, var(--raised));
  }

  /* Your row on a page that isn't yours: all of it leads to the one that is. */
  .jump {
    position: absolute;
    inset: 0;
    padding: 0;
    border: 0;
    border-radius: inherit;
    background: transparent;
  }

  .everyone {
    scroll-margin-top: 24px;
  }

  @media (max-width: 860px) {
    .everyone {
      scroll-margin-top: 136px;
    }
  }

  .pager {
    display: flex;
    justify-content: center;
    gap: 2px;
    margin-top: 16px;
  }

  .pager > * {
    display: grid;
    place-items: center;
    min-width: 36px;
    height: 36px;
    padding: 0 6px;
    border: 0;
    border-radius: 9px;
    background: transparent;
    font-size: 14px;
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .pager svg {
    width: 18px;
    height: 18px;
  }

  .pager [aria-current] {
    background: var(--raised);
    font-weight: 600;
    color: var(--ink);
  }

  .pager :disabled {
    opacity: 0.35;
  }

  @media (hover: hover) and (pointer: fine) {
    .pager button:not(:disabled):hover {
      color: var(--ink);
    }
  }

  @media (max-width: 480px) {
    .pager {
      gap: 0;
    }

    .pager > * {
      min-width: 32px;
      height: 40px;
      padding: 0 2px;
    }
  }

  .gap {
    height: 1px;
    margin: 12px 0;
    background: var(--line);
  }

  .rank {
    font-size: 15px;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .top .rank {
    font-size: 28px;
    line-height: 1;
    font-weight: 500;
    letter-spacing: -0.04em;
    color: var(--ink);
  }

  .avatar {
    justify-self: center;
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    overflow: hidden;
    border-radius: 50%;
    background: var(--ink);
    color: var(--bg);
    font-size: 13px;
    font-weight: 600;
  }

  .top .avatar {
    width: 44px;
    height: 44px;
    font-size: 17px;
  }

  .avatar img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .who {
    display: flex;
    flex-direction: column;
    min-width: 0;
    line-height: 1.35;
  }

  .name {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    font-size: 14px;
    font-weight: 600;
  }

  .top .name {
    font-size: 16px;
    letter-spacing: -0.01em;
  }

  .name > span:first-child,
  .user {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .user {
    font-size: 12px;
    color: var(--muted);
  }

  .tag {
    flex: none;
    padding: 0 7px;
    border-radius: 999px;
    background: var(--accent);
    font-size: 11px;
    line-height: 18px;
    letter-spacing: 0;
    color: #ffffff;
  }

  .track {
    display: flex;
  }

  .bar {
    display: flex;
    gap: 2px;
    height: 10px;
    min-width: 4px;
    transform-origin: 0 50%;
    animation: grow 700ms var(--ease-enter) both;
  }

  @keyframes grow {
    from {
      transform: scaleX(0);
    }
  }

  .top .bar {
    height: 16px;
  }

  .bar > span {
    min-width: 2px;
    border-radius: 2px;
  }

  .bar > span:first-child {
    border-radius: 4px 2px 2px 4px;
  }

  .bar > span:last-child {
    border-radius: 2px 4px 4px 2px;
  }

  .bar > span:only-child {
    border-radius: 4px;
  }

  .num {
    font-size: 13px;
    text-align: right;
    white-space: nowrap;
    color: var(--muted);
  }

  .num.on {
    font-size: 14px;
    color: var(--ink);
  }

  .you .rank,
  .you .num {
    color: var(--ink);
  }

  /* Narrow: only the number that ranks, then the bar under the name. */
  @container (max-width: 640px) {
    .cols {
      display: none;
    }

    .row,
    .row.top {
      grid-template-columns: 32px 44px minmax(0, 1fr) auto;
      row-gap: 8px;
      padding-block: 10px;
    }

    .num:not(.on) {
      display: none;
    }

    .track {
      grid-area: 2 / 3 / 3 / 5;
    }

    .bar,
    .top .bar {
      height: 8px;
    }
  }

  @media (max-width: 1080px) {
    .hero {
      grid-template-columns: minmax(0, 1fr);
    }

    .facts {
      border-left: 0;
      border-top: 1px solid var(--field-line);
    }

    .facts > div {
      padding: 18px 16px 18px 0;
    }
  }

  @media (max-width: 640px) {
    .page-title {
      font-size: 34px;
    }

    .page-actions,
    .page-actions .segmented {
      width: 100%;
    }

    .page-actions .segmented button {
      flex: 1;
      padding: 0 8px;
    }

    .hero {
      padding: 24px 20px;
      gap: 24px;
    }

    .fact {
      font-size: 24px;
    }

    .card,
    .empty {
      padding: 20px;
    }
  }
</style>
