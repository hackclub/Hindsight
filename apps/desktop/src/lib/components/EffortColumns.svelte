<script lang="ts">
  import { effort, formatDuration, formatShortDay, localDate, splitWords } from '#lib/api.ts';
  import type { DayActivity } from '#lib/mock.ts';

  // Effort per day (or per week for long ranges) on the dark panel: Hands-on at the base,
  // Watching then Testing on top of it, Unattended hatched above (shown, never counted). One
  // shared scale.
  let { days }: { days: DayActivity[] } = $props();

  type Bucket = DayActivity & { label: string };

  const byWeek = $derived(days.length > 62);
  const buckets = $derived.by((): Bucket[] => {
    if (!byWeek) return days.map((d) => ({ ...d, label: formatShortDay(d.date) }));
    const out: Bucket[] = [];
    for (const d of days) {
      const monday = (localDate(d.date).getDay() + 6) % 7 === 0;
      const last = out[out.length - 1];
      if (!last || monday) {
        const start = localDate(d.date).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
        out.push({ date: d.date, hand: d.hand, ai: d.ai, test: d.test, away: d.away, label: `Week of ${start}` });
      } else {
        last.hand += d.hand;
        last.ai += d.ai;
        last.test += d.test;
        last.away += d.away;
      }
    }
    return out;
  });

  const peak = $derived(Math.max(1, ...buckets.map((b) => effort(b) + b.away)));
  const best = $derived(
    buckets.reduce<Bucket | null>((b, x) => (effort(x) > (b ? effort(b) : 0) ? x : b), null)
  );
  const counted = $derived(buckets.filter((b) => effort(b) > 0).length);
  const axis = (b: Bucket | undefined) =>
    b ? localDate(b.date).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' }) : '';

  let hover = $state<Bucket | null>(null);
</script>

<div class="chart">
  <p class="readout" aria-live="polite">
    {#if hover}
      <b>{hover.label}</b>
      <span class="mono">{formatDuration(effort(hover))}</span>
      {#if effort(hover)}<span class="muted">{splitWords(hover)}{#if hover.away}, {formatDuration(hover.away)} unattended{/if}</span>{/if}
    {:else if best}
      <span class="muted">Best {byWeek ? 'week' : 'day'}</span>
      <b>{best.label}</b>
      <span class="mono">{formatDuration(effort(best))}</span>
    {:else}
      <span class="muted">Nothing counted in this range</span>
    {/if}
  </p>

  <div
    class="cols"
    class:dense={buckets.length > 20}
    role="img"
    aria-label="Effort per {byWeek ? 'week' : 'day'}: {counted} of {buckets.length} with counted time"
  >
    {#each buckets as b, i (b.date)}
      {@const total = effort(b) + b.away}
      <span
        class="col"
        class:on={hover?.date === b.date}
        class:dim={hover !== null && hover.date !== b.date}
        role="presentation"
        onpointerenter={() => (hover = b)}
        onpointerleave={() => (hover = null)}
      >
        {#if total === 0}
          <span class="zero"></span>
        {:else}
          <span class="stack" style:height="{(total / peak) * 100}%" style:--i={i}>
            {#if b.away}<span class="away hatched" style:flex-grow={b.away}></span>{/if}
            {#if b.test}<span class="test" style:flex-grow={b.test}></span>{/if}
            {#if b.ai}<span class="ai" style:flex-grow={b.ai}></span>{/if}
            {#if b.hand}<span class="hand" style:flex-grow={b.hand}></span>{/if}
          </span>
        {/if}
      </span>
    {/each}
  </div>

  <div class="axis mono" aria-hidden="true">
    <span>{axis(buckets[0])}</span>
    <span>{byWeek ? 'This week' : 'Today'}</span>
  </div>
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
    color: var(--field-muted);
    font-size: 13px;
  }

  .cols {
    display: flex;
    align-items: flex-end;
    gap: 6px;
    height: 168px;
    border-bottom: 1px solid var(--field-line);
  }

  .cols.dense {
    gap: 3px;
  }

  .col {
    flex: 1 1 0;
    min-width: 0;
    max-width: 56px;
    height: 100%;
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    transition: opacity var(--m-out) var(--ease);
  }

  .col.dim {
    opacity: 0.4;
    transition-duration: var(--m-in);
  }

  .stack {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-height: 3px;
    transform-origin: bottom;
    animation: grow 700ms var(--ease-enter) both;
    animation-delay: min(calc(var(--i) * 12ms), 260ms);
  }

  .stack > span {
    min-height: 2px;
    border-radius: 3px;
  }

  .dense .stack > span {
    border-radius: 2px;
  }

  .hand {
    background: var(--field-ink);
  }

  .ai {
    background: var(--accent);
  }

  .test {
    background: var(--test);
  }

  .away {
    --hatch: rgb(255 255 255 / 0.3);
    box-shadow: inset 0 0 0 1px var(--field-line);
  }

  .zero {
    height: 2px;
    border-radius: 1px;
    background: var(--field-line);
  }

  .on .zero {
    background: var(--field-muted);
  }

  .axis {
    display: flex;
    justify-content: space-between;
    font-size: 11px;
    color: var(--field-muted);
  }

  @keyframes grow {
    from {
      transform: scaleY(0);
    }
  }
</style>
