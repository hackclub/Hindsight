<script lang="ts">
  import { formatDuration, localDate, percentWords } from '#lib/api.ts';
  import { addDays, projectHref } from '#lib/dashboard.ts';
  import type { Project } from '#lib/mock.ts';

  interface Group {
    label: string;
    items: Project[];
  }

  /** `end` is today; `weeks` is how many weekly columns every timeline shows, ending today. */
  let {
    groups,
    end,
    weeks,
    query = ''
  }: { groups: Group[]; end: string; weeks: number; query?: string } = $props();

  // Every timeline shares one scale so projects compare at a glance.
  const peak = $derived(Math.max(1, ...groups.flatMap((g) => g.items.flatMap((p) => p.weeks))));
  const fromLabel = $derived(
    localDate(addDays(end, -weeks * 7 + 1)).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' })
  );
  const weekLabel = (i: number) =>
    localDate(addDays(end, -(weeks - i) * 7 + 1)).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });

  /** The name split around the first match, so the match can be marked. */
  function parts(name: string): [string, string, string] {
    const q = query.trim().toLowerCase();
    const at = q ? name.toLowerCase().indexOf(q) : -1;
    if (at < 0) return [name, '', ''];
    return [name.slice(0, at), name.slice(at, at + q.length), name.slice(at + q.length)];
  }

  // Up and down move between rows, so the list works without a mouse.
  function onkeydown(e: KeyboardEvent) {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const links = [...(e.currentTarget as HTMLElement).querySelectorAll<HTMLAnchorElement>('a.row-link')];
    const i = links.indexOf(document.activeElement as HTMLAnchorElement);
    if (i < 0) return;
    e.preventDefault();
    if (e.key === 'ArrowUp' && i === 0) {
      document.getElementById('project-search')?.focus();
      return;
    }
    links[Math.max(0, Math.min(links.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))]?.focus();
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="list" {onkeydown}>
  <div class="row head" aria-hidden="true">
    <span>Project</span>
    <span>Weekly since {fromLabel}</span>
    <span class="num">Last 7 days</span>
    <span class="num">Total</span>
    <span class="num">Last active</span>
  </div>

  {#each groups as g (g.label)}
    <section class="group" aria-label="{g.label}, {g.items.length} project{g.items.length === 1 ? '' : 's'}">
      <h3 class="group-title">{g.label} <span class="mono">{g.items.length}</span></h3>
      <ul>
        {#each g.items as p (p.name)}
          {@const linked = p.name !== 'No project'}
          {@const [a, hit, b] = parts(p.name)}
          <li class="row" class:linked>
            <span class="who">
              {#if linked}
                <a class="row-link" href={projectHref(p.name)}>{a}{#if hit}<mark>{hit}</mark>{/if}{b}</a>
              {:else}
                <b class="none">{p.name}</b>
              {/if}
              {#if p.stack.length}<span class="stack">{p.stack.join(' · ')}</span>{/if}
            </span>

            <span class="weeks" role="img" aria-label="{p.activeDays} active day{p.activeDays === 1 ? '' : 's'}, first on {p.firstDate ?? 'no day yet'}">
              {#each p.weeks as m, i (i)}
                <span
                  class="wk"
                  class:empty={m === 0}
                  class:now={i === weeks - 1}
                  style:height="{m === 0 ? 2 : Math.max(3, (m / peak) * 24)}px"
                  title="Week of {weekLabel(i)}: {formatDuration(m * 60)}"
                ></span>
              {/each}
            </span>

            <span class="num week mono" class:zero={p.weekSeconds === 0}>
              {p.weekSeconds ? formatDuration(p.weekSeconds) : '–'}
            </span>

            <span class="num total">
              <span class="mono">{formatDuration(p.totalSeconds)}</span>
              <span class="split" title={percentWords(p.shares)}>
                <span class="hand" style:flex-grow={p.shares.hand}></span>
                <span class="ai" style:flex-grow={p.shares.ai}></span>
                {#if p.shares.test}<span class="test" style:flex-grow={p.shares.test}></span>{/if}
              </span>
            </span>

            <span class="num last">
              <span class="when">
                {p.lastActive}
                {#if linked}
                  <svg class="chev" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 8h10M9 4l4 4-4 4" /></svg>
                {/if}
              </span>
              {#if p.todaySeconds}<span class="today mono">{formatDuration(p.todaySeconds)} today</span>{/if}
            </span>
          </li>
        {/each}
      </ul>
    </section>
  {/each}
</div>

<style>
  .list {
    display: flex;
    flex-direction: column;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 1.3fr) minmax(140px, 1.4fr) 92px 112px 128px;
    align-items: center;
    gap: 16px;
    min-height: 60px;
    padding: 10px 12px;
    margin: 0 -12px;
    border-radius: var(--r-control);
  }

  .head {
    min-height: 0;
    padding-top: 0;
    padding-bottom: 10px;
    border-radius: 0;
    font-size: 13px;
    font-weight: 500;
    color: var(--muted);
    white-space: nowrap;
  }

  .num {
    text-align: right;
    justify-self: end;
  }

  .group + .group {
    margin-top: var(--s-4);
  }

  .group-title {
    display: flex;
    align-items: baseline;
    gap: 8px;
    padding: 10px 0 8px;
    border-top: 1px solid var(--line);
    font-size: 13px;
    font-weight: 600;
  }

  .group-title .mono {
    font-size: 12px;
    font-weight: 400;
    color: var(--muted);
  }

  /* Hairlines between rows sit on the content edges, not the hover pad. */
  li.row {
    position: relative;
  }

  li + li::before {
    content: '';
    position: absolute;
    top: 0;
    left: 12px;
    right: 12px;
    border-top: 1px solid var(--line);
  }

  /* ---- name ---- */

  .who {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .row-link,
  b {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
  }

  .row-link {
    color: var(--ink);
    text-decoration: none;
  }

  mark {
    background: var(--accent-tint);
    color: inherit;
    border-radius: 3px;
    box-shadow: 0 0 0 1px var(--accent-tint);
  }

  .none {
    color: var(--muted);
    font-weight: 500;
  }

  .stack {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 12px;
    color: var(--muted);
  }

  /* The whole row opens the project: the name's link stretches over it. */
  .row.linked {
    transition: background-color var(--m-out) var(--ease);
  }

  .row-link::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: var(--r-control);
  }

  .row-link:focus-visible {
    outline: none;
  }

  .row-link:focus-visible::after {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  /* ---- weekly timeline ---- */

  .weeks {
    display: flex;
    align-items: flex-end;
    gap: 2px;
    height: 24px;
    min-width: 0;
  }

  .wk {
    flex: 1;
    min-width: 2px;
    max-width: 8px;
    border-radius: 2px;
    background: var(--ink);
  }

  .wk.empty {
    background: var(--faint);
  }

  .wk.now:not(.empty) {
    background: var(--accent);
  }

  /* ---- numbers ---- */

  .week,
  .total .mono {
    font-size: 14px;
  }

  .zero {
    color: var(--muted);
  }

  .total {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 6px;
  }

  .total .split {
    width: 72px;
    height: 4px;
  }

  .last {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    font-size: 14px;
    color: var(--muted);
    white-space: nowrap;
  }

  .when {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }

  .today {
    font-size: 12px;
    color: var(--accent);
  }

  .chev {
    width: 14px;
    height: 14px;
    transition:
      transform var(--m-out) var(--ease),
      color var(--m-out) var(--ease);
  }

  @media (hover: hover) and (pointer: fine) {
    .row.linked:hover {
      background: var(--raised);
      transition-duration: var(--m-in);
    }

    .row.linked:hover .chev {
      transform: translateX(3px);
      color: var(--ink);
      transition-duration: var(--m-in);
    }
  }

  /* Narrow: name and total on top, the timeline and when below. */
  @media (max-width: 760px) {
    .head {
      display: none;
    }

    .row {
      grid-template-columns: minmax(0, 1fr) auto;
      grid-template-areas:
        'who total'
        'weeks last';
      gap: 8px 16px;
      padding: 12px;
    }

    .who {
      grid-area: who;
    }

    .weeks {
      grid-area: weeks;
    }

    .week {
      display: none;
    }

    .total {
      grid-area: total;
    }

    .last {
      grid-area: last;
      font-size: 13px;
    }
  }
</style>
