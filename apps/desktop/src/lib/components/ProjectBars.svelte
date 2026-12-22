<script lang="ts" module>
  export interface BarRow {
    name: string | null;
    hand: number;
    ai: number;
    test: number;
  }
</script>

<script lang="ts">
  import { effort, formatDuration, splitWords } from '#lib/api.ts';
  import { projectHref } from '#lib/dashboard.ts';

  // Effort per project, longest first: Hands-on (ink), Watching (accent), then Testing (its pale step).
  // Bars share one scale, so lengths compare across rows. A real project's row opens its page.
  // Past the limit, the last row shown fades out under a pill that opens the full list.
  let { rows, limit = 6 }: { rows: BarRow[]; limit?: number } = $props();

  const sorted = $derived(
    [...rows].filter((r) => effort(r) > 0).sort((a, b) => effort(b) - effort(a))
  );
  const overflow = $derived(sorted.length > limit);
  const shown = $derived(sorted.slice(0, limit));
  const linkable = (r: BarRow) => !!r.name && r.name !== 'No project';
  const max = $derived(Math.max(1, ...shown.map(effort)));

  let active = $state<number | null>(null);
</script>

{#if shown.length === 0}
  <p class="empty">No effort yet. Projects show up here as you work.</p>
{:else}
  <div class="list">
  <ul class="bars">
    {#each shown as r, i (r.name ?? i)}
      {@const total = effort(r)}
      {@const share = Math.round((r.hand / total) * 100)}
      {@const peek = overflow && i === shown.length - 1}
      <li
        class:dim={active !== null && active !== i}
        inert={peek}
        aria-hidden={peek || undefined}
        class:linked={linkable(r)}
        onpointerenter={() => (active = i)}
        onpointerleave={() => (active = null)}
      >
        <span class="name">
          {#if linkable(r) && r.name}
            <a class="title" href={projectHref(r.name)}>{r.name}</a>
          {:else}
            <span class="title" class:none={!r.name || r.name === 'No project'}>{r.name ?? 'No project'}</span>
          {/if}
          <span class="share">{share}% hands-on</span>
        </span>
        <span class="track">
          <span
            class="bar"
            style:width="{(total / max) * 100}%"
            role="img"
            aria-label="{splitWords(r)}"
          >
            {#if r.hand > 0}<span class="hand" style:flex-grow={r.hand} title="Hands-on: {formatDuration(r.hand)}"></span>{/if}
            {#if r.ai > 0}<span class="ai" style:flex-grow={r.ai} title="Watching: {formatDuration(r.ai)}"></span>{/if}
            {#if r.test > 0}<span class="test" style:flex-grow={r.test} title="Testing: {formatDuration(r.test)}"></span>{/if}
          </span>
        </span>
        <span class="mono dur">{formatDuration(total)}</span>
      </li>
    {/each}
  </ul>
    {#if overflow}
      <div class="fade">
        <a class="pill" href="/projects">
          Show all
          <svg class="chev" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 3.5 10.5 8 6 12.5" /></svg>
        </a>
      </div>
    {/if}
  </div>
{/if}

<style>
  .list {
    position: relative;
  }

  .bars {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  li {
    display: grid;
    grid-template-columns: minmax(96px, 150px) minmax(0, 1fr) 64px;
    align-items: center;
    gap: 16px;
    min-height: 48px;
    transition: opacity var(--m-in) var(--ease);
  }

  .dim {
    opacity: 0.4;
  }

  .name {
    display: flex;
    flex-direction: column;
    min-width: 0;
    line-height: 1.3;
  }

  .title {
    font-size: 14px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .title.none {
    font-weight: 500;
    color: var(--muted);
  }

  /* A project's whole row opens its page: the name's link stretches over it. */
  li.linked {
    position: relative;
  }

  a.title {
    color: var(--ink);
    text-decoration: underline;
    text-decoration-color: transparent;
    text-underline-offset: 3px;
    transition: text-decoration-color var(--m-out) var(--ease);
  }

  a.title::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: var(--r-control);
  }

  a.title:focus-visible {
    outline: none;
  }

  a.title:focus-visible::after {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  @media (hover: hover) and (pointer: fine) {
    li.linked:hover a.title {
      color: var(--ink);
      text-decoration-color: currentColor;
      transition-duration: var(--m-in);
    }
  }

  .share {
    font-size: 12px;
    color: var(--muted);
  }

  .track {
    display: flex;
    height: 22px;
  }

  .bar {
    display: flex;
    gap: 2px;
    min-width: 6px;
  }

  .bar > span {
    min-width: 3px;
    border-radius: 2px;
  }

  .bar > span:first-child {
    border-radius: var(--r-bar) 2px 2px var(--r-bar);
  }

  .bar > span:last-child {
    border-radius: 2px var(--r-bar) var(--r-bar) 2px;
  }

  .bar > span:only-child {
    border-radius: var(--r-bar);
  }

  .hand {
    background: var(--ink);
  }

  .ai {
    background: var(--accent);
  }

  .test {
    background: var(--test);
  }

  .dur {
    font-size: 13px;
    text-align: right;
  }

  /* The last row shown fades out under the pill while more projects sit past it. */
  .fade {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: 84px;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    padding-bottom: 7px; /* centres the pill on the faded row */
    background: linear-gradient(to bottom, transparent, var(--surface) 70%);
    pointer-events: none;
  }

  .pill {
    pointer-events: auto;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-height: 34px;
    padding: 0 10px 0 14px;
    border: 1px solid var(--line-strong);
    border-radius: 999px;
    background: var(--raised);
    color: var(--ink);
    font-size: 13px;
    font-weight: 500;
    text-decoration: none;
    white-space: nowrap;
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.05);
    transition:
      transform var(--m-out) var(--ease),
      border-color var(--m-out) var(--ease);
  }

  .pill:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  .chev {
    width: 16px;
    height: 16px;
    transition: transform var(--m-out) var(--ease);
  }

  @media (hover: hover) and (pointer: fine) {
    .pill:hover {
      transform: translateY(-1px);
      border-color: var(--ink);
      transition-duration: var(--m-in);
    }

    .pill:hover .chev {
      transform: translateX(2px);
      transition-duration: var(--m-in);
    }
  }

  .pill:active {
    transform: translateY(1px) scale(0.985);
    transition-duration: var(--m-press);
  }

  .empty {
    font-size: 14px;
    color: var(--muted);
    padding: 16px 0;
  }

  @media (max-width: 520px) {
    li {
      grid-template-columns: minmax(0, 1fr) 64px;
      gap: 6px 12px;
      padding-bottom: 10px;
    }

    .track {
      grid-column: 1 / -1;
      grid-row: 2;
    }
  }
</style>
