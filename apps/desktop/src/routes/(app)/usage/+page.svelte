<script lang="ts">
  import { onMount } from 'svelte';
  import { formatShortDay, localDate } from '#lib/api.ts';
  import { dashboard, historyMessage } from '#lib/live.svelte.ts';
  import { projectHref } from '#lib/dashboard.ts';
  import {
    byPrice,
    compactTokens,
    exact,
    isUsageRange,
    percent,
    tokenKinds,
    usageRanges,
    usageView,
    usd,
    withoutCache,
    type UsageRange
  } from '#lib/usage.ts';
  import UsageColumns from '#lib/components/UsageColumns.svelte';
  import UsageList from '#lib/components/UsageList.svelte';

  const d = $derived(dashboard());

  let range = $state<UsageRange>('30d');
  // Cache reads dwarf everything else, so they can be left out of the token counts. Hit rate
  // and savings always come from the full numbers; they're about the cache.
  let cache = $state(true);
  const full = $derived(d ? usageView(d.usage, range) : null);
  const v = $derived(!d || !full ? null : cache ? full : usageView(d.usage.map(withoutCache), range));
  const rangeLabel = $derived(usageRanges.find((r) => r.id === range)?.label.toLowerCase() ?? '');

  // The range is a per-computer convenience; it may not be stored (private window), which is fine.
  onMount(() => {
    try {
      const saved = localStorage.getItem('usage.range');
      if (isUsageRange(saved)) range = saved;
      cache = localStorage.getItem('usage.cache') !== 'off';
    } catch {}
  });

  function toggleCache() {
    cache = !cache;
    try {
      localStorage.setItem('usage.cache', cache ? 'on' : 'off');
    } catch {}
  }

  function setRange(r: UsageRange) {
    range = r;
    try {
      localStorage.setItem('usage.range', r);
    } catch {}
  }

  const period = $derived(
    !d || !v
      ? ''
      : range === 'all' || !v.days[0]
        ? `Since ${localDate(d.trackingSince).toLocaleDateString('en-GB', { day: 'numeric', month: 'long' })}`
        : `${formatShortDay(v.days[0].date)} to today`
  );

  // The plan, spread evenly over the days in the range (as on Home).
  const plan = $derived(d?.planMonthlyUsd ?? null);
  const paid = $derived(plan === null || !v ? null : (plan * v.days.length) / 30.4);

  const kinds = $derived(byPrice.filter((key) => (v?.tokens[key] ?? 0) > 0).map((key) => tokenKinds.find((k) => k.key === key)!));

  type Sort = 'cost' | 'tokens' | 'runs';
  const sorts: { id: Sort; label: string }[] = [
    { id: 'cost', label: 'Cost' },
    { id: 'tokens', label: 'Tokens' },
    { id: 'runs', label: 'Runs' }
  ];
  let modelSort = $state<Sort>('cost');

  const priceNote =
    "API prices. Claude Code's 1-hour cache writes are priced as 5-minute writes, so long sessions read slightly low.";
</script>

<svelte:head><title>Usage · Hindsight</title></svelte:head>

<header class="page-head">
  <div>
    <span class="eyebrow">{period}</span>
    <h1 class="page-title">Usage</h1>
  </div>
  <div class="page-actions">
    <label class="cache-toggle">
      <span id="cache-label">Cache</span>
      <button type="button" role="switch" class="switch" aria-checked={cache} aria-labelledby="cache-label" onclick={toggleCache}><span class="knob"></span></button>
    </label>
    <div class="segmented" role="group" aria-label="Date range">
      {#each usageRanges as r (r.id)}
        <button type="button" aria-pressed={range === r.id} onclick={() => setRange(r.id)}>{r.label}</button>
      {/each}
    </div>
  </div>
</header>

{#if !d || !v || !full}
  <p class="not-yet">{historyMessage()}</p>
{:else if full.total === 0}
  <section class="card empty" aria-labelledby="empty-title">
    <h2 id="empty-title" class="card-title card-title--sm">
      {range === 'all' ? 'No agent tokens yet' : `No agent tokens in the last ${rangeLabel}`}
    </h2>
    <p>Tokens come from finished agent runs: each one says which model it used and how many tokens it took.</p>
    {#if range !== 'all'}
      <button type="button" class="btn" onclick={() => setRange('all')}>Show all time</button>
    {/if}
  </section>
{:else}
  <section class="hero" aria-labelledby="hero-title">
    <div class="total">
      <span class="hero-label" id="hero-title">
        Tokens{cache ? '' : ' without cache'}, {rangeLabel}
        {#if d.source === 'local'}<span class="sample sample--field" title="The server couldn’t be reached, so this computer counted it">This computer</span>{/if}
      </span>
      <span class="hero-value" title="{exact(v.total)} tokens">{compactTokens(v.total)}</span>
      <span class="kinds" aria-hidden="true">
        {#each kinds as k (k.key)}
          {#if v.tokens[k.key]}<span class="tok-{k.key}" style:flex-grow={v.tokens[k.key]}></span>{/if}
        {/each}
      </span>
      <span class="hero-key">
        {#each kinds as k (k.key)}
          <span title="{exact(v.tokens[k.key])} tokens"><i class="tok-{k.key}"></i>{k.label} {percent(v.tokens[k.key] / v.total)}</span>
        {/each}
      </span>
    </div>

    <dl class="facts">
      <div title={v.unpriced > 0 ? `${priceNote} ${exact(v.unpriced)} tokens are from models without a price.` : priceNote}>
        <dt>At API prices</dt>
        <dd class="fact">{usd(v.cost)}</dd>
      </div>
      <div title={plan !== null ? `Your $${plan} a month plan, over ${v.days.length} days` : undefined}>
        <dt>What you paid</dt>
        {#if paid !== null}
          <dd class="fact">{usd(paid)}</dd>
        {:else}
          <dd class="fact"><a class="set-plan" href="/settings">Set your plan</a></dd>
        {/if}
      </div>
      <div title="Cache reads over everything sent to the model: input, cache reads and cache writes">
        <dt>Cache hit rate</dt>
        <dd class="fact">{percent(full.hitRate)}</dd>
      </div>
      <div title="What the cache reads would have cost at the input price, minus what they cost">
        <dt>Cache savings</dt>
        <dd class="fact">{usd(full.saved)}</dd>
      </div>
    </dl>
  </section>

  <section class="card" aria-labelledby="time-title">
    <div class="card-head">
      <h2 id="time-title" class="card-title">Tokens per {v.days.length > 92 ? 'week' : 'day'}</h2>
    </div>
    <UsageColumns days={v.days} />
  </section>

  <section class="card" aria-labelledby="models-title">
    <div class="card-head">
      <h2 id="models-title" class="card-title">Models</h2>
      <div class="segmented segmented--sm" role="group" aria-label="Sort models by">
        {#each sorts as s (s.id)}
          <button type="button" aria-pressed={modelSort === s.id} onclick={() => (modelSort = s.id)}>{s.label}</button>
        {/each}
      </div>
    </div>
    <UsageList rows={v.models} name="Model" sort={modelSort} none="These days were counted before models were kept." />
  </section>

  <div class="duo">
    <section class="card" aria-labelledby="agents-title">
      <div class="card-head">
        <h2 id="agents-title" class="card-title card-title--sm">Agents</h2>
      </div>
      <UsageList rows={v.agents} name="Agent" sort="tokens" compact none="These days were counted before agents were kept." />
    </section>

    <section class="card" aria-labelledby="projects-title">
      <div class="card-head">
        <h2 id="projects-title" class="card-title card-title--sm">Projects</h2>
      </div>
      <UsageList
        rows={v.projects.slice().sort((a, b) => b.total - a.total).slice(0, Math.max(3, v.agents.length) + 1)}
        name="Project"
        sort="tokens"
        compact
        limit={Math.max(3, v.agents.length)}
        href={(r) => (r.key === 'No project' ? null : projectHref(r.key))}
        none="No project carried tokens in this range."
      />
    </section>
  </div>
{/if}

<style>
  /* ---- the dark headline panel, as on Home ---- */

  .hero {
    /* The same four colours on the dark panel: the accent, white, the panel's grey, and a
       pale step of the accent towards white. */
    --tok-cache-read: var(--accent);
    --tok-input: var(--field-ink);
    --tok-cache-write: var(--field-muted);
    --tok-output: color-mix(in oklab, var(--accent) 50%, var(--field-ink));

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

  .kinds {
    display: flex;
    gap: 2px;
    height: 10px;
    max-width: 440px;
    margin-top: 10px;
  }

  .kinds > span {
    min-width: 3px;
    border-radius: 3px;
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

  .facts {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    margin: 0;
    border-left: 1px solid var(--field-line);
  }

  .facts > div {
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 4px;
    min-width: 0;
    padding: 20px 0 20px 28px;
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
    font-size: 30px;
    line-height: 1.15;
    font-weight: 500;
    letter-spacing: -0.03em;
    font-variant-numeric: tabular-nums;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .set-plan {
    font-size: 20px;
    letter-spacing: -0.02em;
    color: var(--field-ink);
    text-decoration-color: var(--field-muted);
    text-underline-offset: 4px;
  }

  @media (hover: hover) and (pointer: fine) {
    .set-plan:hover {
      color: var(--field-ink);
      text-decoration-color: var(--field-ink);
    }
  }

  /* ---- cards ---- */

  /* Agents and Projects end level: Projects shows as many rows as Agents (three at least). */
  .duo {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--s-4);
    align-items: stretch;
  }

  .empty {
    align-items: flex-start;
    padding: 32px;
  }

  .empty p {
    max-width: 60ch;
    font-size: 15px;
    color: var(--muted);
  }

  .segmented--sm {
    background: var(--bg);
  }

  /* ---- the cache switch, as in Settings ---- */

  .cache-toggle {
    display: inline-flex;
    align-items: center;
    gap: 10px;
    min-height: 44px;
    padding: 0 4px;
    font-size: 14px;
    color: var(--muted);
    cursor: pointer;
    user-select: none;
  }

  .switch {
    position: relative;
    flex-shrink: 0;
    width: 44px;
    height: 26px;
    padding: 0;
    border: 0;
    border-radius: 999px;
    background: var(--faint);
    transition: background-color 180ms var(--ease);
  }

  .switch[aria-checked='true'] {
    background: var(--accent);
  }

  .knob {
    position: absolute;
    top: 3px;
    left: 3px;
    width: 20px;
    height: 20px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgb(0 0 0 / 0.25);
    transition:
      transform 180ms var(--ease),
      width 90ms var(--ease);
  }

  .switch[aria-checked='true'] .knob {
    transform: translateX(18px);
  }

  .switch:active .knob {
    width: 24px;
  }

  .switch[aria-checked='true']:active .knob {
    transform: translateX(14px);
  }

  @media (hover: hover) and (pointer: fine) {
    .cache-toggle:hover {
      color: var(--ink);
    }
  }

  .segmented--sm button {
    min-height: 32px;
    padding: 0 12px;
    font-size: 13px;
  }

  @media (max-width: 1080px) {
    .hero {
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

  @media (max-width: 860px) {
    .duo {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  @media (max-width: 640px) {
    .page-title {
      font-size: 34px;
    }

    .page-actions .segmented {
      width: 100%;
    }

    .page-actions .segmented button {
      flex: 1;
      padding: 0 8px;
    }

    .hero {
      padding: 24px 20px;
      gap: 24px;
    }

    .fact {
      font-size: 24px;
    }

    .card,
    .empty {
      padding: 20px;
    }
  }
</style>
