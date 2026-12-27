<script lang="ts">
  import { clockMinutes, formatDuration } from '#lib/api.ts';
  import type { Marker, Session } from '#lib/mock.ts';
  import { scrollWindow } from '#lib/scrollWindow.ts';

  let {
    sessions,
    markers = [],
    now = null
  }: { sessions: Session[]; markers?: Marker[]; now?: string | null } = $props();

  // Hovering a block highlights its row in the list, and the other way round.
  let active = $state<number | null>(null);

  // The list scrolls inside a window; pointing at a block brings its row into view there
  // (the window only, never the page).
  let win = $state<HTMLElement>();
  function reveal(i: number) {
    const li = win?.querySelector<HTMLElement>(`li[data-i="${i}"]`);
    if (!win || !li) return;
    const top = li.offsetTop - win.offsetTop;
    const bottom = top + li.offsetHeight;
    if (top < win.scrollTop) win.scrollTop = top;
    else if (bottom > win.scrollTop + win.clientHeight) win.scrollTop = bottom - win.clientHeight;
  }

  const span = $derived.by(() => {
    const starts = sessions.map((s) => clockMinutes(s.start));
    const ends = sessions.map((s) => clockMinutes(s.end));
    if (now) ends.push(clockMinutes(now));
    const first = Math.floor(Math.min(...starts) / 60);
    // At least six hours and some room after the last thing, but never past midnight.
    const last = Math.min(24, Math.max(first + 6, Math.ceil(Math.max(...ends) / 60) + 1));
    return { first, last, minutes: (last - first) * 60 };
  });

  const hours = $derived(Array.from({ length: span.last - span.first + 1 }, (_, i) => span.first + i));

  /** Minutes after midnight -> percent across the track. */
  const x = (min: number) => ((min - span.first * 60) / span.minutes) * 100;

  const blocks = $derived(
    sessions.map((s) => {
      const a = clockMinutes(s.start);
      const b = clockMinutes(s.end);
      return { ...s, left: x(a), width: x(b) - x(a), seconds: s.seconds ?? (b - a) * 60 };
    })
  );

  const counted = $derived(blocks.filter((b) => b.counted).reduce((t, b) => t + b.seconds, 0));
  const nowX = $derived(now ? x(clockMinutes(now)) : null);
</script>

<div class="timeline">
  <div class="legend" aria-hidden="true">
    <span><i class="key key--counted"></i>Effort</span>
    <span><i class="key key--away hatched"></i>Unattended, not counted</span>
    <span><i class="key key--checkin"></i>Check-in</span>
    <span><i class="key key--commit"></i>Commit</span>
  </div>

  <div class="plot">
    <div class="axis mono" aria-hidden="true">
      {#each hours as h, i (h)}
        <span
          class:odd={i % 2 === 1}
          class:first={i === 0}
          class:last={i === hours.length - 1}
          style:left="{(i / (hours.length - 1)) * 100}%">{String(h).padStart(2, '0')}</span
        >
      {/each}
    </div>

    <div
      class="track"
      role="img"
      aria-label="{formatDuration(counted)} counted between {sessions[0]?.start} and {sessions.at(-1)?.end}. Details in the list below."
    >
      <div class="lane">
      {#each hours as h, i (h)}
        <span class="grid" style:left="{(i / (hours.length - 1)) * 100}%" aria-hidden="true"></span>
      {/each}
      {#each blocks as b, i (i)}
        <span
          class="block"
          class:block--counted={b.counted}
          class:hatched={!b.counted}
          class:is-active={active === i}
          style:left="{b.left}%"
          style:width="calc({b.width}% - 2px)"
          onpointerenter={() => {
            active = i;
            reveal(i);
          }}
          onpointerleave={() => (active = null)}
          aria-hidden="true"
        >
          {#if b.counted && b.width > 7}<span class="block-label mono">{formatDuration(b.seconds)}</span>{/if}
        </span>
      {/each}

      {#if nowX !== null && nowX <= 100}
        <span class="now" style:left="{nowX}%" aria-hidden="true"></span>
      {/if}
      </div>
    </div>

    <div class="rail" aria-hidden="true">
      {#each markers as m, i (i)}
        <span class="mark mark--{m.kind}" style:left="{x(clockMinutes(m.at))}%" title="{m.at} · {m.label}"></span>
      {/each}
    </div>
  </div>

  <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling region must be reachable by keyboard) -->
  <div class="window" role="region" aria-label="Sessions today" tabindex="0" bind:this={win} use:scrollWindow>
  <ol class="sessions">
    <!-- Newest first; each row keeps its block's index, so pointing at either pairs them. -->
    {#each [...blocks.keys()].reverse() as i (i)}
      {@const b = blocks[i]}
      <li
        data-i={i}
        class:is-active={active === i}
        class:away={!b.counted}
        onpointerenter={() => (active = i)}
        onpointerleave={() => (active = null)}
      >
        <i class="chip" class:chip--counted={b.counted} class:hatched={!b.counted} aria-hidden="true"></i>
        <span class="when mono">{b.start}–{b.end}</span>
        <span class="what" title={b.counted ? b.task : undefined}>{b.counted ? b.task : 'Unattended, you were away'}</span>
        <span class="project" title={b.project ?? undefined}>{b.project ?? 'No project'}</span>
        <span class="dur mono">
          {formatDuration(b.seconds)}{#if !b.counted}<span class="visually-hidden">, not counted</span>{/if}
        </span>
      </li>
    {/each}
  </ol>
  </div>
</div>

<style>
  .timeline {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    gap: var(--s-4);
  }

  /* ---- legend ---- */

  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 16px;
    font-size: 13px;
    color: var(--muted);
  }

  .legend span {
    display: inline-flex;
    align-items: center;
    gap: 7px;
  }

  .key {
    display: inline-block;
    flex-shrink: 0;
  }

  .key--counted,
  .key--away {
    width: 18px;
    height: 10px;
    border-radius: 3px;
  }

  .key--counted {
    background: var(--accent);
  }

  .key--away {
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }

  .key--checkin {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    background: var(--accent);
  }

  .key--commit {
    width: 8px;
    height: 8px;
    background: var(--ink);
    transform: rotate(45deg);
  }

  /* ---- plot ---- */

  .plot {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .axis {
    position: relative;
    height: 16px;
    margin: 0 10px;
    font-size: 11px;
    color: var(--muted);
  }

  .axis span {
    position: absolute;
    top: 0;
    transform: translateX(-50%);
  }

  .axis .first {
    transform: none;
  }

  .axis .last {
    transform: translateX(-100%);
  }

  .track {
    position: relative;
    height: 52px;
    border-radius: var(--r-control);
    background: var(--raised);
  }

  .lane {
    position: absolute;
    inset: 0 10px;
  }

  .grid {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--grid);
  }

  .block {
    position: absolute;
    top: 10px;
    height: 32px;
    /* 1px in from each side: a 2px surface gap between neighbours */
    transform: translateX(1px);
    border-radius: var(--r-bar);
    display: flex;
    align-items: center;
    justify-content: center;
    overflow: hidden;
    transition: box-shadow var(--m-out) var(--ease);
  }

  .block--counted {
    background: var(--accent);
  }

  .block.hatched {
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }

  .block.is-active {
    box-shadow:
      0 0 0 2px var(--raised),
      0 0 0 4px var(--ink);
  }

  .block-label {
    font-size: 11px;
    color: var(--accent-ink);
    white-space: nowrap;
  }

  .now {
    position: absolute;
    top: 4px;
    bottom: 4px;
    width: 2px;
    margin-left: -1px;
    border-radius: 1px;
    background: var(--ink);
  }

  .now::before {
    content: '';
    position: absolute;
    top: -3px;
    left: -2px;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--ink);
  }

  .rail {
    position: relative;
    height: 12px;
    margin: 0 10px;
  }

  .mark {
    position: absolute;
    top: 2px;
  }

  .mark--checkin {
    width: 9px;
    height: 9px;
    margin-left: -4.5px;
    border-radius: 50%;
    background: var(--accent);
  }

  .mark--commit {
    top: 2.5px;
    width: 8px;
    height: 8px;
    margin-left: -4px;
    background: var(--ink);
    transform: rotate(45deg);
  }

  /* ---- session list ---- */

  /* A long day scrolls inside its own window (about eight rows) instead of stretching the page. */
  .window {
    /* Contains the absolutely positioned .visually-hidden labels inside the rows; otherwise they
       resolve against the shell and, with this window scrolled, stretch the whole app. */
    position: relative;
    max-height: 372px;
    margin: 0 -10px;
    padding: 0 10px;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: thin;
    scrollbar-color: var(--line-strong) transparent;
  }

  .window:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: var(--r-control);
  }

  .sessions {
    list-style: none;
    margin: 0;
    padding: 0;
    border-top: 1px solid var(--line);
  }

  .sessions li {
    display: grid;
    grid-template-columns: 10px 104px minmax(0, 1fr) auto 64px;
    align-items: center;
    gap: 12px;
    min-height: 44px;
    padding: 0 10px;
    margin: 0 -10px;
    border-radius: var(--r-control);
    font-size: 14px;
    transition: background-color var(--m-out) var(--ease);
  }

  .sessions li + li {
    box-shadow: inset 0 1px 0 var(--line);
  }

  .sessions li.is-active {
    background: var(--raised);
    box-shadow: none;
  }

  .sessions li.is-active + li {
    box-shadow: none;
  }

  .chip {
    width: 10px;
    height: 10px;
    border-radius: 3px;
  }

  .chip--counted {
    background: var(--accent);
  }

  .chip.hatched {
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }

  .when {
    font-size: 13px;
    color: var(--muted);
  }

  .what {
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .away .what,
  .away .dur {
    color: var(--muted);
    font-weight: 400;
  }

  .project {
    max-width: 16ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 13px;
    color: var(--muted);
  }

  .dur {
    font-size: 13px;
    text-align: right;
  }

  @container (max-width: 560px) {
    .axis .odd {
      visibility: hidden;
    }

    .sessions li {
      grid-template-columns: 10px 96px minmax(0, 1fr) 56px;
    }

    .project {
      display: none;
    }
  }
</style>
