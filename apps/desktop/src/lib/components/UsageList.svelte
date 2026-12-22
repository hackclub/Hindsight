<script lang="ts">
  import { byPrice, compactTokens, exact, percent, tokenKinds, usd, type UsageLine } from '#lib/usage.ts';

  // Models, agents or projects over a range, one row each: the name, a bar of its tokens split
  // by kind (as long as its share of the biggest row), then the numbers. The exact count of
  // every kind is in the bar's tooltip. `compact` (a half-width card) keeps tokens and cost.
  let {
    rows,
    name,
    sort = 'cost',
    compact = false,
    href = () => null,
    limit = Infinity,
    none
  }: {
    rows: UsageLine[];
    /** What a row is: Model, Agent, Project. */
    name: string;
    sort?: 'cost' | 'tokens' | 'runs';
    compact?: boolean;
    /** Where a row's name links to, if anywhere. */
    href?: (row: UsageLine) => string | null;
    /** Rows to show; any past it are cut off under a fade. */
    limit?: number;
    none: string;
  } = $props();

  // Where the list is cut: the bottom of row `limit`, measured, so the card ends level with a
  // neighbour showing that many rows.
  let table = $state<HTMLTableElement>();
  let cut = $state<number | null>(null);
  $effect(() => {
    const row = sorted.length > limit ? table?.tBodies[0]?.rows[limit - 1] : undefined;
    cut = row ? row.offsetTop + row.offsetHeight + 1 : null;
  });

  const sorted = $derived(
    [...rows].sort((a, b) => {
      if (sort === 'runs') return b.runs - a.runs || b.total - a.total;
      if (sort === 'tokens') return b.total - a.total;
      // By cost; rows with no price go last, biggest first: a dash isn't a small number.
      if (a.cost === null || b.cost === null) return a.cost === b.cost ? b.total - a.total : a.cost === null ? 1 : -1;
      return b.cost - a.cost || b.total - a.total;
    })
  );
  const peak = $derived(Math.max(1, ...rows.map((r) => r.total)));
  // A kind too thin to see (under ~2px of the widest bar) isn't drawn, so a small row reads
  // as one bar instead of a stack of slivers; the tooltip still has its exact count.
  // The row's biggest kind always draws, so no row is left without a bar.
  const biggest = (r: UsageLine) => byPrice.reduce((a, k) => (r.tokens[k] > r.tokens[a] ? k : a));
  const drawn = (r: UsageLine, k: (typeof byPrice)[number]) => r.tokens[k] / peak >= 0.006 || k === biggest(r);
  const label = (k: string) => tokenKinds.find((t) => t.key === k)?.label ?? k;
  const breakdown = (r: UsageLine) =>
    [...byPrice].reverse().map((k) => `${label(k)}  ${exact(r.tokens[k])}`).join('\n');
</script>

{#if rows.length === 0}
  <p class="not-yet">{none}</p>
{:else}
  <div class="wrap" class:cut={cut !== null} style:max-height={cut !== null ? `${cut}px` : undefined}>
    <table class:compact bind:this={table}>
      <thead>
        <tr>
          <th scope="col" class="name">{name}</th>
          <th scope="col" class="bar-cell"><span class="visually-hidden">Tokens by kind</span></th>
          {#if !compact}<th scope="col" class="runs">Runs</th>{/if}
          <th scope="col">Tokens</th>
          <th scope="col">Cost</th>
          {#if !compact}<th scope="col" class="share">Share</th>{/if}
        </tr>
      </thead>
      <tbody>
        {#each sorted as r (r.key)}
          {@const link = href(r)}
          <tr>
            <th scope="row" class="name">
              {#if link}<a href={link}>{r.label}</a>{:else}{r.label}{/if}
            </th>
            <td class="bar-cell">
              <span class="bar" style:width="{Math.max(1, (r.total / peak) * 100)}%" title={breakdown(r)}>
                {#each byPrice as k (k)}
                  {#if drawn(r, k)}<span class="tok-{k}" style:flex-grow={r.tokens[k]}></span>{/if}
                {/each}
              </span>
            </td>
            {#if !compact}<td class="mono runs">{exact(r.runs)}</td>{/if}
            <td class="mono strong" title="{exact(r.total)} tokens">{compactTokens(r.total)}</td>
            <td class="mono" title={r.cost === null ? 'No API price for this model' : undefined}>{usd(r.cost)}</td>
            {#if !compact}<td class="mono share">{percent(r.share, r.share > 0 && r.share < 0.1 ? 1 : 0)}</td>{/if}
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{/if}

<style>
  .wrap {
    container-type: inline-size;
    min-width: 0;
  }

  /* More rows than fit: the last one shown fades out, and the rest stay hidden under it. */
  .wrap.cut {
    overflow: hidden;
    mask-image: linear-gradient(to bottom, #000 calc(100% - 56px), transparent);
  }

  table {
    width: 100%;
    border-collapse: collapse;
    table-layout: fixed;
    font-size: 14px;
  }

  th,
  td {
    padding: 0 0 0 16px;
    text-align: right;
    white-space: nowrap;
  }

  .name {
    padding-left: 0;
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  /* Column widths: the name and the bar share what the numbers leave. */
  thead th:nth-child(1) {
    width: 30%;
  }

  thead th {
    height: 32px;
    font-size: 12px;
    font-weight: 400;
    color: var(--muted);
  }

  thead th:not(.name):not(.bar-cell) {
    width: 84px;
  }

  thead .runs,
  thead .share {
    width: 64px;
  }

  .compact thead th:nth-child(1) {
    width: 36%;
  }

  tbody tr {
    border-top: 1px solid var(--line);
  }

  tbody tr:last-child {
    border-bottom: 1px solid var(--line);
  }

  tbody th,
  tbody td {
    height: 48px;
  }

  tbody .name {
    font-weight: 500;
  }

  .name a {
    color: var(--ink);
    text-decoration: underline;
    text-decoration-color: transparent;
    text-underline-offset: 3px;
    transition: text-decoration-color var(--m-out) var(--ease);
  }

  @media (hover: hover) and (pointer: fine) {
    .name a:hover {
      color: var(--ink);
      text-decoration-color: currentColor;
      transition-duration: var(--m-in);
    }
  }

  td {
    color: var(--muted);
  }

  td.strong {
    color: var(--ink);
  }

  .bar-cell {
    text-align: left;
  }

  .bar {
    display: flex;
    gap: 2px;
    height: 10px;
    min-width: 4px;
    vertical-align: middle;
  }

  .bar > span {
    min-width: 2px;
    border-radius: 3px;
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

  /* Narrow: runs and share go first, then the bar. */
  @container (max-width: 600px) {
    .runs,
    .share {
      display: none;
    }
  }

  @container (max-width: 380px) {
    .bar-cell {
      display: none;
    }

    thead th:nth-child(1) {
      width: auto;
    }
  }
</style>
