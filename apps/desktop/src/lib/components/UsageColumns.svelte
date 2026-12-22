<script lang="ts">
  import { formatShortDay, localDate, type Tokens } from '#lib/api.ts';
  import { addTokens, byPrice, compactTokens, exact, noTokens, tokenKinds, tokenTotal, usd, type UsageDay } from '#lib/usage.ts';

  // Tokens per day (per week past three months), stacked by kind, cheapest per token at the
  // base: cache reads, input, cache writes, output. The columns share the whole width however
  // many days there are. The legend under it doubles as the readout:
  // the range's totals, or the exact numbers of the day under the pointer.
  let { days }: { days: UsageDay[] } = $props();

  type Bucket = { date: string; label: string; tokens: Tokens; cost: number };

  const byWeek = $derived(days.length > 92);
  const buckets = $derived.by((): Bucket[] => {
    if (!byWeek) return days.map((d) => ({ date: d.date, label: formatShortDay(d.date), tokens: { ...d.tokens }, cost: d.cost }));
    const out: Bucket[] = [];
    for (const d of days) {
      const monday = (localDate(d.date).getDay() + 6) % 7 === 0;
      const last = out[out.length - 1];
      if (!last || monday) {
        const start = localDate(d.date).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
        out.push({ date: d.date, label: `Week of ${start}`, tokens: { ...d.tokens }, cost: d.cost });
      } else {
        addTokens(last.tokens, d.tokens);
        last.cost += d.cost;
      }
    }
    return out;
  });

  const range = $derived(buckets.reduce((t, b) => addTokens(t, b.tokens), noTokens()));
  const peak = $derived(Math.max(1, ...buckets.map((b) => tokenTotal(b.tokens))));
  const best = $derived(
    buckets.reduce<Bucket | null>((b, x) => (tokenTotal(x.tokens) > (b ? tokenTotal(b.tokens) : 0) ? x : b), null)
  );
  const used = $derived(buckets.filter((b) => tokenTotal(b.tokens) > 0).length);
  const axis = (b: Bucket | undefined) =>
    b ? localDate(b.date).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' }) : '';

  // Top to bottom, as the column draws them.
  const stack = [...byPrice].reverse();
  const biggest = (t: Tokens) => byPrice.reduce((a, k) => (t[k] > t[a] ? k : a));

  let hover = $state<number | null>(null);
  const shown = $derived(hover === null ? null : (buckets[hover] ?? null));

  // Arrow keys walk the columns, so the readout works without a pointer too.
  function onKey(e: KeyboardEvent) {
    const n = buckets.length;
    if (!n) return;
    const keys: Record<string, number> = { ArrowLeft: -1, ArrowRight: 1, Home: -n, End: n };
    if (!(e.key in keys)) return;
    e.preventDefault();
    hover = Math.max(0, Math.min(n - 1, (hover ?? n) + keys[e.key]));
  }
</script>

<div class="chart">
  <p class="readout" aria-live="polite">
    {#if shown}
      <b>{shown.label}</b>
      <span class="mono">{exact(tokenTotal(shown.tokens))} tokens</span>
      <span class="mono cost">{usd(shown.cost)}</span>
    {:else if best}
      <span class="muted">Busiest {byWeek ? 'week' : 'day'}</span>
      <b>{best.label}</b>
      <span class="mono" title="{exact(tokenTotal(best.tokens))} tokens">{compactTokens(tokenTotal(best.tokens))} tokens</span>
      <span class="mono cost">{usd(best.cost)}</span>
    {/if}
  </p>

  <div class="plot">
    <span class="peak mono" aria-hidden="true">{compactTokens(peak)}</span>
    <!-- A picture you can step through: focus it and the arrow keys read each column out. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div
      class="cols"
      class:dense={buckets.length > 20}
      class:packed={buckets.length > 60}
      role="img"
      tabindex="0"
      aria-label="Tokens per {byWeek ? 'week' : 'day'}, {used} of {buckets.length} with agent runs. Arrow keys read each {byWeek ? 'week' : 'day'}."
      onkeydown={onKey}
      onblur={() => (hover = null)}
    >
      {#each buckets as b, i (b.date)}
        {@const total = tokenTotal(b.tokens)}
        <span
          class="col"
          class:on={hover === i}
          class:dim={hover !== null && hover !== i}
          role="presentation"
          onpointerenter={() => (hover = i)}
          onpointerleave={() => (hover = null)}
        >
          {#if total === 0}
            <span class="zero"></span>
          {:else}
            <span class="stack" style:height="{(total / peak) * 100}%" style:--i={i}>
              {#each stack as k (k)}
                <!-- A kind under ~2px of the column isn't drawn (bar its biggest); the readout has its number. -->
                {#if b.tokens[k] / peak >= 0.012 || k === biggest(b.tokens)}<span class="seg tok-{k}" style:flex-grow={b.tokens[k]}></span>{/if}
              {/each}
            </span>
          {/if}
        </span>
      {/each}
    </div>
  </div>

  <div class="axis mono" aria-hidden="true">
    <span>{axis(buckets[0])}</span>
    <span>{byWeek ? 'This week' : 'Today'}</span>
  </div>

  <ul class="legend" aria-label={shown ? `${shown.label} by kind` : 'This range by kind'}>
    {#each byPrice.filter((key) => range[key] > 0).map((key) => tokenKinds.find((k) => k.key === key)!) as k (k.key)}
      {@const v = (shown ?? { tokens: range }).tokens[k.key]}
      <li>
        <i class="tok-{k.key}" aria-hidden="true"></i>
        <span class="lbl">{k.label}</span>
        <span class="mono val" title="{exact(v)} tokens">{shown ? exact(v) : compactTokens(v)}</span>
      </li>
    {/each}
  </ul>
</div>

<style>
  .chart {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
  }

  .readout {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 10px;
    min-height: 22px;
    font-size: 14px;
  }

  .readout b {
    font-weight: 600;
  }

  .muted {
    color: var(--muted);
    font-size: 13px;
  }

  .cost {
    color: var(--muted);
  }

  .plot {
    position: relative;
  }

  /* The scale's top, quiet in the corner: the tallest column reaches it. */
  .peak {
    position: absolute;
    top: -2px;
    left: 0;
    font-size: 11px;
    color: var(--muted);
    pointer-events: none;
  }

  .cols {
    display: flex;
    align-items: flex-end;
    gap: 6px;
    height: 200px;
    padding-top: 18px;
    border-bottom: 1px solid var(--line-strong);
    background-image: linear-gradient(var(--grid), var(--grid));
    background-size: 100% 1px;
    background-position: 0 18px;
    background-repeat: no-repeat;
    border-radius: 2px;
  }

  .cols:focus-visible {
    outline-offset: 6px;
  }

  .cols.dense {
    gap: 3px;
  }

  .cols.packed {
    gap: 2px;
  }

  /* Every column gets an equal slot across the width; its bar sits centred in it, never
     wider than 72px, so a week reads as wide as a quarter. */
  .col {
    flex: 1 1 0;
    min-width: 0;
    height: 100%;
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    align-items: center;
    transition: opacity var(--m-out) var(--ease);
  }

  .col > span {
    width: min(100%, 72px);
  }

  .col.dim {
    opacity: 0.35;
    transition-duration: var(--m-in);
  }

  .stack {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-height: 3px;
    transform-origin: bottom;
    animation: grow 700ms var(--ease-enter) both;
    animation-delay: min(calc(var(--i) * 10ms), 260ms);
  }

  .seg {
    min-height: 2px;
    border-radius: 2px;
  }

  .seg:first-child {
    border-radius: 4px 4px 2px 2px;
  }

  .packed .stack {
    gap: 1px;
  }

  .packed .seg {
    min-height: 1px;
    border-radius: 1px;
  }

  .zero {
    height: 2px;
    border-radius: 1px;
    background: var(--faint);
  }

  .on .zero {
    background: var(--muted);
  }

  .axis {
    display: flex;
    justify-content: space-between;
    font-size: 11px;
    color: var(--muted);
  }

  .legend {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 8px 16px;
    margin: 4px 0 0;
    padding: 12px 0 0;
    border-top: 1px solid var(--line);
    list-style: none;
  }

  .legend li {
    display: grid;
    grid-template-columns: 10px minmax(0, 1fr);
    align-items: center;
    column-gap: 8px;
    min-width: 0;
  }

  .legend i {
    width: 10px;
    height: 10px;
    border-radius: 3px;
  }

  .lbl {
    font-size: 13px;
    color: var(--muted);
  }

  .val {
    grid-column: 2;
    font-size: 15px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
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

  @media (max-width: 640px) {
    .legend {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }

    .cols {
      height: 160px;
    }
  }

  @keyframes grow {
    from {
      transform: scaleY(0);
    }
  }
</style>
