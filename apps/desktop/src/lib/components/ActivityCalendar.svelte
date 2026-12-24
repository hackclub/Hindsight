<script lang="ts">
  import { effort, formatDuration, formatShortDay, localDate } from '#lib/api.ts';
  import type { DayActivity } from '#lib/mock.ts';

  // One square per day since tracking started, darker blue for more counted time.
  // Days outside the selected range fade back so the range reads at a glance.
  let { days, from = null }: { days: DayActivity[]; from?: string | null } = $props();

  const iso = (d: Date) =>
    `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;

  type Cell = { date: string; seconds: number | null; level: number; future: boolean };

  const weeks = $derived.by(() => {
    if (days.length === 0) return [] as Cell[][];
    const byDate = new Map(days.map((d) => [d.date, effort(d)]));
    const first = localDate(days[0].date);
    const last = localDate(days[days.length - 1].date);
    const start = new Date(first);
    start.setDate(start.getDate() - ((start.getDay() + 6) % 7)); // back to Monday
    const out: Cell[][] = [];
    for (let d = new Date(start); d <= last || (d.getDay() + 6) % 7 !== 0; d.setDate(d.getDate() + 1)) {
      if ((d.getDay() + 6) % 7 === 0) out.push([]);
      const key = iso(d);
      const seconds = byDate.get(key) ?? null;
      const h = (seconds ?? 0) / 3600;
      out[out.length - 1].push({
        date: key,
        seconds,
        future: d > last,
        level: !seconds ? 0 : h < 1 ? 1 : h < 2 ? 2 : h < 3.5 ? 3 : 4
      });
    }
    return out;
  });

  const months = $derived(
    weeks.map((w) => {
      const firstOfMonth = w.find((c) => c.date.endsWith('-01'));
      return firstOfMonth ? localDate(firstOfMonth.date).toLocaleDateString('en-GB', { month: 'short' }) : '';
    })
  );

  const tracked = $derived(days.filter((d) => effort(d) > 0).length);
  let hover = $state<Cell | null>(null);
</script>

<div class="cal" style:--weeks={weeks.length}>
  <div class="grid" role="img" aria-label="{tracked} days with counted time since {days[0] ? formatShortDay(days[0].date) : ''}">
    <span></span>
    {#each months as m, i (i)}<span class="month">{m}</span>{/each}

    {#each ['Mon', '', 'Wed', '', 'Fri', '', ''] as label, row (row)}
      <span class="weekday">{label}</span>
      {#each weeks as w, col (col)}
        {@const c = w[row]}
        {#if c && !c.future && c.seconds !== null}
          <span
            class="day l{c.level}"
            class:out={from !== null && c.date < from}
            class:on={hover?.date === c.date}
            role="presentation"
            onpointerenter={() => (hover = c)}
            onpointerleave={() => (hover = null)}
          ></span>
        {:else}
          <span class="day blank" class:before={c && !c.future}></span>
        {/if}
      {/each}
    {/each}
  </div>

  <div class="foot">
    <span class="readout" aria-live="polite">
      {#if hover}
        <b>{formatShortDay(hover.date)}</b>{' · '}{hover.seconds ? `${formatDuration(hover.seconds)} counted` : 'Nothing counted'}
      {:else}
        {tracked} of {days.length} days with counted time
      {/if}
    </span>
    <span class="scale" aria-hidden="true">
      Less
      {#each [0, 1, 2, 3, 4] as l (l)}<span class="day l{l}"></span>{/each}
      More
    </span>
  </div>
</div>

<style>
  .cal {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  .grid {
    display: grid;
    /* A week is never wider than its square, so a short history stays a tight block on
       the left instead of spreading across the card; a long one shrinks to fit. */
    grid-template-columns: 30px repeat(var(--weeks), minmax(0, 22px));
    justify-content: start;
    gap: 4px;
    align-items: center;
  }

  .month,
  .weekday {
    font-family: var(--mono);
    font-size: 11px;
    color: var(--muted);
    white-space: nowrap;
    line-height: 1;
  }

  .month {
    height: 14px;
    overflow: visible;
  }

  .day {
    display: block;
    aspect-ratio: 1;
    border-radius: 4px;
    background: var(--raised);
    transition:
      opacity var(--m-in) var(--ease),
      box-shadow var(--m-out) var(--ease);
  }

  .l1 {
    background: color-mix(in srgb, var(--accent) 22%, var(--raised));
  }

  .l2 {
    background: color-mix(in srgb, var(--accent) 45%, var(--raised));
  }

  .l3 {
    background: color-mix(in srgb, var(--accent) 72%, var(--raised));
  }

  .l4 {
    background: var(--accent);
  }

  .out {
    opacity: 0.28;
  }

  .on {
    box-shadow: 0 0 0 2px var(--ink);
  }

  .blank {
    background: transparent;
  }

  .blank.before {
    background: transparent;
    box-shadow: inset 0 0 0 1px var(--grid);
  }

  .foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px 16px;
    font-size: 13px;
    color: var(--muted);
  }

  .readout b {
    color: var(--ink);
    font-weight: 600;
  }

  .scale {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: 12px;
  }

  .scale .day {
    width: 12px;
    height: 12px;
    border-radius: 3px;
  }

  @media (prefers-reduced-motion: reduce) {
    .day {
      transition: none;
    }
  }
</style>
