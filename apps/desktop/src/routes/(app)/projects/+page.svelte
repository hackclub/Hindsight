<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { isoDay, localDate } from '#lib/api.ts';
  import { dashboard, historyMessage } from '#lib/live.svelte.ts';
  import { byRecency, daysBetween, projectHref, timelineWeeks } from '#lib/dashboard.ts';
  import type { Project } from '#lib/mock.ts';
  import ProjectsTable from '#lib/components/ProjectsTable.svelte';

  type Sort = 'recent' | 'time' | 'name';
  const sorts: { id: Sort; label: string }[] = [
    { id: 'recent', label: 'Recent' },
    { id: 'time', label: 'Most time' },
    { id: 'name', label: 'A–Z' }
  ];

  const d = $derived(dashboard());
  let query = $state('');
  let sort = $state<Sort>('recent');
  let input = $state<HTMLInputElement>();

  const end = $derived(d?.end ?? isoDay(new Date()));
  const weeks = $derived(d ? timelineWeeks(d.trackingSince, d.end) : 12);
  const all = $derived(d?.projects ?? []);

  const matches = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (!q) return all;
    return all.filter((p) => p.name.toLowerCase().includes(q) || p.stack.some((s) => s.toLowerCase().includes(q)));
  });

  const sorted = $derived(
    [...matches].sort(
      sort === 'time'
        ? (a, b) => b.totalSeconds - a.totalSeconds
        : sort === 'name'
          ? (a, b) => a.name.localeCompare(b.name)
          : byRecency
    )
  );

  /** Days since a project was last worked on, by local day. */
  const idle = (p: Project) => (p.lastTs ? daysBetween(isoDay(new Date(p.lastTs)), end) : Infinity);

  const groups = $derived.by(() => {
    if (sort !== 'recent') return [{ label: sort === 'time' ? 'By total time' : 'By name', items: sorted }];
    const buckets = [
      { label: 'This week', items: sorted.filter((p) => idle(p) < 7) },
      { label: 'This month', items: sorted.filter((p) => idle(p) >= 7 && idle(p) < 30) },
      { label: 'Earlier', items: sorted.filter((p) => idle(p) >= 30) }
    ];
    return buckets.filter((b) => b.items.length > 0);
  });

  const since = $derived(
    d ? localDate(d.trackingSince).toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric' }) : ''
  );

  // The sort is a per-computer convenience; it may not be stored (private window), which is fine.
  onMount(() => {
    try {
      const saved = localStorage.getItem('projects.sort');
      if (saved === 'recent' || saved === 'time' || saved === 'name') sort = saved;
    } catch {}
  });

  function setSort(s: Sort) {
    sort = s;
    try {
      localStorage.setItem('projects.sort', s);
    } catch {}
  }

  function onSearchKey(e: KeyboardEvent) {
    if (e.key === 'Escape' && query) {
      e.preventDefault();
      query = '';
    } else if (e.key === 'Enter' && sorted[0] && sorted[0].name !== 'No project') {
      e.preventDefault();
      void goto(projectHref(sorted[0].name));
    } else if (e.key === 'ArrowDown') {
      const first = document.querySelector<HTMLAnchorElement>('.list a.row-link');
      if (first) {
        e.preventDefault();
        first.focus();
      }
    }
  }

  // "/" jumps to the search from anywhere on the page, unless you are already typing.
  function onWindowKey(e: KeyboardEvent) {
    if (e.key !== '/' || e.ctrlKey || e.metaKey || e.altKey) return;
    const t = e.target as HTMLElement | null;
    if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName))) return;
    e.preventDefault();
    input?.focus();
    input?.select();
  }
</script>

<svelte:window onkeydown={onWindowKey} />
<svelte:head><title>Projects · Hindsight</title></svelte:head>

<header class="page-head">
  <div>
    <span class="eyebrow">{d ? `${all.length} project${all.length === 1 ? '' : 's'} since ${since}` : 'Every project'}</span>
    <h1 class="page-title">Projects</h1>
  </div>
</header>

{#if !d}
  <p class="not-yet">{historyMessage()}</p>
{:else if all.length === 0}
  <p class="not-yet">Projects show up here once something counts.</p>
{:else}
  <section class="card" aria-labelledby="list-title">
    <h2 id="list-title" class="visually-hidden">All projects</h2>

    <div class="tools">
      <div class="search">
        <svg class="glass" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" aria-hidden="true"><circle cx="9" cy="9" r="5.5" /><path d="m13.2 13.2 3.3 3.3" /></svg>
        <label class="visually-hidden" for="project-search">Search projects</label>
        <input
          id="project-search"
          type="search"
          placeholder="Name, language or tool"
          autocomplete="off"
          spellcheck="false"
          bind:value={query}
          bind:this={input}
          onkeydown={onSearchKey}
        />
        {#if query}
          <button class="icon-btn clear" type="button" aria-label="Clear search" onclick={() => { query = ''; input?.focus(); }}>
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" aria-hidden="true"><path d="m4 4 8 8M12 4l-8 8" /></svg>
          </button>
        {:else}
          <kbd aria-hidden="true">/</kbd>
        {/if}
      </div>

      <div class="segmented" role="group" aria-label="Sort projects">
        {#each sorts as s (s.id)}
          <button type="button" aria-pressed={sort === s.id} onclick={() => setSort(s.id)}>{s.label}</button>
        {/each}
      </div>
    </div>

    <p class="visually-hidden" role="status">
      {query ? `${sorted.length} of ${all.length} projects match` : ''}
    </p>

    {#if sorted.length === 0}
      <div class="no-match">
        <p>No project matches “{query.trim()}”.</p>
        <button class="btn" type="button" onclick={() => { query = ''; input?.focus(); }}>Clear the search</button>
      </div>
    {:else}
      <ProjectsTable {groups} {end} {weeks} {query} />
    {/if}
  </section>
{/if}

<style>
  .tools {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--s-3);
  }

  .search {
    position: relative;
    flex: 1 1 280px;
    display: flex;
    align-items: center;
  }

  .glass {
    position: absolute;
    left: 14px;
    width: 18px;
    height: 18px;
    color: var(--muted);
    pointer-events: none;
  }

  input {
    width: 100%;
    min-height: 44px;
    padding: 0 48px 0 42px;
    border: 1px solid var(--line);
    border-radius: var(--r-control);
    background: var(--raised);
    font-size: 15px;
    transition: border-color var(--m-out) var(--ease);
  }

  input::placeholder {
    color: var(--muted);
  }

  input::-webkit-search-cancel-button {
    appearance: none;
  }

  input:focus-visible {
    outline: none;
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-tint);
  }

  @media (hover: hover) and (pointer: fine) {
    input:hover:not(:focus-visible) {
      border-color: var(--line-strong);
      transition-duration: var(--m-in);
    }
  }

  kbd,
  .clear {
    position: absolute;
    right: 8px;
  }

  kbd {
    display: inline-grid;
    place-items: center;
    min-width: 24px;
    height: 24px;
    padding: 0 6px;
    border: 1px solid var(--line-strong);
    border-radius: 6px;
    font-family: var(--mono);
    font-size: 12px;
    color: var(--muted);
    pointer-events: none;
  }

  .no-match {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--s-3);
    padding: var(--s-5) 0 var(--s-2);
    border-top: 1px solid var(--line);
    color: var(--muted);
  }

  @media (max-width: 640px) {
    .segmented {
      width: 100%;
    }

    .segmented button {
      flex: 1;
    }
  }
</style>
