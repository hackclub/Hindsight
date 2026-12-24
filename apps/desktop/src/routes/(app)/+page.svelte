<script lang="ts">
  import { effort, formatDuration, formatShortDay, localDate, percents, percentWords } from '#lib/api.ts';
  import { dashboard, displayName, historyMessage, live } from '#lib/live.svelte.ts';
  import { streaks, type Overview } from '#lib/dashboard.ts';
  import * as mock from '#lib/mock.ts';
  import ActivityCalendar from '#lib/components/ActivityCalendar.svelte';
  import ProjectBars from '#lib/components/ProjectBars.svelte';
  import Ranks from '#lib/components/Ranks.svelte';
  import StreakFlame, { flameLit } from '#lib/components/StreakFlame.svelte';
  import TimeDonut from '#lib/components/TimeDonut.svelte';

  // Everything at once, for the selected range.
  const d = $derived(dashboard());

  let range = $state<mock.Range>('7d');
  const o: Overview | null = $derived(d ? d.overview(range) : null);
  const history = $derived(d?.activity ?? []);
  const streak = $derived(streaks(history));

  const pcts = $derived(o ? percents(o) : { hand: 0, ai: 0, test: 0 });
  const from = $derived(range === 'all' ? null : (o?.days[0]?.date ?? null));
  const period = $derived(
    !d || !o
      ? ''
      : range === 'all' || !o.days[0]
        ? `Since ${localDate(d.trackingSince).toLocaleDateString('en-GB', { day: 'numeric', month: 'long' })}`
        : `${formatShortDay(o.days[0].date)} to today`
  );

  const top = <T extends { seconds: number }>(xs: T[]): T | null =>
    xs.reduce<T | null>((a, b) => (b.seconds > (a?.seconds ?? 0) ? b : a), null);
  const topProject = $derived(top((o?.projects ?? []).map((p) => ({ name: p.name, seconds: effort(p) }))));
  const topLanguage = $derived(top((o?.languages ?? []).filter((l) => !l.other)));
  const topTool = $derived(top(o?.tools ?? []));

  const busiestWeekday = $derived.by(() => {
    const sums = Array(7).fill(0);
    const counts = Array(7).fill(0);
    for (const day of history) {
      const w = localDate(day.date).getDay();
      sums[w] += effort(day);
      counts[w] += 1;
    }
    const best = sums.map((s, i) => s / Math.max(1, counts[i])).reduce((b, v, i, a) => (v > a[b] ? i : b), 0);
    return {
      name: new Date(2026, 10, 15 + best).toLocaleDateString('en-GB', { weekday: 'long' }),
      seconds: sums[best] / Math.max(1, counts[best])
    };
  });

  const name = $derived(live.inApp ? displayName() : 'orpheus');
  const greeting = $derived.by(() => {
    const h = new Date().getHours();
    return h < 5 ? 'Up late' : h < 12 ? 'Good morning' : h < 18 ? 'Good afternoon' : 'Good evening';
  });

  const share = (s: number) => (o && o.counted ? Math.round((s / o.counted) * 100) : 0);
  const oneDecimal = (v: number | null) => (v === null ? '–' : v.toFixed(1));
  // Against the period before: fewer reprompts means the agent landed it sooner.
  const steerTrend = $derived.by(() => {
    const s = o?.steering;
    if (!s || s.reprompts === null || s.repromptsBefore === null) return null;
    if (s.reprompts < s.repromptsBefore) return `↓ from ${s.repromptsBefore.toFixed(1)}`;
    if (s.reprompts > s.repromptsBefore) return `↑ from ${s.repromptsBefore.toFixed(1)}`;
    return null;
  });
</script>

<svelte:head><title>Home · Hindsight</title></svelte:head>

<header class="page-head">
  <div>
    <span class="eyebrow">{period}</span>
    <h1 class="page-title">{greeting}{name ? `, ${name}` : ''}</h1>
  </div>
  <div class="page-actions">
    <div class="segmented" role="group" aria-label="Date range">
      {#each mock.ranges as r (r.id)}
        <button type="button" aria-pressed={range === r.id} onclick={() => (range = r.id)}>{r.label}</button>
      {/each}
    </div>
  </div>
</header>

{#if !d || !o}
  <p class="not-yet">{historyMessage()}</p>
{:else}
<section class="hero" aria-labelledby="hero-title">
  <div class="total">
    <span class="hero-label" id="hero-title">
      Effort, {mock.ranges.find((r) => r.id === range)?.label.toLowerCase()}
      {#if d.source === 'local'}<span class="sample sample--field" title="The server couldn’t be reached, so this computer counted it">This computer</span>{/if}
    </span>
    <span class="hero-value">{formatDuration(o.counted)}</span>
    <span class="split hero-split" role="img" aria-label={percentWords(o)}>
      <span class="hand" style:flex-grow={o.hand}></span>
      <span class="ai" style:flex-grow={o.ai}></span>
      {#if o.test}<span class="test" style:flex-grow={o.test}></span>{/if}
    </span>
    <span class="hero-key">
      <span><i class="k-hand"></i>{pcts.hand}% hands-on</span>
      <span><i class="k-ai"></i>{pcts.ai}% watching</span>
      <span><i class="k-test"></i>{pcts.test}% testing</span>
    </span>
  </div>

  <dl class="facts">
    <div>
      <dt>Top project</dt>
      <dd class="fact">{topProject?.name ?? '–'}</dd>
      <dd class="fact-sub mono">{topProject ? formatDuration(topProject.seconds) : 'nothing counted yet'}</dd>
    </div>
    <div>
      <dt>Top language</dt>
      <dd class="fact">{topLanguage?.name ?? '–'}</dd>
      <dd class="fact-sub mono">{topLanguage ? `${share(topLanguage.seconds)}% of counted` : '–'}</dd>
    </div>
    <div>
      <dt>Top tool</dt>
      <dd class="fact">{topTool?.name ?? '–'}</dd>
      <dd class="fact-sub mono">{topTool ? `${share(topTool.seconds)}% of counted` : '–'}</dd>
    </div>
    <div>
      <dt>Best day</dt>
      <dd class="fact">{o.bestDay ? formatShortDay(o.bestDay.date) : '–'}</dd>
      <dd class="fact-sub mono">{o.bestDay ? formatDuration(effort(o.bestDay)) : '–'}</dd>
    </div>
  </dl>
</section>

<div class="duo">
  <section class="card" aria-labelledby="projects-title">
    <div class="card-head">
      <h2 id="projects-title" class="card-title">Projects</h2>
      <span class="head-end">
        <span class="key" aria-hidden="true"><i class="k-hand"></i>Hands-on <i class="k-ai"></i>Watching <i class="k-test"></i>Testing</span>
      </span>
    </div>
    <ProjectBars rows={o.projects} />
  </section>

  <section class="card" aria-labelledby="split-title">
    <div class="card-head">
      <div>
        <h2 id="split-title" class="card-title">Where the time went</h2>
        <span class="card-sub">{o.activeDays} active day{o.activeDays === 1 ? '' : 's'}, {formatDuration(o.activeDays ? o.counted / o.activeDays : 0)} on each</span>
      </div>
    </div>
    <TimeDonut hand={o.hand} ai={o.ai} test={o.test} away={o.away} size={168} />
  </section>
</div>

<div class="duo duo--even">
  {#each [{ id: 'lang', title: 'Languages', rows: o.languages, none: 'Nothing counted in this range.' }, { id: 'tools', title: 'Tools', rows: o.tools, none: 'Nothing counted in this range.' }] as list (list.id)}
    <section class="card" aria-labelledby="{list.id}-title">
      <div class="card-head">
        <h2 id="{list.id}-title" class="card-title card-title--sm">{list.title}</h2>
      </div>
      <Ranks rows={list.rows} total={o.counted} none={list.none} />
    </section>
  {/each}
</div>

<div class="duo duo--cal">
  <section class="card" aria-labelledby="cal-title">
    <div class="card-head">
      <h2 id="cal-title" class="card-title">Every day</h2>
    </div>
    <ActivityCalendar days={history} {from} />
  </section>

  <section class="card habits" aria-labelledby="habits-title">
    <div class="card-head">
      <h2 id="habits-title" class="card-title card-title--sm">Habits</h2>
    </div>
    <div class="streak">
      <!-- The same flame as beside your name, at 48 for the whole box so the Inferno stands
           about as tall as the digits. The number says the count; unlit under 3 days. -->
      <span class="streak-flame" class:streak-flame--out={!flameLit(streak.current)}>
        <StreakFlame days={streak.current} size={48} />
      </span>
      <span class="streak-value">{streak.current}</span>
      <span class="streak-label">day{streak.current === 1 ? '' : 's'} in a row</span>
    </div>
    <dl class="kv">
      <div><dt>Longest run</dt><dd class="mono">{streak.best} day{streak.best === 1 ? '' : 's'}</dd></div>
      <div><dt>Busiest day</dt><dd>{busiestWeekday.seconds ? `${busiestWeekday.name}s` : '–'}</dd></div>
      <div><dt>Typical {busiestWeekday.name}</dt><dd class="mono">{formatDuration(busiestWeekday.seconds)}</dd></div>
    </dl>
  </section>
</div>

<div class="duo duo--even">
  <section class="card" aria-labelledby="steer-title">
    <div class="card-head">
      <h2 id="steer-title" class="card-title card-title--sm">How you steer</h2>
    </div>
    <div class="steer-lead" title="Prompts after the first, per agent session">
      <span class="steer-value">{oneDecimal(o.steering.reprompts)}</span>
      <span class="steer-label">
        reprompts per session
        {#if steerTrend}<span class="trend">{steerTrend}</span>{/if}
      </span>
    </div>
    <dl class="kv steer-kv">
      <div title="AI-written lines still there a week later">
        <dt>AI code kept</dt>
        <dd class="mono">{o.steering.keptAi === null ? '–' : `${o.steering.keptAi}%`}</dd>
      </div>
      <div title="Share of committed lines you typed yourself">
        <dt>Code by you</dt>
        <dd class="mono">{o.steering.ownCode === null ? '–' : `${o.steering.ownCode}%`}</dd>
      </div>
      <div title="Times you sent a file back to the agent">
        <dt>Rework rounds</dt>
        <dd class="mono">{o.steering.rework}</dd>
      </div>
      <div title="A tool call failed, you told the agent what to do, and it then worked">
        <dt>Failures you steered through</dt>
        <dd class="mono">{o.steering.fixLoops}</dd>
      </div>
      <div title="Check-ins answered for Byte">
        <dt>Check-ins</dt>
        <dd class="mono">{o.steering.checkins}</dd>
      </div>
    </dl>
  </section>

  <section class="card" aria-labelledby="tokens-title">
    <div class="card-head">
      <h2 id="tokens-title" class="card-title card-title--sm">Tokens and cost</h2>
      <a class="more" href="/usage">
        By model and day
        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 3.5 10.5 8 6 12.5" /></svg>
      </a>
    </div>
    <dl class="kv money">
      <div><dt>Tokens</dt><dd class="mono">{o.tokens.total}</dd></div>
      <div><dt>At API prices</dt><dd class="mono">{o.tokens.apiPrice}</dd></div>
      <div class="paid" title="Your plan, split across the days in this range">
        <dt>What you paid</dt>
        <dd class="mono">{#if o.tokens.paid}{o.tokens.paid}{:else}<a href="/settings">Set your plan</a>{/if}</dd>
      </div>
    </dl>
  </section>
</div>
{/if}

<style>
  /* ---- the dark headline panel ---- */

  .hero {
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
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: 14px;
    color: var(--field-muted);
  }

  .sample--field {
    background: var(--field-line);
    color: var(--field-muted);
  }

  .hero-value {
    font-size: clamp(48px, 6vw, 76px);
    line-height: 1;
    font-weight: 500;
    letter-spacing: -0.05em;
    font-variant-numeric: tabular-nums;
  }

  .hero-split {
    height: 10px;
    margin-top: 10px;
    max-width: 440px;
  }

  .hero-split > span {
    border-radius: 3px;
  }

  .hero .split .hand {
    background: var(--field-ink);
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
    border-radius: 3px;
  }

  .hero .k-hand {
    background: var(--field-ink);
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
    gap: 2px;
    min-width: 0;
    padding: 18px 0 18px 28px;
  }

  .facts > div:nth-child(-n + 2) {
    border-bottom: 1px solid var(--field-line);
  }

  .facts dt {
    font-size: 13px;
    color: var(--field-muted);
  }

  .facts dd {
    margin: 0;
  }

  .fact {
    font-size: 24px;
    font-weight: 500;
    letter-spacing: -0.03em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .fact-sub {
    font-size: 12px;
    color: var(--field-muted);
  }

  /* ---- rows ---- */

  .duo {
    display: grid;
    grid-template-columns: minmax(0, 1.4fr) minmax(0, 1fr);
    gap: var(--s-4);
    align-items: stretch;
  }

  .duo--even {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .duo--cal {
    grid-template-columns: minmax(0, 2.2fr) minmax(240px, 1fr);
  }

  .head-end {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 6px;
  }

  .key {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--muted);
    white-space: nowrap;
  }

  .key i {
    width: 10px;
    height: 10px;
    border-radius: 3px;
  }

  .key .k-ai,
  .key .k-test {
    margin-left: 6px;
  }

  .k-hand {
    background: var(--ink);
  }

  .k-ai {
    background: var(--accent);
  }

  .k-test {
    background: var(--test);
  }

  /* ---- habits ---- */

  .habits {
    justify-content: space-between;
  }

  .streak {
    display: flex;
    align-items: baseline;
    gap: 10px;
  }

  .streak-value {
    font-size: 64px;
    line-height: 1;
    font-weight: 500;
    letter-spacing: -0.05em;
    color: var(--accent);
    font-variant-numeric: tabular-nums;
  }

  .streak-label {
    font-size: 15px;
    font-weight: 500;
  }

  /* It has no text, so its bottom edge sits on the number's baseline. */
  .streak-flame {
    display: flex;
    flex-shrink: 0;
    color: var(--accent);
  }

  .streak-flame--out {
    color: var(--muted);
  }

  .habits .kv dt {
    color: var(--ink);
  }

  /* ---- steering and cost ---- */

  .steer-lead {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .steer-value {
    font-size: 40px;
    line-height: 1.1;
    font-weight: 500;
    letter-spacing: -0.04em;
    font-variant-numeric: tabular-nums;
  }

  .steer-label {
    font-size: 14px;
    font-weight: 500;
  }

  .trend {
    margin-left: 6px;
    font-family: var(--mono);
    font-size: 12px;
    font-weight: 400;
    color: var(--muted);
  }

  .steer-kv dd {
    font-size: 15px;
  }

  .steer-kv dt,
  .money dt {
    color: var(--ink);
  }

  .money dd {
    font-size: 15px;
  }

  /* The way into the Usage tab, at the card's top right. */
  .more {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    min-height: 32px;
    font-size: 13px;
    font-weight: 500;
    text-decoration: none;
  }

  .more svg {
    width: 16px;
    height: 16px;
    transition: transform var(--m-out) var(--ease);
  }

  @media (hover: hover) and (pointer: fine) {
    .more:hover svg {
      transform: translateX(2px);
      transition-duration: var(--m-in);
    }
  }

  .money .paid dt {
    font-weight: 600;
  }

  .money .paid dd {
    color: var(--accent);
    font-weight: 500;
  }

  @media (max-width: 1080px) {
    .hero,
    .duo:not(.duo--even) {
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

  @media (max-width: 760px) {
    .duo--even {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  @media (max-width: 640px) {
    .page-title {
      font-size: 34px;
    }

    .hero {
      padding: 24px 20px;
      gap: 24px;
    }

    .card {
      padding: 20px;
    }

    .steer-value {
      font-size: 26px;
    }
  }
</style>
