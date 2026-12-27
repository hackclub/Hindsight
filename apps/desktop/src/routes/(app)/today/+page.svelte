<script lang="ts">
  import { effort, formatDay, formatDuration, isoDay, openNote, type Recap } from '#lib/api.ts';
  import { dashboard, historyMessage, live, refresh } from '#lib/live.svelte.ts';
  import * as mock from '#lib/mock.ts';
  import DaemonDown from '#lib/components/DaemonDown.svelte';
  import ProjectBars from '#lib/components/ProjectBars.svelte';
  import Timeline from '#lib/components/Timeline.svelte';
  import { scrollWindow } from '#lib/scrollWindow.ts';
  import TimeDonut from '#lib/components/TimeDonut.svelte';

  // Only today. The time split is the official recap; the timeline, stats and notes are this
  // computer's rollup of today.
  const d = $derived(dashboard());
  const t = $derived(d?.today ?? null);
  const recap: Recap | null = $derived(live.inApp ? live.recap : mock.recapToday);

  const day = $derived(recap?.date ?? isoDay(new Date()));
  const hand = $derived(recap?.human_seconds ?? 0);
  const ai = $derived(recap?.ai_assisted_seconds ?? 0);
  const test = $derived(recap?.testing_seconds ?? 0);
  const away = $derived(recap?.unattended_seconds ?? 0);
  const counted = $derived(effort({ hand, ai, test }));
  const projectRows = $derived(
    (recap?.projects ?? []).map((p) => ({
      name: p.project,
      hand: p.human_seconds,
      ai: p.ai_assisted_seconds,
      test: p.testing_seconds ?? 0
    }))
  );

  const timelineCounted = $derived(
    (t?.sessions ?? [])
      .filter((s) => s.counted)
      .reduce((sum, s) => {
        const [ah, am] = s.start.split(':').map(Number);
        const [bh, bm] = s.end.split(':').map(Number);
        return sum + (s.seconds ?? (bh * 60 + bm - ah * 60 - am) * 60);
      }, 0)
  );

  function note() {
    if (live.inApp) void openNote();
  }
</script>

<svelte:head><title>Today · Hindsight</title></svelte:head>

<header class="page-head">
  <div>
    <span class="eyebrow">{formatDay(day)}</span>
    <h1 class="page-title">Today</h1>
  </div>
</header>

{#if live.error}
  <DaemonDown onretry={refresh} />
{/if}

<div class="top">
  <section class="card" aria-labelledby="time-title">
    <div class="card-head">
      <div>
        <h2 id="time-title" class="card-title">Time today</h2>
        {#if recap?.estimated}
          <span class="card-sub">Estimated on this computer: the server isn’t reachable</span>
        {:else if !recap && live.recapError && !live.error}
          <span class="card-sub">Couldn’t load today’s time: {live.recapError}</span>
        {/if}
      </div>
    </div>
    <TimeDonut {hand} {ai} {test} {away} />
  </section>

  <section class="card" aria-labelledby="proj-title">
    <div class="card-head">
      <h2 id="proj-title" class="card-title">Projects today</h2>
      <span class="key" aria-hidden="true"><i class="k-hand"></i>Hands-on<i class="k-ai"></i>Watching<i class="k-test"></i>Testing</span>
    </div>
    <ProjectBars rows={projectRows} />
  </section>
</div>

<div class="row">
  <section class="card timeline-card" aria-labelledby="timeline-title">
    <div class="card-head">
      <div class="title-group">
        <h2 id="timeline-title" class="card-title">Timeline</h2>
        <span class="mono counted">{formatDuration(timelineCounted)} counted</span>
      </div>
    </div>

    {#if !t}
      <p class="empty">{historyMessage()}</p>
    {:else if t.sessions.length === 0}
      <p class="empty">Nothing on the timeline yet.</p>
    {:else}
      <Timeline sessions={t.sessions} markers={t.markers} now={t.now} />
    {/if}

    <dl class="stats">
      <div><dt>prompts</dt><dd>{t?.stats.prompts ?? 0}</dd></div>
      <div><dt>diffs reviewed</dt><dd>{t?.stats.diffsReviewed ?? 0}</dd></div>
      <div><dt>check-ins</dt><dd>{recap?.checkins ?? t?.stats.checkins ?? 0}</dd></div>
      <div><dt>commits</dt><dd>{t?.stats.commits ?? 0}</dd></div>
      <div><dt>agent running</dt><dd>{formatDuration(t?.stats.agentSeconds ?? 0)}</dd></div>
    </dl>
  </section>

  <section class="card byte-card" aria-labelledby="notes-title">
    <div class="byte-line">
      <img src="/byte/byte-happy.png" alt="" width="88" height="84" draggable="false" />
      <p>{d?.byteLine ?? 'Jot down what you’re steering the agent toward. Notes go into your recap.'}</p>
    </div>
    <div>
      <div class="card-head notes-head">
        <h2 id="notes-title" class="notes-title">Your notes today</h2>
      </div>
      {#if t && t.notes.length}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling region must be reachable by keyboard) -->
        <div class="notes-window" role="region" aria-label="Notes today" tabindex="0" use:scrollWindow>
          <ul class="notes">
            {#each [...t.notes].reverse() as n, i (n.at + i)}
              <li><span class="mono">{n.at}</span><span>{n.text}</span></li>
            {/each}
          </ul>
        </div>
      {:else}
        <p class="empty">No notes yet.</p>
      {/if}
    </div>
    <button class="btn btn--block note-btn" type="button" onclick={note}>Write a note</button>
  </section>
</div>

<style>
  .top {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.25fr);
    gap: var(--s-4);
    align-items: stretch;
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

  .key i + i,
  .k-ai,
  .k-test {
    margin-left: 8px;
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

  .row {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(300px, 1fr);
    gap: var(--s-4);
    align-items: stretch;
  }

  .empty {
    font-size: 14px;
    color: var(--muted);
  }

  .title-group {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 6px 12px;
  }

  .counted {
    font-size: 13px;
    color: var(--accent);
  }

  .timeline-card {
    gap: 20px;
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(96px, 1fr));
    gap: var(--s-3) 0;
    margin: auto 0 0;
    padding-top: 16px;
    border-top: 1px solid var(--line);
  }

  .stats div {
    display: flex;
    flex-direction: column-reverse;
    gap: 2px;
  }

  .stats dd {
    margin: 0;
    font-size: 22px;
    font-weight: 500;
    letter-spacing: -0.03em;
  }

  .stats dt {
    font-size: 13px;
    color: var(--muted);
  }

  /* ---- Byte ---- */

  .byte-line {
    display: flex;
    align-items: center;
    gap: 14px;
  }

  .byte-line img {
    width: 88px;
    height: auto;
    flex-shrink: 0;
  }

  .byte-line p {
    font-size: 16px;
    line-height: 23px;
    font-weight: 500;
    text-wrap: pretty;
  }

  .notes-head {
    margin-bottom: 6px;
    align-items: center;
  }

  .notes-title {
    font-size: 15px;
    font-weight: 600;
  }

  /* Many or long notes scroll inside their own window; the card keeps its height. */
  .notes-window {
    position: relative;
    max-height: 300px;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: thin;
    scrollbar-color: var(--line-strong) transparent;
  }

  .notes-window:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: var(--r-control);
  }

  .notes {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .notes li {
    display: grid;
    grid-template-columns: 44px 1fr;
    gap: 12px;
    padding: 10px 0;
    border-top: 1px solid var(--line);
    font-size: 14px;
    line-height: 20px;
    overflow-wrap: anywhere;
  }

  .notes li:last-child {
    border-bottom: 1px solid var(--line);
  }

  .notes .mono {
    padding-top: 1px;
    font-size: 12px;
    color: var(--muted);
  }

  .note-btn {
    margin-top: auto;
  }

  @media (max-width: 1080px) {
    .top,
    .row {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  @media (max-width: 640px) {
    .page-title {
      font-size: 34px;
    }

    .card {
      padding: 20px;
    }
  }
</style>
