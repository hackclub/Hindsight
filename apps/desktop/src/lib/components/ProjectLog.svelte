<script lang="ts">
  import { tick, untrack, type Snippet } from 'svelte';
  import { formatDuration, formatShortDay } from '#lib/api.ts';
  import { addDays, type LogDay } from '#lib/dashboard.ts';

  // What happened in one project, newest first (days, and the entries in each day):
  // sessions, commits, check-ins, snapshots.
  // Ink marks your effort and commits, accent the check-ins, hatching the agent alone.
  // The days scroll freely inside a window as tall as the card; the chevrons jump to the
  // start of the day they name.
  let { project, log, today, head }: { project: string; log: LogDay[]; today: string; head?: Snippet } = $props();

  const STEP = 7; // days rendered at a time; more join as the scroll nears the end

  let scroller = $state<HTMLDivElement>();
  const dayEls: HTMLLIElement[] = [];
  let shown = $state(STEP);
  /** The day at the top of the window, and whether it's scrolled past its start. */
  let idx = $state(0);
  let mid = $state(false);
  let atTop = $state(true);
  let atEnd = $state(false);

  function measure() {
    const s = scroller;
    if (!s) return;
    const top = s.scrollTop;
    // A day whose heading is within a heading's height of the top counts as the current one,
    // so a free scroll that stops just short of it doesn't leave the chevrons naming it.
    let i = 0;
    for (let k = 0; k < shown; k++) {
      const el = dayEls[k];
      if (el && el.offsetTop <= top + 44) i = k;
      else break;
    }
    idx = i;
    mid = !!dayEls[i] && top > dayEls[i].offsetTop + 4;
    atTop = top <= 4;
    const bottom = top + s.clientHeight;
    if (shown < log.length && bottom > s.scrollHeight - 600) shown = Math.min(log.length, shown + STEP);
    atEnd = shown >= log.length && bottom >= s.scrollHeight - 4;
  }

  // Fresh data for the same project leaves you where you were reading.
  $effect(() => {
    void log;
    requestAnimationFrame(measure);
  });

  // A new project starts at its newest day. Derived, so only another name counts as a change.
  const name = $derived(project);
  $effect(() => {
    void name;
    untrack(() => {
      shown = STEP;
      if (scroller) scroller.scrollTop = 0;
      requestAnimationFrame(measure);
    });
  });

  // The window's height follows the card, so re-measure when it changes.
  $effect(() => {
    if (!scroller) return;
    const ro = new ResizeObserver(() => measure());
    ro.observe(scroller);
    return () => ro.disconnect();
  });

  const prev = $derived(atTop ? null : mid ? idx : Math.max(0, idx - 1));
  const next = $derived(atEnd || idx + 1 >= log.length ? null : idx + 1);

  async function go(target: number | null) {
    if (target === null || !scroller) return;
    if (target >= shown) {
      shown = Math.min(log.length, target + STEP);
      await tick();
    }
    const el = dayEls[target];
    if (!el) return;
    const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
    scroller.scrollTo({ top: el.offsetTop, behavior: reduce ? 'auto' : 'smooth' });
  }

  const dayLabel = (iso: string) =>
    iso === today ? 'Today' : iso === addDays(today, -1) ? 'Yesterday' : formatShortDay(iso);
  const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`;
</script>

{#snippet chevron(dir: 'up' | 'down')}
  <svg class="chev chev-{dir}" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d={dir === 'up' ? 'M4 10l4-4 4 4' : 'M4 6l4 4 4-4'} />
  </svg>
{/snippet}

<div class="card-head">
  {@render head?.()}
</div>

{#if log.length === 0}
  <p class="card-sub">Sessions, commits and check-ins show up here as you work on it.</p>
{:else}
  <div class="viewport">
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="scroller" bind:this={scroller} onscroll={measure} tabindex="0" role="region" aria-label="Recent work, newest day first">
  <ol class="days">
    {#each log.slice(0, shown) as day, d (day.date)}
      <li class="day" bind:this={dayEls[d]}>
        <h3 class="day-head">
          <span>{dayLabel(day.date)}</span>
          <span class="mono day-total">{day.seconds ? formatDuration(day.seconds) : 'nothing counted'}</span>
        </h3>
        <ol class="entries">
          {#each [...day.entries].reverse() as e, i (i)}
            <li class="entry">
              <span class="at mono">{e.at}</span>
              <span class="glyph g-{e.kind}" class:g-away={e.kind === 'session' && !e.counted} aria-hidden="true"></span>
              <span class="body">
                {#if e.kind === 'session' && e.counted}
                  <span class="main"><b class="mono">{formatDuration(e.seconds)}</b> session</span>
                  <span class="sub mono">{e.at}–{e.end}{#if e.prompts} · {plural(e.prompts, 'prompt')}{/if}</span>
                {:else if e.kind === 'session'}
                  <span class="main quiet">Agent ran alone for {formatDuration(e.seconds)}</span>
                  <span class="sub">Not counted: nobody was there</span>
                {:else if e.kind === 'commit'}
                  <span class="main">
                    Commit <code class="mono">{e.commit || 'without a hash'}</code>
                    {#if e.byAgent}<span class="tag">agent</span>{/if}
                  </span>
                  {#if e.added !== null || e.removed !== null}
                    <span class="sub mono"><span class="plus">+{e.added ?? 0}</span> <span>−{e.removed ?? 0}</span></span>
                  {/if}
                {:else if e.kind === 'snapshot'}
                  <span class="main">Snapshot on <b>{e.branch || 'a detached head'}</b></span>
                  <span class="sub mono">{plural(e.files, 'file')} changed{#if e.commit} · {e.commit}{/if}</span>
                {:else if e.text}
                  <span class="main note">{e.text}</span>
                  <span class="sub">{e.kind === 'note' ? 'Note' : 'Check-in'}</span>
                {:else}
                  <span class="main">{e.kind === 'note' ? 'Wrote a note' : 'Answered a check-in'}</span>
                {/if}
              </span>
            </li>
          {/each}
        </ol>
      </li>
    {/each}
  </ol>
    </div>
    <!-- Centred on the pinned day heading, between its date and its total. -->
    <div class="edge-top" class:hidden={prev === null} inert={prev === null}>
      <button type="button" class="jump" onclick={() => go(prev)} aria-label="Back to {dayLabel(log[prev ?? 0].date)}">
        {@render chevron('up')}
        {dayLabel(log[prev ?? 0].date)}
        {#if log[prev ?? 0].seconds}<span class="mono jump-dur">{formatDuration(log[prev ?? 0].seconds)}</span>{/if}
      </button>
    </div>
    <div class="fade" class:hidden={next === null}>
      {#if next !== null}
        <button type="button" class="jump" onclick={() => go(next)} aria-label="On to {dayLabel(log[next].date)}">
          {@render chevron('down')}
          {dayLabel(log[next].date)}
          {#if log[next].seconds}<span class="mono jump-dur">{formatDuration(log[next].seconds)}</span>{/if}
        </button>
      {/if}
    </div>
  </div>
{/if}

<style>
  .days {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }

  /* ---- the scrolling window ---- */

  .viewport {
    position: relative;
    flex: 1 1 0;
    min-height: 240px;
  }

  .scroller {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: thin;
    scrollbar-color: var(--line-strong) transparent;
    padding-bottom: 56px; /* the last day clears the bottom chevron */
  }

  .scroller:focus-visible {
    outline-offset: 4px;
    border-radius: 4px;
  }

  /* The bottom edge fades out under the chevron while there's more below. */
  .fade {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: 72px;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    padding-bottom: 2px;
    background: linear-gradient(to bottom, transparent, var(--surface) 72%);
    pointer-events: none;
    z-index: 3; /* above the sticky day headings and the rail's glyphs */
    transition: opacity var(--m-in) var(--ease);
  }

  .edge-top {
    position: absolute;
    top: 4px;
    left: 0;
    right: 0;
    z-index: 3;
    display: flex;
    justify-content: center;
    pointer-events: none;
    transition: opacity var(--m-in) var(--ease);
  }

  .fade .jump,
  .edge-top .jump {
    pointer-events: auto;
  }

  .hidden {
    opacity: 0;
  }

  .jump {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 34px; /* fits inside a day heading */
    padding: 0 14px 0 10px;
    border: 1px solid var(--line-strong);
    border-radius: 999px;
    background: var(--raised);
    font-size: 13px;
    font-weight: 500;
    white-space: nowrap;
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.05);
    transition:
      opacity var(--m-in) var(--ease),
      transform var(--m-out) var(--ease),
      border-color var(--m-out) var(--ease);
  }

  .jump-dur {
    margin-left: 2px;
    font-size: 12px;
    color: var(--muted);
  }

  .chev {
    width: 16px;
    height: 16px;
    transition: transform var(--m-out) var(--ease);
  }

  @media (hover: hover) and (pointer: fine) {
    .jump:hover {
      transform: translateY(-1px);
      border-color: var(--ink);
      transition-duration: var(--m-in);
    }

    .jump:hover .chev-up {
      transform: translateY(-2px);
      transition-duration: var(--m-in);
    }

    .jump:hover .chev-down {
      transform: translateY(2px);
      transition-duration: var(--m-in);
    }
  }

  .jump:active {
    transform: translateY(1px) scale(0.985);
    transition-duration: var(--m-press);
  }

  /* ---- days ---- */

  .day + .day {
    margin-top: 8px;
  }

  /* Each day's heading stays put while its entries scroll under it. */
  .day-head {
    position: sticky;
    top: 0;
    z-index: 2;
    background: var(--surface);
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 12px;
    padding: 10px 0;
    border-top: 1px solid var(--line);
    font-size: 14px;
    font-weight: 600;
  }

  .day:first-child .day-head {
    border-top-color: transparent;
  }

  .day-total {
    font-size: 13px;
    font-weight: 400;
    color: var(--muted);
  }

  .entries {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .entry {
    position: relative;
    display: grid;
    grid-template-columns: 48px 12px minmax(0, 1fr);
    gap: 0 12px;
    padding: 6px 0 10px;
  }

  /* The rail joining one entry's glyph to the next. */
  .entry:not(:last-child)::before {
    content: '';
    position: absolute;
    left: calc(48px + 12px + 5.5px);
    top: 22px;
    bottom: -6px;
    width: 1px;
    background: var(--line-strong);
  }

  .at {
    font-size: 13px;
    line-height: 20px;
    color: var(--muted);
  }

  .glyph {
    width: 12px;
    height: 12px;
    margin-top: 4px;
    border-radius: 50%;
    position: relative;
    z-index: 1;
  }

  .g-session {
    background: var(--ink);
  }

  .g-away {
    background: repeating-linear-gradient(135deg, var(--hatch) 0 2px, transparent 2px 5px) var(--surface);
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }

  .g-commit {
    background: var(--surface);
    box-shadow: inset 0 0 0 2px var(--ink);
  }

  .g-checkin,
  .g-note {
    background: var(--accent);
  }

  .g-snapshot {
    border-radius: 3px;
    background: var(--surface);
    box-shadow: inset 0 0 0 2px var(--ink);
  }

  .body {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }

  .main {
    font-size: 14px;
    line-height: 20px;
    overflow-wrap: anywhere;
  }

  .main b {
    font-weight: 600;
  }

  .main.quiet {
    color: var(--muted);
  }

  .main.note {
    max-width: 60ch;
  }

  .main.note::before {
    content: '“';
  }

  .main.note::after {
    content: '”';
  }

  code {
    font-size: 13px;
    padding: 1px 6px;
    border-radius: 6px;
    background: var(--raised);
  }

  .tag {
    display: inline-flex;
    align-items: center;
    height: 20px;
    margin-left: 4px;
    padding: 0 7px;
    border-radius: 999px;
    background: var(--accent-tint);
    color: var(--accent);
    font-size: 12px;
    font-weight: 500;
    vertical-align: 1px;
  }

  .sub {
    font-size: 12px;
    color: var(--muted);
  }

  .plus {
    color: var(--ok);
  }

</style>
