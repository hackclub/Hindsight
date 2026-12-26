<script lang="ts">
  import { onMount } from 'svelte';
  import { connectTools, getConnections, type ToolSetup } from '#lib/api.ts';
  import { preview } from '#lib/settings/account.svelte.ts';
  import { next, say } from './flow.svelte';
  import { previewConnect } from './preview';
  import ToolHeap from './ToolHeap.svelte';
  import { tools, type Tile, type TileState } from './tools';

  /** A tool that failed is tried this many times, 2 s apart, before it's shown as needing a hand. */
  const TRIES = 3;

  /** The latest answer about each of `connect`'s tools, by its name. */
  let results = $state<Record<string, ToolSetup>>({});
  let failedRuns = $state<Record<string, number>>({});
  let error = $state<string | null>(null);
  let running = $state(false);
  /** The tiles that have landed and show how they went. */
  let lit = $state<string[]>([]);

  function stateOf(r: ToolSetup): TileState {
    if (r.state === 'connected') return 'done';
    if (r.state === 'needs_you') return 'ask';
    if (r.state === 'skipped') return 'stuck';
    if (r.state === 'failed' && (failedRuns[r.tool] ?? 0) >= TRIES) return 'stuck';
    return 'connecting';
  }

  const found = $derived(
    tools.flatMap((t): Tile[] => {
      const parts = t.parts.map((p) => results[p]).filter((r) => r && r.state !== 'missing');
      if (parts.length === 0) return [];
      // A tool is only as connected as its least connected part.
      const worst = (['connecting', 'stuck', 'ask', 'done'] as const).find((s) => parts.some((r) => stateOf(r) === s)) ?? 'done';
      return [{ ...t, state: worst, detail: parts.find((r) => stateOf(r) === worst)?.detail ?? null }];
    })
  );
  const missing = $derived(tools.filter((t) => t.parts.every((p) => results[p]?.state === 'missing')));
  /** Looking takes a moment even when there's nothing to find, so the page doesn't flip from
   * one title to the next. */
  let patient = $state(false);
  /** Every tool has been looked for, whether or not it's connected yet. */
  const looked = $derived((patient || found.length > 0) && tools.every((t) => t.parts.every((p) => results[p])));
  const none = $derived(looked && found.length === 0);
  const shown = $derived(found.filter((t) => lit.includes(t.id)));
  const connected = $derived(shown.filter((t) => t.state === 'done').length);
  const settled = $derived(looked && shown.length === found.length && found.every((t) => t.state !== 'connecting'));
  const unfinished = $derived(settled ? found.filter((t) => t.state !== 'done') : []);

  const title = $derived.by(() => {
    if (!looked) return 'Looking for your apps';
    if (none) return 'No apps yet';
    if (!settled) return `Connecting ${Math.min(connected + 1, found.length)} of ${found.length}`;
    if (unfinished.length) return `${connected} of ${found.length} connected`;
    return found.length === 1 ? `${found[0].name} is connected` : `All ${found.length} connected`;
  });

  /** `Codex, Cursor and VS Code`, or the first few and how many more. */
  const names = $derived.by(() => {
    const all = found.map((t) => t.name);
    const listed = all.length > 7 ? [...all.slice(0, 5), `${all.length - 5} more`] : all;
    return new Intl.ListFormat('en-GB', { type: 'conjunction' }).format(listed);
  });

  // Continue stays grey while tools connect. Clicking it anyway turns it red and asks
  // "Skip?"; a second click skips. Left alone, it goes back to grey.
  let armed = $state(false);
  let disarm: ReturnType<typeof setTimeout> | undefined;

  function proceed() {
    clearTimeout(disarm);
    if (settled || armed) return next();
    armed = true;
    disarm = setTimeout(() => (armed = false), 4000);
  }

  $effect(() => {
    if (settled) armed = false;
  });

  $effect(() => {
    if (armed) say('dumb', 'Skip it? Anything still connecting won’t count until it’s set up.');
    else if (!settled) say('agent', 'Hang on, I’m connecting to your apps. This only takes a moment.');
    else if (found.length === 0) say('agent', 'Nothing yet. Install one, and I’ll find it next time Hindsight starts.');
    else if (unfinished.length) say('agent', 'I couldn’t finish everything by myself, but that’s okay. Everything with a check is ready to go.');
    else say('happy', 'All connected! Every prompt you send from now on shows up on your timeline. Go on, throw one.');
  });

  function poke(t: Tile) {
    if (settled) say('happy', t.line);
  }

  function receive(r: ToolSetup) {
    // Asked again about one that's connected: it stays that way unless the answer says otherwise.
    if (r.state === 'connecting' && results[r.tool] && results[r.tool].state !== 'failed') return;
    if (r.state === 'failed') failedRuns[r.tool] = (failedRuns[r.tool] ?? 0) + 1;
    // Between two tries it's still connecting, with the reason it failed kept for the end.
    if (r.state !== 'connecting' || !results[r.tool]) results[r.tool] = r;
  }

  /** A development build with no app installed has nothing to connect with: read what's there
   * instead. An editor is listed only when it's on this computer, so one listed without the
   * extension is there but not connected; an agent not connected counts as not there. */
  async function fromConnections(): Promise<void> {
    const list = await getConnections();
    for (const t of tools) {
      t.conn.forEach((id, i) => {
        const c = list.find((x) => x.id === id);
        const editor = id === 'vscode' || id.endsWith('_editor');
        const state = c?.connected ? 'connected' : editor && c ? 'failed' : 'missing';
        receive({ tool: t.parts[i], state, detail: state === 'failed' ? (c?.detail ?? null) : null });
      });
    }
  }

  async function check(): Promise<void> {
    try {
      if (preview) await previewConnect(receive);
      else if (!(await connectTools(receive))) await fromConnections();
      error = null;
      // An older tracker doesn't know every tool: one it says nothing about isn't there.
      await new Promise((r) => setTimeout(r, 200));
      for (const p of tools.flatMap((t) => t.parts)) results[p] ??= { tool: p, state: 'missing', detail: null };
    } catch (e) {
      error = String(e);
    }
  }

  let alive = true;

  /** Connect everything, and again every 2 s while anything fails and has tries left. */
  async function connect(): Promise<void> {
    if (running) return;
    running = true;
    do {
      await check();
      if (!found.some((t) => t.state === 'connecting') && !error) break;
      await new Promise((r) => setTimeout(r, 2000));
    } while (alive);
    running = false;
  }

  function again() {
    failedRuns = {};
    // Those left alone are tried again too, so they show it.
    for (const r of Object.values(results)) if (r.state === 'skipped' || r.state === 'needs_you') results[r.tool] = { ...r, state: 'connecting' };
    void connect();
  }

  onMount(() => {
    void connect();
    const wait = setTimeout(() => (patient = true), 1200);
    // Back from doing what an app asked for: see if that did it.
    const back = () => {
      if (unfinished.length) void connect();
    };
    window.addEventListener('focus', back);
    return () => {
      alive = false;
      window.removeEventListener('focus', back);
      clearTimeout(disarm);
      clearTimeout(wait);
    };
  });

  const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
</script>

<section class="su-step" aria-labelledby="tools-h" class:hand={unfinished.length > 0} style:--rows={unfinished.length}>
  <header class="su-head">
    <h1 id="tools-h" class="su-title" role="status">{#key looked}<span class="arrive">{title}</span>{/key}</h1>
    <p class="su-lede names">{names}</p>
  </header>

  <div class="su-body">
    {#if error}
      <p class="st-status st-status--error" role="alert">{error}</p>
    {/if}

    <div class="stage">
      <ToolHeap tiles={found} bind:lit onpoke={poke} />
      {#if none}
        <div class="works">
          <span class="st-hint arrive">Works with</span>
          <ul>
            {#each tools as t, i (t.id)}
              <li class="arrive" style:animation-delay="{80 + i * 25}ms" title={t.name}><img src="/icons/{t.icon}" alt={t.name} width="22" height="22" /></li>
            {/each}
          </ul>
        </div>
      {/if}
    </div>

    {#if unfinished.length}
      <ul class="todo st-card st-card--rows">
        {#each unfinished as t (t.id)}
          <li>
            <span class="st-brand"><img src="/icons/{t.icon}" alt="" width="24" height="24" /></span>
            <div class="st-row-text">
              <span class="st-label">{t.name}</span>
              <span class="st-hint">{t.state === 'ask' && t.ask ? t.ask : capital(t.detail ?? 'I couldn’t connect this one by myself')}</span>
            </div>
          </li>
        {/each}
      </ul>
    {/if}

    <!-- Its room is kept from the start, so nothing moves when it fills. -->
    {#if !looked || missing.length}
      <div class="missing">
        {#if looked && !none}
          <span class="st-hint arrive">Not on this computer</span>
          <ul class="arrive">
            {#each missing as t (t.id)}
              <li title={t.name}><img src="/icons/{t.icon}" alt={t.name} width="16" height="16" /></li>
            {/each}
          </ul>
        {/if}
      </div>
    {/if}
  </div>

  <footer class="su-foot">
    <button class="btn btn--primary" class:waiting={!settled && !armed} class:skip={armed} type="button" onclick={proceed}>
      {#key armed}<span class="label">{armed ? 'Skip?' : 'Continue'}</span>{/key}
    </button>
    {#if unfinished.length}
      <button class="btn" type="button" disabled={running} onclick={again}>Try again</button>
    {/if}
  </footer>
</section>

<style>
  /* Looks like a disabled button, but still takes the click that arms "Skip?". */
  .btn.waiting {
    background: var(--faint);
    color: var(--muted);
  }

  .btn.skip {
    background: var(--off);
    color: #fff;
    animation: nudge 360ms var(--ease-enter);
  }

  @media (hover: hover) and (pointer: fine) {
    .btn.waiting:hover {
      background: color-mix(in srgb, var(--faint) 80%, var(--ink));
      color: var(--muted);
    }

    .btn.skip:hover {
      background: color-mix(in srgb, var(--off) 88%, #000);
      color: #fff;
    }
  }

  .label {
    animation: label-in 200ms var(--ease-enter) both;
  }

  @keyframes label-in {
    from {
      opacity: 0;
      transform: translateY(4px);
    }
  }

  @keyframes nudge {
    20% {
      transform: translateX(-4px);
    }
    45% {
      transform: translateX(4px);
    }
    70% {
      transform: translateX(-2px);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .btn.skip,
    .label {
      animation: none;
    }
  }

  .su-step {
    /* What's left of the window once everything else has its place, so nothing scrolls. */
    --rest: 420px;
    --pit-h: clamp(130px, calc(100vh - var(--rest) - var(--rows) * 65px), 300px);
  }

  .su-step.hand {
    --rest: 500px;
  }

  /* Byte stands at the top of the column (see the welcome page). */
  @media (max-width: 1179px), (max-height: 699px) {
    .su-step {
      --rest: 560px;
    }

    .su-step.hand {
      --rest: 640px;
    }

  }

  @media (max-width: 1179px), (max-height: 799px) {
    .hand .missing {
      display: none;
    }
  }

  /* Room for two lines from the start, so finding more apps doesn't push the heap down. */
  .names {
    min-height: 3em;
  }

  .todo {
    max-height: 200px;
    margin: 0;
    overflow-y: auto;
    list-style: none;
  }

  .todo li {
    display: grid;
    grid-template-columns: 44px minmax(0, 1fr);
    align-items: center;
    gap: var(--s-4);
    min-height: 64px;
    padding: 10px 0;
    border-top: 1px solid var(--line);
  }

  .todo li:first-child {
    border-top: 0;
  }

  .todo .st-hint {
    overflow-wrap: anywhere;
  }

  .arrive {
    display: inline-block;
    animation: arrive 360ms var(--ease-enter) both;
  }

  @keyframes arrive {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .arrive {
      animation: none;
    }
  }

  .stage {
    position: relative;
  }

  /* What it could connect to, where the apps would have landed. */
  .works {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--s-3);
  }

  .works ul {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: var(--s-2);
    max-width: 480px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .works li {
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    border-radius: 10px;
    background: #fff;
    box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.08);
  }

  .works img {
    width: 22px;
    height: 22px;
    object-fit: contain;
  }

  .missing {
    display: grid;
    align-content: start;
    justify-items: center;
    gap: var(--s-2);
    min-height: 54px;
  }

  .missing ul {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 5px; /* all of them but one still fit in a row */
    margin: 0;
    padding: 0;
    list-style: none;
  }

  /* A white tile in both themes, as `.st-brand`, so the black marks still show in dark. */
  .missing li {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    border-radius: 7px;
    background: color-mix(in srgb, #fff 70%, var(--faint));
  }

  .missing img {
    width: 16px;
    height: 16px;
    object-fit: contain;
    filter: grayscale(1);
    opacity: 0.6;
  }
</style>
