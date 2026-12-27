<script lang="ts">
  import { onMount } from 'svelte';
  import {
    deleteSnapshotPicture,
    formatDay,
    formatShortDay,
    onSnapshotTaken,
    snapshotPictures,
    snapshotPictureUrl,
    takeSnapshot,
    verifySnapshotPicture
  } from '#lib/api.ts';
  import { dashboard, historyMessage, live, loadHistory } from '#lib/live.svelte.ts';
  import type { Snapshot } from '#lib/mock.ts';

  /** A picture belongs to the snapshot recorded within this long of it. */
  const MATCH_MS = 5_000;

  let taking = $state(false);
  let notice = $state<string | null>(null);
  /** Times (ms) of the pictures on this computer. */
  let pictures = $state<number[]>([]);
  /** The snapshot just taken, which enters once. */
  let fresh = $state<number | null>(null);

  const d = $derived(dashboard());
  /** Every snapshot, newest first, each with its picture when this computer has one. */
  const all = $derived.by<Snapshot[]>(() => {
    const list = d?.snapshots ?? [];
    const times = new Set(list.map((s) => s.ts));
    return list.map((s) => {
      if (s.picture || !live.inApp) return s;
      // Its own picture has its exact time; one with another snapshot's exact time is that one's.
      const near = pictures.filter((t) => t === s.ts || (!times.has(t) && Math.abs(t - s.ts) < MATCH_MS));
      const p = near.sort((a, b) => Math.abs(a - s.ts) - Math.abs(b - s.ts))[0];
      return { ...s, picture: p === undefined ? null : String(p) };
    });
  });

  // ---- sorting into projects ----

  /** Chips shown before the rest of the projects fold into "more". */
  const CHIPS = 6;

  type View = 'day' | 'project';
  interface ProjectGroup {
    name: string;
    items: Snapshot[];
  }

  /** Projects, the one with the newest snapshot first (`all` is newest first). */
  const projects = $derived.by<ProjectGroup[]>(() => {
    const by = new Map<string, Snapshot[]>();
    for (const s of all) {
      const items = by.get(s.project);
      if (items) items.push(s);
      else by.set(s.project, [s]);
    }
    return [...by].map(([name, items]) => ({ name, items }));
  });

  let chosen = $state<string | null>(null);
  let chosenView = $state<View>('day');
  /** A project that has no snapshots left (or a stale saved one) shows everything. */
  const active = $derived(chosen && projects.some((p) => p.name === chosen) ? chosen : null);
  const view = $derived<View>(active ? 'day' : chosenView);
  const chips = $derived.by(() => {
    const first = projects.slice(0, CHIPS);
    // The chosen project keeps its chip even when it is one of the folded ones.
    const extra = projects.slice(CHIPS).find((p) => p.name === active);
    return extra ? [...first, extra] : first;
  });
  const folded = $derived(projects.slice(CHIPS).filter((p) => p.name !== active));

  /** What the page shows: one project's snapshots, or all of them. */
  const snapshots = $derived(active ? all.filter((s) => s.project === active) : all);
  const latest = $derived(snapshots[0] ?? null);
  const earlier = $derived(
    Object.entries(
      snapshots.slice(1).reduce<Record<string, Snapshot[]>>((acc, s) => {
        (acc[s.date] ??= []).push(s);
        return acc;
      }, {})
    )
  );

  // Per-computer conveniences; they may not be stored (private window), which is fine.
  onMount(() => {
    try {
      chosen = localStorage.getItem('snapshots.project');
      if (localStorage.getItem('snapshots.view') === 'project') chosenView = 'project';
    } catch {}
  });

  function choose(project: string | null) {
    chosen = project;
    try {
      if (project) localStorage.setItem('snapshots.project', project);
      else localStorage.removeItem('snapshots.project');
    } catch {}
  }

  function setView(v: View) {
    chosenView = v;
    try {
      localStorage.setItem('snapshots.view', v);
    } catch {}
  }

  const weekAgo = $derived.by(() => {
    const t = new Date();
    t.setDate(t.getDate() - 6);
    return `${t.getFullYear()}-${String(t.getMonth() + 1).padStart(2, '0')}-${String(t.getDate()).padStart(2, '0')}`;
  });
  const thisWeek = $derived(snapshots.filter((s) => s.date >= weekAgo).length);

  async function loadPictures() {
    if (!live.inApp) return;
    try {
      pictures = await snapshotPictures();
    } catch {
      pictures = [];
    }
  }

  onMount(() => {
    void loadPictures();
    if (!live.inApp) return;
    const off = onSnapshotTaken(() => {
      void loadPictures();
      void loadHistory();
    });
    return () => void off.then((f) => f());
  });

  async function take() {
    if (!live.inApp || taking) return;
    taking = true;
    notice = null;
    try {
      const r = await takeSnapshot();
      fresh = r.ts;
      if (r.picture_error) notice = `Saved without a picture: ${r.picture_error}`;
      await Promise.all([loadPictures(), loadHistory()]);
    } catch (e) {
      notice = `Could not save the snapshot: ${e}`;
    } finally {
      taking = false;
    }
  }

  const branchOf = (s: Snapshot) => s.branch || (s.commit ? 'detached' : 'Repo not known');

  function pickFolded(e: Event & { currentTarget: HTMLSelectElement }) {
    const v = e.currentTarget.value;
    e.currentTarget.value = '';
    if (v) choose(v);
  }

  const ref = (s: Snapshot) => (s.commit ? `${s.branch || 'detached'} @ ${s.commit}` : 'Repo not known');
  const files = (n: number) => (n === 0 ? 'Clean' : `${n} file${n === 1 ? '' : 's'} uncommitted`);

  // ---- viewer ----

  let viewer = $state<HTMLDialogElement>();
  /** Which snapshot is open, by its time: a new one arriving moves every position in the list. */
  let openTs = $state<number | null>(null);
  let confirming = $state(false);
  /** The viewer steps through the snapshots the page shows. */
  const order = $derived(snapshots);
  const at = $derived(order.findIndex((s) => s.ts === openTs));
  const shown = $derived(order[at] ?? null);

  // ---- verifying a picture kept on this computer ----

  /** Off, pictures stay here until you verify one, which uploads it. */
  const keptHere = $derived(live.history?.settings.upload_pictures === false);
  let verifying = $state(false);
  /** Pictures verified while the page is open. */
  let verified = $state<number[]>([]);
  let verifyNote = $state<string | null>(null);

  async function verify() {
    if (!shown?.picture || verifying) return;
    const ts = Number(shown.picture);
    verifying = true;
    verifyNote = null;
    try {
      await verifySnapshotPicture(ts);
      verified = [...verified, ts];
      verifyNote = 'Uploaded. The server checked it is the picture taken with this snapshot.';
    } catch (e) {
      verifyNote = String(e);
    } finally {
      verifying = false;
    }
  }

  function open(ts: number) {
    openTs = ts;
    confirming = false;
    verifyNote = null;
    viewer?.showModal();
  }

  function step(by: number) {
    const n = order.length;
    if (n === 0) return;
    openTs = order[(Math.max(0, at) + by + n) % n].ts;
    confirming = false;
    verifyNote = null;
  }

  function keys(e: KeyboardEvent) {
    if (e.key === 'ArrowLeft') step(-1);
    else if (e.key === 'ArrowRight') step(1);
    else return;
    e.preventDefault();
  }

  async function remove() {
    if (!shown?.picture) return;
    if (!confirming) {
      confirming = true;
      return;
    }
    try {
      await deleteSnapshotPicture(Number(shown.picture));
      await loadPictures();
    } catch (e) {
      notice = `Could not delete the picture: ${e}`;
    }
    confirming = false;
  }
</script>

<svelte:head><title>Snapshots · Hindsight</title></svelte:head>

{#snippet frame(s: Snapshot, size: 'lg' | 'sm' | 'full')}
  {#if s.picture}
    <img
      src={snapshotPictureUrl(s.picture, size === 'sm')}
      alt="Your screen on {formatDay(s.date)} at {s.at}, {s.project}"
      loading={size === 'sm' ? 'lazy' : undefined}
      decoding="async"
      draggable="false"
    />
  {:else}
    <span class="blank" aria-hidden="true">
      <span class="mono">{s.commit || s.at}</span>
    </span>
  {/if}
{/snippet}

{#snippet shot(s: Snapshot, title: string, sub: string)}
  <button class="shot" type="button" onclick={() => open(s.ts)}>
    <span class="frame">{@render frame(s, 'sm')}</span>
    <span class="meta">
      <span class="top"><b>{title}</b><span class="mono">{s.at}</span></span>
      <span class="ref mono">{sub}</span>
    </span>
  </button>
{/snippet}

<header class="page-head">
  <div>
    <span class="eyebrow">
      {thisWeek} this week{#if projects.length > 1 && !active}&ensp;·&ensp;{projects.length} projects{/if}
    </span>
    <h1 class="page-title">Snapshots</h1>
  </div>
  <div class="page-actions">
    {#if projects.length > 1 && !active}
      <div class="segmented" role="group" aria-label="Show snapshots by">
        <button type="button" aria-pressed={view === 'day'} onclick={() => setView('day')}>Days</button>
        <button type="button" aria-pressed={view === 'project'} onclick={() => setView('project')}>Projects</button>
      </div>
    {/if}
    <button class="btn btn--primary" type="button" onclick={take} disabled={taking}>
      <svg width="18" height="18" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" aria-hidden="true">
        <path d="M2.8 6.6c0-.9.7-1.6 1.6-1.6h2l1.2-1.8h4.8L13.6 5h2c.9 0 1.6.7 1.6 1.6v8.2c0 .9-.7 1.6-1.6 1.6H4.4c-.9 0-1.6-.7-1.6-1.6z" />
        <circle cx="10" cy="10.6" r="3" />
      </svg>
      {taking ? 'Taking…' : 'Take snapshot'}
    </button>
  </div>
</header>

{#if notice}
  <p class="notice" role="status">{notice}</p>
{/if}

{#if !d}
  <p class="not-yet">{historyMessage()}</p>
{:else if !latest}
  <section class="empty">
    <img src="/byte/byte-nerd.png" alt="" width="96" height="92" draggable="false" />
    <h2 class="card-title">Catch it while it works</h2>
    <p>
      A snapshot keeps a picture of your screen with the branch and commit you were on. Only you
      can see the pictures, here and on the website.
    </p>
  </section>
{:else}
  {#if projects.length > 1}
    <div class="filters">
      <div class="chips" role="group" aria-label="Project">
        <button class="chip" type="button" aria-pressed={!active} onclick={() => choose(null)}>
          All projects<span class="mono">{all.length}</span>
        </button>
        {#each chips as p (p.name)}
          <button class="chip" type="button" aria-pressed={active === p.name} onclick={() => choose(p.name)}>
            {p.name}<span class="mono">{p.items.length}</span>
          </button>
        {/each}
        {#if folded.length}
          <label class="chip chip--more">
            <span>{folded.length} more</span>
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m3 4.5 3 3 3-3" /></svg>
            <select aria-label="More projects" value="" onchange={pickFolded}>
              <option value="" disabled>More projects</option>
              {#each folded as p (p.name)}
                <option value={p.name}>{p.name} ({p.items.length})</option>
              {/each}
            </select>
          </label>
        {/if}
      </div>
    </div>
  {/if}

  {#if view === 'project'}
    <section aria-labelledby="folders-title">
      <h2 id="folders-title" class="visually-hidden">Projects</h2>
      <ul class="grid">
        {#each projects as p (p.name)}
          {@const cover = p.items.find((s) => s.picture) ?? p.items[0]}
          <li>
            <button class="shot folder" type="button" onclick={() => choose(p.name)}>
              <span class="stack" data-depth={Math.min(p.items.length, 3)}>
                <span class="frame">{@render frame(cover, 'sm')}</span>
              </span>
              <span class="meta">
                <span class="top"><b>{p.name}</b><span class="mono">{p.items.length}</span></span>
                <span class="ref mono">Last {formatShortDay(p.items[0].date)} · {p.items[0].at}</span>
              </span>
            </button>
          </li>
        {/each}
      </ul>
    </section>
  {:else}
    <section class="latest card" class:fresh={fresh === latest.ts} aria-labelledby="latest-title">
      <button class="frame frame--lg" type="button" onclick={() => open(latest.ts)} aria-label="Open the latest snapshot">
        {@render frame(latest, 'lg')}
      </button>
      <div class="facts">
        <div>
          <span class="when mono">{formatDay(latest.date)} · {latest.at}</span>
          <h2 id="latest-title" class="card-title">{latest.project}</h2>
        </div>
        <dl class="kv">
          <div><dt>Branch</dt><dd class="mono">{latest.branch || (latest.commit ? 'detached' : '–')}</dd></div>
          <div><dt>Commit</dt><dd class="mono">{latest.commit || '–'}</dd></div>
          <div><dt>Working tree</dt><dd>{latest.commit ? files(latest.filesChanged) : '–'}</dd></div>
          <div><dt>Session</dt><dd class="mono">{latest.window}</dd></div>
        </dl>
        {#if !latest.picture && live.inApp}
          <p class="muted-line">No picture on this computer.</p>
        {/if}
      </div>
    </section>

    {#each earlier as [date, items] (date)}
      <section class="day" aria-labelledby="day-{date}">
        <h2 id="day-{date}" class="day-title">
          {formatDay(date)}<span class="mono">{items.length}</span>
        </h2>
        <ul class="grid">
          {#each items as s (s.ts)}
            <li>
              {#if active}
                {@render shot(s, branchOf(s), s.commit ? `${s.commit} · ${files(s.filesChanged)}` : `Session ${s.window}`)}
              {:else}
                {@render shot(s, s.project, ref(s))}
              {/if}
            </li>
          {/each}
        </ul>
      </section>
    {/each}
  {/if}
{/if}

<dialog
  class="viewer"
  bind:this={viewer}
  onkeydown={keys}
  onclick={(e) => e.target === viewer && viewer?.close()}
  aria-labelledby="viewer-title"
>
  {#if shown}
    <header class="v-bar">
      <div class="v-title">
        <h2 id="viewer-title">{shown.project}</h2>
        <span class="mono">{formatDay(shown.date)} · {shown.at}</span>
      </div>
      <div class="v-actions">
        <span class="mono count">{at + 1} / {order.length}</span>
        {#if shown.picture && live.inApp && keptHere}
          {@const done = verified.includes(Number(shown.picture))}
          <button class="v-btn" type="button" onclick={verify} disabled={verifying || done}>
            {done ? 'Verified' : verifying ? 'Verifying…' : 'Verify picture'}
          </button>
        {/if}
        {#if shown.picture && live.inApp}
          <button class="v-btn" class:danger={confirming} type="button" onclick={remove} onblur={() => (confirming = false)}>
            {confirming ? 'Delete it' : 'Delete picture'}
          </button>
        {/if}
        <button class="v-icon" type="button" onclick={() => viewer?.close()} aria-label="Close">
          <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><path d="M5 5l10 10M15 5 5 15" /></svg>
        </button>
      </div>
    </header>
    <div class="v-stage">
      {#if order.length > 1}
        <button class="v-icon v-step" type="button" onclick={() => step(-1)} aria-label="Previous snapshot">
          <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 4.5 6.5 10l5.5 5.5" /></svg>
        </button>
      {/if}
      <div class="v-picture">
        {#key shown.ts}{@render frame(shown, 'full')}{/key}
      </div>
      {#if order.length > 1}
        <button class="v-icon v-step" type="button" onclick={() => step(1)} aria-label="Next snapshot">
          <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8 4.5 13.5 10 8 15.5" /></svg>
        </button>
      {/if}
    </div>
    <footer class="v-foot mono">
      <span>{ref(shown)}</span>
      {#if shown.commit}<span>{files(shown.filesChanged)}</span>{/if}
      <span>Session {shown.window}</span>
      {#if verifyNote}<span class="v-note" role="status">{verifyNote}</span>{/if}
    </footer>
  {/if}
</dialog>

<style>
  .notice {
    padding: 12px 16px;
    border-radius: var(--r-control);
    background: var(--surface);
    font-size: 14px;
  }

  /* ---- a picture in its frame ---- */

  .frame {
    position: relative;
    display: block;
    aspect-ratio: 16 / 10;
    overflow: hidden;
    border-radius: 12px;
    background: var(--raised);
    transition: transform var(--m-out) var(--ease);
  }

  /* A hairline over the picture's edge, so a white screen doesn't melt into the page. */
  .frame::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: inherit;
    box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.08);
    pointer-events: none;
  }

  .frame :global(img) {
    width: 100%;
    height: 100%;
    object-fit: cover;
    object-position: top left;
    transition: transform 320ms var(--ease);
  }

  .blank {
    display: grid;
    place-items: center;
    width: 100%;
    height: 100%;
    background: var(--raised);
  }

  .blank span {
    font-size: clamp(22px, 3.2vw, 40px);
    letter-spacing: -0.02em;
    color: var(--line-strong);
  }

  .day .blank {
    background: var(--surface);
  }

  /* ---- latest ---- */

  .latest {
    display: grid;
    grid-template-columns: minmax(0, 1.85fr) minmax(240px, 1fr);
    gap: var(--s-5);
    align-items: start;
    padding: var(--s-3);
  }

  button.frame {
    width: 100%;
    padding: 0;
    border: 0;
    cursor: zoom-in;
  }

  .facts {
    display: flex;
    flex-direction: column;
    gap: var(--s-5);
    padding: var(--s-3) var(--s-3) var(--s-3) 0;
    min-width: 0;
  }

  .when {
    display: block;
    margin-bottom: 6px;
    font-size: 13px;
    color: var(--muted);
  }

  .facts .card-title {
    font-size: 28px;
    letter-spacing: -0.03em;
    overflow-wrap: anywhere;
  }

  .muted-line {
    font-size: 13px;
    color: var(--muted);
  }

  .fresh {
    animation: enter 420ms var(--ease-enter) both;
  }

  @keyframes enter {
    from {
      opacity: 0;
      transform: translateY(8px) scale(0.985);
    }
  }

  /* ---- sorting ---- */

  .filters {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--s-3) var(--s-4);
    flex-wrap: wrap;
  }

  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: var(--s-2);
    min-width: 0;
  }

  .chip {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-height: 38px;
    max-width: 240px;
    padding: 0 14px;
    border: 1px solid var(--line);
    border-radius: 999px;
    background: var(--bg);
    font-size: 14px;
    color: var(--ink);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    transition:
      background-color var(--m-out) var(--ease),
      border-color var(--m-out) var(--ease),
      color var(--m-out) var(--ease),
      transform var(--m-out) var(--ease);
  }

  .chip span.mono {
    font-size: 12px;
    color: var(--muted);
  }

  .chip[aria-pressed='true'] {
    border-color: var(--ink);
    background: var(--ink);
    color: var(--bg);
    font-weight: 600;
  }

  .chip[aria-pressed='true'] span.mono {
    color: var(--field-muted);
    font-weight: 400;
  }

  .chip--more {
    cursor: pointer;
    color: var(--muted);
  }

  .chip--more svg {
    flex-shrink: 0;
  }

  /* The real select lies invisibly over the chip, so it opens the system list. */
  .chip--more select {
    position: absolute;
    inset: 0;
    width: 100%;
    opacity: 0;
    cursor: pointer;
  }

  .chip--more:focus-within {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  @media (hover: hover) and (pointer: fine) {
    .chip:not([aria-pressed='true']):hover {
      border-color: var(--ink);
      color: var(--ink);
      transition-duration: var(--m-in);
    }
  }

  .chip:active {
    transform: scale(0.97);
    transition-duration: var(--m-press);
  }

  /* A project folder: its newest picture on top of a stack, one layer per extra snapshot. */
  .folder {
    cursor: pointer;
  }

  .stack {
    position: relative;
    display: block;
    padding-top: 12px;
  }

  .stack .frame {
    z-index: 1;
  }

  .stack::before,
  .stack::after {
    content: '';
    position: absolute;
    top: 6px;
    left: 5%;
    right: 5%;
    height: 48px;
    border-radius: 12px 12px 0 0;
    background: var(--surface);
    box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.07);
    transition: transform var(--m-out) var(--ease);
  }

  .stack::after {
    top: 0;
    left: 10%;
    right: 10%;
    background: color-mix(in srgb, var(--surface) 55%, var(--bg));
  }

  .stack[data-depth='1']::before,
  .stack[data-depth='1']::after,
  .stack[data-depth='2']::after {
    display: none;
  }

  @media (hover: hover) and (pointer: fine) {
    .folder:hover .stack::before {
      transform: translateY(-3px);
      transition-duration: var(--m-in);
    }

    .folder:hover .stack::after {
      transform: translateY(-5px);
      transition-duration: var(--m-in);
    }
  }

  /* ---- earlier days ---- */

  .day {
    display: flex;
    flex-direction: column;
    gap: var(--s-3);
    margin-top: var(--s-3);
  }

  .day-title {
    display: flex;
    align-items: baseline;
    gap: 10px;
    font-size: 17px;
    font-weight: 600;
    letter-spacing: -0.01em;
  }

  .day-title span {
    font-size: 13px;
    font-weight: 400;
    color: var(--muted);
  }

  .grid {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
    gap: var(--s-5) var(--s-4);
  }

  .shot {
    display: flex;
    flex-direction: column;
    gap: 10px;
    width: 100%;
    padding: 0;
    border: 0;
    background: none;
    text-align: left;
    cursor: zoom-in;
  }

  .meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    padding: 0 2px;
    font-size: 14px;
  }

  .top {
    display: flex;
    justify-content: space-between;
    gap: var(--s-3);
  }

  .top b {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .top .mono,
  .ref {
    font-size: 12px;
    color: var(--muted);
  }

  .top .mono {
    flex-shrink: 0;
    line-height: 21px;
  }

  .ref {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  @media (hover: hover) and (pointer: fine) {
    .shot:hover .frame,
    button.frame:hover {
      transform: translateY(-2px);
      transition-duration: var(--m-in);
    }

    .shot:hover .frame :global(img),
    button.frame:hover :global(img) {
      transform: scale(1.025);
    }
  }

  .shot:active .frame,
  button.frame:active {
    transform: translateY(0) scale(0.99);
    transition-duration: var(--m-press);
  }

  /* ---- empty ---- */

  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--s-3);
    padding: var(--s-7) var(--s-5);
    border-radius: var(--r-card);
    background: var(--surface);
    text-align: center;
  }

  .empty img {
    width: 96px;
    height: auto;
    margin-bottom: var(--s-2);
  }

  .empty p {
    max-width: 420px;
    font-size: 15px;
    color: var(--muted);
    text-wrap: pretty;
  }

  /* ---- viewer ---- */

  .viewer {
    width: 100vw;
    height: 100vh;
    max-width: none;
    max-height: none;
    margin: 0;
    padding: 0;
    border: 0;
    background: var(--field);
    color: var(--field-ink);
    display: none;
    flex-direction: column;
  }

  .viewer[open] {
    display: flex;
    animation: fade 160ms var(--ease) both;
  }

  .viewer::backdrop {
    background: var(--field);
  }

  @keyframes fade {
    from {
      opacity: 0;
    }
  }

  .v-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--s-4);
    padding: 14px 16px 14px 24px;
  }

  .v-title {
    display: flex;
    align-items: baseline;
    gap: 12px;
    min-width: 0;
  }

  .v-title h2 {
    font-size: 17px;
    font-weight: 600;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .v-title span,
  .count,
  .v-foot {
    font-size: 13px;
    color: var(--field-muted);
    white-space: nowrap;
  }

  .v-actions {
    display: flex;
    align-items: center;
    gap: var(--s-2);
    flex-shrink: 0;
  }

  .count {
    margin-right: var(--s-2);
  }

  .v-btn,
  .v-icon {
    display: inline-grid;
    place-items: center;
    min-height: 44px;
    border: 1px solid var(--field-line);
    border-radius: var(--r-control);
    background: transparent;
    color: var(--field-ink);
    transition:
      background-color var(--m-out) var(--ease),
      border-color var(--m-out) var(--ease),
      transform var(--m-out) var(--ease);
  }

  .v-btn {
    padding: 0 16px;
    font-size: 14px;
    font-weight: 500;
  }

  .v-btn:disabled {
    opacity: 0.6;
  }

  .v-note {
    color: var(--ink);
  }

  .v-btn.danger {
    border-color: transparent;
    background: var(--off);
    color: #fff;
  }

  .v-icon {
    width: 44px;
    padding: 0;
  }

  .v-icon svg {
    width: 18px;
    height: 18px;
  }

  @media (hover: hover) and (pointer: fine) {
    .v-btn:not(.danger):hover,
    .v-icon:hover {
      background: var(--field-line);
      transition-duration: var(--m-in);
    }
  }

  .v-btn:active,
  .v-icon:active {
    transform: scale(0.96);
    transition-duration: var(--m-press);
  }

  .v-stage {
    flex: 1;
    min-height: 0;
    display: flex;
    align-items: center;
    gap: var(--s-4);
    padding: 0 var(--s-4);
  }

  .v-step {
    flex-shrink: 0;
    border-color: transparent;
  }

  .v-picture {
    flex: 1;
    min-width: 0;
    height: 100%;
    display: grid;
    place-items: center;
  }

  .v-picture img {
    max-width: 100%;
    max-height: 100%;
    border-radius: 8px;
    object-fit: contain;
    animation: fade 180ms var(--ease) both;
  }

  .v-picture .blank {
    width: min(100%, 880px);
    height: auto;
    aspect-ratio: 16 / 10;
    border-radius: 12px;
    background: #1c1c1c;
  }

  .v-picture .blank span {
    color: var(--field-line);
    font-size: clamp(28px, 6vw, 72px);
  }

  .v-foot {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 6px 24px;
    padding: 16px 24px 20px;
  }

  /* ---- narrow windows ---- */

  @media (max-width: 860px) {
    .latest {
      grid-template-columns: minmax(0, 1fr);
    }

    .facts {
      padding: 0 var(--s-3) var(--s-3);
    }
  }

  @media (max-width: 640px) {
    .grid {
      grid-template-columns: minmax(0, 1fr);
    }

    /* One scrolling row of chips instead of a wall of them. */
    .chips {
      flex-wrap: nowrap;
      width: 100%;
      overflow-x: auto;
      scrollbar-width: none;
    }

    .chip {
      flex-shrink: 0;
    }

    .v-title span,
    .count {
      display: none;
    }

    .v-bar {
      padding-left: 16px;
    }

    .v-stage {
      padding: 0 4px;
      gap: 0;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .fresh,
    .viewer[open],
    .v-picture img {
      animation: none;
    }

    .frame,
    .frame :global(img) {
      transition: none;
    }
  }
</style>
