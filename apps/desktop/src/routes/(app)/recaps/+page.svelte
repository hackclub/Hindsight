<script lang="ts">
  import { tick } from 'svelte';
  import { effort as effortOf, formatDuration, formatShortDay, isoDay, localDate, splitWords } from '#lib/api.ts';
  import { addDays, projectHref } from '#lib/dashboard.ts';
  import { dashboard, historyMessage } from '#lib/live.svelte.ts';
  import type { DayRecap } from '#lib/mock.ts';

  type Unit = 'week' | 'month';

  let unit = $state<Unit>('week');
  /** 0 is the period holding today, -1 the one before, and so on. */
  let offset = $state(0);
  /** The day the chart just jumped to, briefly marked in the list. */
  let flash = $state<string | null>(null);

  const dash = $derived(dashboard());
  const end = $derived(dash?.end ?? isoDay(new Date()));
  const since = $derived(dash?.trackingSince ?? end);

  function periodOf(u: Unit, off: number, today: string) {
    if (u === 'week') {
      const monday = addDays(today, -((localDate(today).getDay() + 6) % 7));
      const from = addDays(monday, off * 7);
      return { from, to: addDays(from, 6) };
    }
    const t = localDate(today);
    const first = new Date(t.getFullYear(), t.getMonth() + off, 1);
    return { from: isoDay(first), to: isoDay(new Date(first.getFullYear(), first.getMonth() + 1, 0)) };
  }

  const period = $derived(periodOf(unit, offset, end));
  const canBack = $derived(period.from > since);
  const canForward = $derived(offset < 0);

  /** Every date in the period, oldest first, future days included. */
  const dates = $derived.by(() => {
    const out: string[] = [];
    for (let d = period.from; d <= period.to; d = addDays(d, 1)) out.push(d);
    return out;
  });

  const recs = $derived(dash ? dash.recaps(period.from, period.to) : []);
  const byDate = $derived(new Map(recs.map((r) => [r.date, r])));
  const split = (r: DayRecap) => ({ hand: r.handSeconds, ai: r.aiSeconds, test: r.testSeconds });
  const effort = (r: DayRecap) => effortOf(split(r));

  const total = $derived(recs.reduce((t, r) => t + effort(r), 0));
  const hand = $derived(recs.reduce((t, r) => t + r.handSeconds, 0));
  const active = $derived(recs.filter((r) => effort(r) > 0).length);
  const peak = $derived(Math.max(1, ...recs.map(effort)));
  // A round gridline above the tallest day: 1h, 2h, 3h…
  const ceiling = $derived(Math.max(1, Math.ceil(peak / 3600)) * 3600);

  // The same stretch of the period before: "this point last week", or the whole week before. A
  // month still going stops at the end of the one before when that one is shorter.
  const delta = $derived.by(() => {
    if (!dash || recs.length === 0) return null;
    const prev = periodOf(unit, offset - 1, end);
    if (prev.from < since) return null;
    const point = addDays(prev.from, recs.length - 1);
    const same = dash.recaps(prev.from, offset === 0 && point < prev.to ? point : prev.to);
    return total - same.reduce((t, r) => t + effort(r), 0);
  });

  const projects = $derived.by(() => {
    const m = new Map<string, number>();
    for (const r of recs) for (const p of r.projects) m.set(p.name, (m.get(p.name) ?? 0) + p.seconds);
    return [...m].map(([name, seconds]) => ({ name, seconds })).sort((a, b) => b.seconds - a.seconds);
  });
  const shownProjects = $derived(projects.slice(0, 6));
  const topProject = $derived(Math.max(1, projects[0]?.seconds ?? 1));

  // ---- labels ----

  const short = (iso: string, opts: Intl.DateTimeFormatOptions) => localDate(iso).toLocaleDateString('en-GB', opts);
  const rangeLabel = $derived.by(() => {
    if (unit === 'month') return short(period.from, { month: 'long', year: 'numeric' });
    const sameMonth = period.from.slice(0, 7) === period.to.slice(0, 7);
    const a = short(period.from, sameMonth ? { day: 'numeric' } : { day: 'numeric', month: 'short' });
    return `${a} – ${short(period.to, { day: 'numeric', month: 'short', year: 'numeric' })}`;
  });
  const name = $derived(
    offset === 0 ? `This ${unit}` : offset === -1 ? `Last ${unit}` : unit === 'week' ? `Week of ${short(period.from, { day: 'numeric', month: 'short' })}` : short(period.from, { month: 'long' })
  );
  const colLabel = (iso: string) =>
    unit === 'week' ? short(iso, { weekday: 'short' }) : String(localDate(iso).getDate());

  // ---- the list: quiet stretches fold into one line ----

  type Entry =
    | { kind: 'day'; id: string; r: DayRecap }
    | { kind: 'quiet'; id: string; from: string; to: string; n: number };

  const entries = $derived.by(() => {
    const out: Entry[] = [];
    for (const r of recs) {
      const last = out[out.length - 1];
      if (effort(r) > 0) out.push({ kind: 'day', id: r.date, r });
      else if (last?.kind === 'quiet' && last.from === addDays(r.date, 1)) {
        last.from = r.date;
        last.n++;
      } else out.push({ kind: 'quiet', id: r.date, from: r.date, to: r.date, n: 1 });
    }
    return out;
  });
  /** The list entry a date lives in (a quiet day belongs to its stretch). */
  const anchorOf = (date: string) =>
    entries.find((e) => (e.kind === 'day' ? e.id === date : date >= e.from && date <= e.to))?.id ?? null;

  const quietLabel = (e: { from: string; to: string; n: number }) =>
    e.n === 1
      ? short(e.from, { weekday: 'short', day: 'numeric', month: 'short' })
      : `${short(e.from, { weekday: 'short', day: 'numeric' })} – ${short(e.to, { weekday: 'short', day: 'numeric', month: 'short' })}`;

  // ---- actions ----

  function setUnit(u: Unit) {
    if (u === unit) return;
    unit = u;
    offset = 0;
  }

  function step(n: number) {
    if ((n < 0 && !canBack) || (n > 0 && !canForward)) return;
    offset += n;
  }

  let flashTimer: ReturnType<typeof setTimeout> | undefined;
  async function jump(date: string) {
    const id = anchorOf(date);
    if (!id) return;
    flash = id;
    await tick();
    const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches;
    document.getElementById(`day-${id}`)?.scrollIntoView({ behavior: reduce ? 'auto' : 'smooth', block: 'start' });
    clearTimeout(flashTimer);
    flashTimer = setTimeout(() => (flash = null), 1600);
  }

  // Left and right step through periods, unless you are typing.
  function onWindowKey(e: KeyboardEvent) {
    if ((e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') || e.ctrlKey || e.metaKey || e.altKey) return;
    const t = e.target as HTMLElement | null;
    if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName))) return;
    e.preventDefault();
    step(e.key === 'ArrowLeft' ? -1 : 1);
  }
</script>

<svelte:window onkeydown={onWindowKey} />
<svelte:head><title>Recaps · Hindsight</title></svelte:head>

<header class="page-head">
  <div>
    <span class="eyebrow">{rangeLabel}</span>
    <h1 class="page-title">Recaps</h1>
  </div>
  <div class="page-actions">
    <div class="stepper" role="group" aria-label="Period">
      <button type="button" aria-label="Previous {unit}" disabled={!canBack} onclick={() => step(-1)}>
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M10 3.5 5.5 8l4.5 4.5" /></svg>
      </button>
      <span class="period" aria-live="polite">{name}</span>
      <button type="button" aria-label="Next {unit}" disabled={!canForward} onclick={() => step(1)}>
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 3.5 10.5 8 6 12.5" /></svg>
      </button>
    </div>
    <div class="segmented" role="group" aria-label="Range">
      <button type="button" aria-pressed={unit === 'week'} onclick={() => setUnit('week')}>Week</button>
      <button type="button" aria-pressed={unit === 'month'} onclick={() => setUnit('month')}>Month</button>
    </div>
  </div>
</header>

{#if !dash}
  <p class="not-yet">{historyMessage()}</p>
{:else}

<div class="top">
  <section class="card effort" aria-labelledby="chart-title">
    <div class="figures">
      <div class="lead">
        <h2 id="chart-title" class="card-sub">Effort</h2>
        <span class="figure">{formatDuration(total)}</span>
        {#if delta !== null && (delta !== 0 || total > 0)}
          <span class="delta">
            {delta === 0 ? 'Same' : `${delta > 0 ? '+' : '−'}${formatDuration(Math.abs(delta))}`}
            {offset === 0 ? `on this point last ${unit}` : `on the ${unit} before`}
          </span>
        {/if}
      </div>
      <div>
        <span class="card-sub">Active days</span>
        <span class="figure figure--sm">{active}<span class="of">&nbsp;of {recs.length}</span></span>
      </div>
      <div>
        <span class="card-sub">Per active day</span>
        <span class="figure figure--sm">{formatDuration(active ? total / active : 0)}</span>
      </div>
      <div>
        <span class="card-sub">Hands-on</span>
        <span class="figure figure--sm">{total ? Math.round((hand / total) * 100) : 0}%</span>
      </div>
    </div>

    <div class="chart" class:chart--month={unit === 'month'}>
      <span class="ceiling mono" aria-hidden="true">{formatDuration(ceiling)}</span>
      <div class="cols">
        {#each dates as date (date)}
          {@const r = byDate.get(date)}
          {#if r}
            {@const sum = effort(r)}
            <button
              type="button"
              class="col"
              aria-label="{formatShortDay(date)}: {formatDuration(sum)}. Show the day."
              title="{formatShortDay(date)}: {formatDuration(sum)} ({splitWords(split(r))})"
              onclick={() => jump(date)}
            >
              <span class="stack" style:height="{(sum / ceiling) * 100}%">
                {#if r.testSeconds}<span class="test" style:flex-grow={r.testSeconds}></span>{/if}
                {#if r.aiSeconds}<span class="ai" style:flex-grow={r.aiSeconds}></span>{/if}
                {#if r.handSeconds}<span class="hand" style:flex-grow={r.handSeconds}></span>{/if}
              </span>
              <span class="day mono" class:today={date === end}>{colLabel(date)}</span>
            </button>
          {:else}
            <span class="col col--none" aria-hidden="true">
              <span class="stack"></span>
              <span class="day mono">{colLabel(date)}</span>
            </span>
          {/if}
        {/each}
      </div>
    </div>

    <div class="legend" aria-hidden="true">
      <span><i class="k hand"></i>Hands-on</span>
      <span><i class="k ai"></i>Watching</span>
      <span><i class="k test"></i>Testing</span>
    </div>
  </section>

  <section class="card where" aria-labelledby="where-title">
    <h2 id="where-title" class="card-title card-title--sm">Where the time went</h2>
    {#if projects.length === 0}
      <p class="not-yet">Nothing counted in this {unit}.</p>
    {:else}
      <ul class="projects">
        {#each shownProjects as p (p.name)}
          <li>
            <span class="pname">
              {#if p.name === 'No project'}
                <span class="none">{p.name}</span>
              {:else}
                <a href={projectHref(p.name)}>{p.name}</a>
              {/if}
              <span class="mono">{formatDuration(p.seconds)}</span>
            </span>
            <span class="pbar" aria-hidden="true"><span style:width="{(p.seconds / topProject) * 100}%"></span></span>
          </li>
        {/each}
      </ul>
      {#if projects.length > shownProjects.length}
        <p class="more">
          {projects.length - shownProjects.length} more, {formatDuration(projects.slice(shownProjects.length).reduce((t, p) => t + p.seconds, 0))}
        </p>
      {/if}
    {/if}
  </section>
</div>

<section class="card" aria-labelledby="days-title">
  <div class="card-head">
    <h2 id="days-title" class="card-title">Day by day</h2>
  </div>

  {#if entries.length === 0}
    <p class="not-yet">Nothing tracked yet in this {unit}.</p>
  {:else}
    <ol class="days">
      {#each entries as e (e.id)}
        {#if e.kind === 'day'}
          {@const r = e.r}
          <li id="day-{e.id}" class="entry" class:flash={flash === e.id}>
            <span class="when">
              <span class="dnum">{localDate(r.date).getDate()}</span>
              <span class="wd">{r.date === end ? 'Today' : short(r.date, { weekday: 'short' })}</span>
            </span>
            <div class="body">
              <p class="summary">{r.summary}</p>
              {#if r.projects.length}
                <ul class="chips" aria-label="Projects">
                  {#each r.projects.slice(0, 4) as p (p.name)}
                    <li>
                      {#if p.name === 'No project'}
                        <span class="chip chip--none">{p.name} <span class="mono">{formatDuration(p.seconds)}</span></span>
                      {:else}
                        <a class="chip" href={projectHref(p.name)}>{p.name} <span class="mono">{formatDuration(p.seconds)}</span></a>
                      {/if}
                    </li>
                  {/each}
                  {#if r.projects.length > 4}<li class="chip-more">+{r.projects.length - 4}</li>{/if}
                </ul>
              {/if}
              <span class="meta">
                {splitWords(split(r), ' · ')}{#if r.checkins}{' · '}{r.checkins} check-in{r.checkins === 1 ? '' : 's'}{/if}{#if r.awaySeconds}{' · '}{formatDuration(r.awaySeconds)} unattended{/if}
              </span>
            </div>
            <span class="sum">
              <span class="mono">{formatDuration(effort(r))}</span>
              <span class="split" aria-hidden="true">
                <span class="hand" style:flex-grow={r.handSeconds}></span>
                <span class="ai" style:flex-grow={r.aiSeconds}></span>
                {#if r.testSeconds}<span class="test" style:flex-grow={r.testSeconds}></span>{/if}
              </span>
            </span>
          </li>
        {:else}
          <li id="day-{e.id}" class="quiet" class:flash={flash === e.id}>
            <span>{quietLabel(e)}</span>
            <span class="quiet-rule" aria-hidden="true"></span>
            <span>{e.n === 1 ? 'Nothing tracked' : `${e.n} days, nothing tracked`}</span>
          </li>
        {/if}
      {/each}
    </ol>
  {/if}
</section>
{/if}

<style>
  /* ---- header controls ---- */

  .stepper {
    display: inline-flex;
    align-items: center;
    padding: 3px;
    border-radius: 12px;
    background: var(--surface);
  }

  .stepper button {
    display: grid;
    place-items: center;
    width: 38px;
    height: 38px;
    padding: 0;
    border: 0;
    border-radius: 9px;
    background: transparent;
    color: var(--ink);
    transition:
      background-color var(--m-out) var(--ease),
      transform var(--m-out) var(--ease);
  }

  .stepper button svg {
    width: 16px;
    height: 16px;
  }

  .stepper button:disabled {
    cursor: default;
    color: var(--faint);
  }

  @media (hover: hover) and (pointer: fine) {
    .stepper button:hover:not(:disabled) {
      background: var(--raised);
      transition-duration: var(--m-in);
    }
  }

  .stepper button:active:not(:disabled) {
    transform: scale(0.94);
    transition-duration: var(--m-press);
  }

  .period {
    min-width: 132px;
    padding: 0 6px;
    text-align: center;
    font-size: 14px;
    font-weight: 600;
    white-space: nowrap;
  }

  /* ---- top row ---- */

  .top {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(260px, 1fr);
    gap: var(--s-5);
  }

  .figures {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 16px 36px;
  }

  .figures > div {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .figure {
    font-size: 36px;
    line-height: 1.1;
    font-weight: 500;
    letter-spacing: -0.035em;
  }

  .figure--sm {
    font-size: 22px;
    letter-spacing: -0.03em;
  }

  .of {
    font-size: 15px;
    letter-spacing: 0;
    color: var(--muted);
  }

  .delta {
    font-size: 13px;
    color: var(--muted);
  }

  /* ---- chart ---- */

  .chart {
    position: relative;
    padding-top: 22px;
  }

  .ceiling {
    position: absolute;
    top: 0;
    left: 0;
    font-size: 11px;
    color: var(--muted);
  }

  .cols {
    display: flex;
    gap: 10px;
    height: 200px;
    padding-top: 1px;
    border-top: 1px dashed var(--line-strong);
  }

  .chart--month .cols {
    gap: 3px;
  }

  .col {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    align-items: center;
    gap: 8px;
    padding: 0;
    border: 0;
    border-radius: 6px;
    background: transparent;
    color: inherit;
  }

  .stack {
    width: 100%;
    max-width: 44px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    border-bottom: 1px solid var(--line);
    transition: opacity var(--m-out) var(--ease);
  }

  .stack span {
    min-height: 2px;
  }

  .stack span:first-child {
    border-radius: 5px 5px 0 0;
  }

  .col--none .stack {
    height: 0;
    border-bottom-style: dashed;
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

  .day {
    font-size: 11px;
    color: var(--muted);
    text-align: center;
    transition: color var(--m-out) var(--ease);
  }

  .col--none .day {
    color: var(--faint);
  }

  .day.today {
    color: var(--ink);
    font-weight: 600;
  }

  /* Hovering a day dims the others, so the one you're on stands out. */
  @media (hover: hover) and (pointer: fine) {
    .cols:has(button.col:hover) button.col:not(:hover) .stack {
      opacity: 0.45;
    }

    button.col:hover .day {
      color: var(--ink);
    }
  }

  button.col:focus-visible {
    outline-offset: 3px;
  }

  /* month: label every 5th day so numbers never collide */
  .chart--month .col:not(:nth-child(5n + 1)) .day:not(.today) {
    visibility: hidden;
  }

  .legend {
    display: flex;
    gap: 16px;
    font-size: 13px;
    color: var(--muted);
  }

  .legend span {
    display: inline-flex;
    align-items: center;
    gap: 7px;
  }

  .k {
    width: 18px;
    height: 10px;
    border-radius: 3px;
  }

  /* ---- where the time went ---- */

  .projects {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  .pname {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    margin-bottom: 6px;
    font-size: 14px;
  }

  .pname a,
  .pname .none {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
  }

  .pname a {
    color: var(--ink);
    text-decoration: underline;
    text-decoration-color: transparent;
    text-underline-offset: 4px;
    transition: text-decoration-color var(--m-out) var(--ease);
  }

  @media (hover: hover) and (pointer: fine) {
    .pname a:hover {
      color: var(--ink);
      text-decoration-color: currentColor;
      transition-duration: var(--m-in);
    }
  }

  .pname .none {
    color: var(--muted);
    font-weight: 500;
  }

  .pname .mono {
    color: var(--muted);
    font-size: 13px;
  }

  .pbar {
    display: block;
    height: 6px;
    border-radius: 3px;
    background: var(--raised);
  }

  .pbar span {
    display: block;
    height: 100%;
    min-width: 3px;
    border-radius: 3px;
    background: var(--ink);
  }

  .more {
    font-size: 13px;
    color: var(--muted);
  }

  /* ---- day by day ---- */

  .days {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .days > li {
    scroll-margin-top: 16px;
    border-top: 1px solid var(--line);
    transition: background-color 600ms var(--ease);
  }

  .days > li.flash {
    background: var(--raised);
    transition-duration: var(--m-in);
  }

  .entry {
    display: grid;
    grid-template-columns: 56px minmax(0, 1fr) auto;
    gap: 16px;
    padding: 16px 12px;
    margin: 0 -12px;
    border-radius: var(--r-control);
  }

  .when {
    display: flex;
    flex-direction: column;
    line-height: 1.1;
  }

  .dnum {
    font-size: 26px;
    font-weight: 500;
    letter-spacing: -0.03em;
  }

  .wd {
    margin-top: 4px;
    font-size: 12px;
    color: var(--muted);
  }

  .body {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }

  .summary {
    font-size: 15px;
    text-wrap: pretty;
  }

  .chips {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 28px;
    padding: 0 10px;
    border: 1px solid var(--line-strong);
    border-radius: 999px;
    background: var(--raised);
    font-size: 13px;
    font-weight: 500;
    color: var(--ink);
    text-decoration: none;
    transition:
      border-color var(--m-out) var(--ease),
      transform var(--m-out) var(--ease);
  }

  .chip .mono {
    font-size: 12px;
    font-weight: 400;
    color: var(--muted);
  }

  .chip--none {
    color: var(--muted);
  }

  @media (hover: hover) and (pointer: fine) {
    a.chip:hover {
      border-color: var(--ink);
      color: var(--ink);
      transform: translateY(-1px);
      transition-duration: var(--m-in);
    }
  }

  a.chip:active {
    transform: translateY(0) scale(0.98);
    transition-duration: var(--m-press);
  }

  .chip-more {
    display: inline-flex;
    align-items: center;
    font-size: 13px;
    color: var(--muted);
  }

  .meta {
    font-size: 13px;
    color: var(--muted);
  }

  .sum {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 8px;
    padding-top: 2px;
    font-size: 15px;
  }

  .sum .split {
    width: 64px;
    height: 4px;
  }

  .quiet {
    display: flex;
    align-items: center;
    gap: 12px;
    min-height: 44px;
    padding: 0 12px;
    margin: 0 -12px;
    border-radius: var(--r-control);
    font-size: 13px;
    color: var(--muted);
  }

  .quiet-rule {
    flex: 1;
    border-top: 1px dashed var(--line-strong);
  }

  @media (max-width: 1000px) {
    .top {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  @media (max-width: 640px) {
    .page-actions {
      width: 100%;
    }

    .stepper {
      flex: 1;
      justify-content: space-between;
    }

    .entry {
      grid-template-columns: minmax(0, 1fr) auto;
      grid-template-areas:
        'when sum'
        'body body';
      gap: 10px 16px;
    }

    .when {
      grid-area: when;
      flex-direction: row;
      align-items: baseline;
      gap: 8px;
    }

    .dnum {
      font-size: 20px;
    }

    .body {
      grid-area: body;
    }

    .sum {
      grid-area: sum;
    }

    .cols {
      gap: 6px;
      height: 160px;
    }

    .chart--month .cols {
      gap: 2px;
    }

    .figure {
      font-size: 30px;
    }
  }
</style>
