<script lang="ts">
  import { onMount } from 'svelte';
  import { Heap, type Body } from './heap';
  import type { Tile } from './tools';

  /** The apps found so far. Each drops in as it's added, grey while it connects, and gets its
   * colour and mark once it has landed and is known to be connected. */
  let { tiles, lit = $bindable([]), onpoke }: { tiles: Tile[]; lit?: string[]; onpoke: (t: Tile) => void } = $props();

  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;

  /** Between two apps dropping in, between two lighting up, and from one's drop to its light. */
  const DROP_GAP = 150;
  const LIGHT_GAP = 220;
  const FALL = 700;

  const WORDS = { connecting: 'connecting', done: 'connected', ask: 'needs you', stuck: 'not connected' };

  let pit = $state<HTMLElement>();
  let tag = $state<HTMLElement>();
  let width = $state(0);
  let height = $state(0);
  let hovered = $state<Tile | null>(null);
  /** Which tiles have dropped in. */
  let dropped = $state<string[]>([]);

  // As big as lets them all lie in about a third of the pit.
  const size = $derived(Math.round(Math.max(48, Math.min(104, Math.sqrt((width * height * 0.36) / Math.max(1, tiles.length))))));
  // Less than the corners look, or a tile could stand on one.
  const radius = $derived(size * 0.13);

  const heap = new Heap();
  const bodies = new Map<string, Body>();
  const els: Record<string, HTMLElement> = $state({});
  let frame = 0;
  let last = 0;
  let left = 0;

  function draw(): void {
    for (const [id, b] of bodies) {
      const style = b.on && els[id]?.style;
      if (!style) continue;
      style.transform = `translate(${(b.x - b.half).toFixed(2)}px, ${(b.y - b.half).toFixed(2)}px) rotate(${b.a.toFixed(4)}rad)`;
      // The mark goes to whichever corner is at the bottom right now, and stands upright there.
      const turns = Math.round(b.a / (Math.PI / 2)) * (Math.PI / 2);
      style.setProperty('--corner', `${-turns}rad`);
      style.setProperty('--upright', `${(turns - b.a).toFixed(4)}rad`);
    }
    label();
  }

  /** The name of the one under the pointer, over it and inside the pit. */
  function label(): void {
    const b = hovered && bodies.get(hovered.id);
    if (!b || !tag) return;
    const half = tag.offsetWidth / 2;
    const top = Math.min(...b.py) - tag.offsetHeight - 6;
    const x = Math.max(half + 6, Math.min(width - half - 6, b.x));
    tag.style.transform = `translate(${x - half}px, ${top < 6 ? Math.max(...b.py) + 6 : top}px)`;
  }

  function run(now: number): void {
    left = Math.min(0.05, left + (last ? (now - last) / 1000 : 0));
    last = now;
    let awake = 1;
    while (left > 0) {
      left -= 1 / 120;
      awake = heap.step(1 / 120);
    }
    // Thrown out of the top so hard it came down outside: back in.
    for (const b of heap.tiles) {
      if (b.on && (b.y > height + 300 || b.x < -200 || b.x > width + 200)) Object.assign(b, { x: width / 2, y: -100, vx: 0, vy: 0, w: 0 });
    }
    draw();
    if (awake || heap.held) frame = requestAnimationFrame(run);
    else frame = last = left = 0;
  }

  function go(): void {
    if (!still && !frame) frame = requestAnimationFrame(run);
  }

  function hop(b: Body, up: number): void {
    heap.wake(b);
    b.vy -= up;
    b.w += (Math.random() - 0.5) * (up / 150);
    go();
  }

  // The pit's size, or the tiles', changed. What lies on the floor stays on it.
  let floor = 0;
  $effect(() => {
    if (still || !width || !height) return;
    for (const b of heap.tiles) {
      if (floor && b.on) b.y += height - floor;
      b.x = Math.max(b.half, Math.min(width - b.half, b.x));
      if (b.half * 2 !== size) heap.resize(b, size, radius);
    }
    floor = height;
    heap.room(width, height);
    go();
  });

  function drop(t: Tile): void {
    dropped.push(t.id);
    if (still) return;
    const b = heap.add(size, radius);
    // Golden ratio steps: spread over the pit, never twice in the same place.
    const at = (0.5 + (bodies.size * 0.381966)) % 1;
    b.x = b.half + 12 + at * Math.max(0, width - 2 * b.half - 24);
    b.y = -b.reach;
    b.a = (Math.random() - 0.5) * 0.7;
    b.w = (Math.random() - 0.5) * 2;
    b.vy = 200;
    b.on = true;
    bodies.set(t.id, b);
    hop(b, 0);
  }

  onMount(() => {
    const droppedAt = new Map<string, number>();
    let lastDrop = 0;
    let lastLight = 0;
    const timer = setInterval(() => {
      if (!width || !height) return;
      const now = performance.now();
      const next = tiles.find((t) => !dropped.includes(t.id));
      if (next && now - lastDrop > DROP_GAP) {
        lastDrop = now;
        droppedAt.set(next.id, now);
        drop(next);
      }
      // One being tried again goes grey again.
      const known = lit.filter((id) => tiles.some((t) => t.id === id && t.state !== 'connecting'));
      if (known.length < lit.length) lit = known;
      const ready = tiles.find(
        (t) => t.state !== 'connecting' && !lit.includes(t.id) && now - (droppedAt.get(t.id) ?? now) > (still ? 0 : FALL)
      );
      if (ready && now - lastLight > LIGHT_GAP) {
        lastLight = now;
        lit = [...lit, ready.id];
        const b = bodies.get(ready.id);
        if (b && ready.state === 'done') hop(b, 260);
      }
    }, 40);
    return () => {
      clearInterval(timer);
      cancelAnimationFrame(frame);
    };
  });

  function grab(e: PointerEvent, t: Tile): void {
    const b = bodies.get(t.id);
    if (e.button || !b || !pit) return;
    const box = pit.getBoundingClientRect();
    const el = e.currentTarget as HTMLElement;
    const at = (e: PointerEvent) => ({ x: e.clientX - box.left, y: e.clientY - box.top });
    const from = at(e);
    const dx = from.x - b.x;
    const dy = from.y - b.y;
    el.setPointerCapture(e.pointerId);
    heap.hold({ body: b, x: dx * b.cos + dy * b.sin, y: dy * b.cos - dx * b.sin, tx: from.x, ty: from.y });
    go();
    const move = (e: PointerEvent) => {
      const g = heap.held;
      if (g) ({ x: g.tx, y: g.ty } = at(e));
    };
    const end = () => {
      el.removeEventListener('pointermove', move);
      el.removeEventListener('pointerup', end);
      el.removeEventListener('pointercancel', end);
      heap.hold(null);
      go();
    };
    el.addEventListener('pointermove', move);
    el.addEventListener('pointerup', end);
    el.addEventListener('pointercancel', end);
  }

  // A drag ends in a click too, so only one that went nowhere counts.
  let down = { x: 0, y: 0 };
  function poke(e: MouseEvent, t: Tile): void {
    if (e.detail && Math.hypot(e.clientX - down.x, e.clientY - down.y) > 6) return;
    const b = bodies.get(t.id);
    if (b) hop(b, 720);
    onpoke(t);
  }

  function hover(t: Tile | null): void {
    hovered = t;
    if (t) requestAnimationFrame(label);
  }
</script>

<div class="pit" class:still bind:this={pit} bind:clientWidth={width} bind:clientHeight={height} style:--tile="{size}px">
  <ul>
    {#each tiles as t (t.id)}
      {@const s = lit.includes(t.id) ? t.state : 'connecting'}
      <li bind:this={els[t.id]} class:in={dropped.includes(t.id)}>
        <button type="button" class="tile {s}" aria-label="{t.name}, {WORDS[s]}"
          onpointerdown={(e) => { down = { x: e.clientX, y: e.clientY }; grab(e, t); }}
          onclick={(e) => poke(e, t)}
          onpointerenter={() => hover(t)} onpointerleave={() => hover(null)}
          onfocus={() => hover(t)} onblur={() => hover(null)}>
          <img src="/icons/{t.icon}" alt="" draggable="false" />
          {#if s !== 'connecting'}
            <span class="corner" aria-hidden="true">
              <span class="mark">
                {#if s === 'done'}
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5" /></svg>
                {:else}!{/if}
              </span>
            </span>
          {/if}
        </button>
      </li>
    {/each}
  </ul>
  {#if hovered && !still}<span class="tag" bind:this={tag} aria-hidden="true">{hovered.name}</span>{/if}
</div>

<style>
  .pit {
    position: relative;
    height: var(--pit-h, 280px);
    overflow: hidden;
    border-radius: var(--r-card);
    background: var(--surface);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    position: absolute;
    top: 0;
    left: 0;
    width: var(--tile);
    height: var(--tile);
    visibility: hidden;
    will-change: transform;
  }

  li.in {
    visibility: visible;
  }

  /* Reduced motion: nothing falls, they stand in rows. */
  .still ul {
    display: flex;
    flex-wrap: wrap;
    align-content: center;
    justify-content: center;
    gap: 14px;
    height: 100%;
    padding: 14px;
  }

  .still li {
    position: static;
  }

  /* White in both themes, so the black marks still show in dark. */
  .tile {
    position: relative;
    display: grid;
    place-items: center;
    width: 100%;
    height: 100%;
    padding: 0;
    border: 0;
    border-radius: 24%;
    background: #fff;
    box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.08);
    cursor: grab;
    touch-action: none;
    user-select: none;
    transition: background-color 260ms var(--ease);
  }

  .tile:active {
    cursor: grabbing;
  }

  .tile:focus-visible {
    outline: 3px solid var(--accent);
    outline-offset: -3px;
  }

  .tile img {
    width: 54%;
    height: 54%;
    object-fit: contain;
    pointer-events: none;
    transition: filter 320ms var(--ease), opacity 320ms var(--ease);
  }

  .tile.connecting,
  .tile.stuck {
    background: color-mix(in srgb, #fff 62%, var(--faint));
  }

  .tile.connecting img,
  .tile.stuck img {
    filter: grayscale(1);
    opacity: 0.45;
  }

  .tile.done img,
  .tile.ask img {
    animation: light 420ms var(--ease-enter);
  }

  /* A light running round the edge while it connects. */
  @property --turn {
    syntax: '<angle>';
    inherits: false;
    initial-value: 0deg;
  }

  .tile.connecting::before {
    content: '';
    position: absolute;
    inset: 0;
    padding: 3px;
    border-radius: inherit;
    background: conic-gradient(from var(--turn), transparent 55%, var(--accent));
    mask: linear-gradient(#000 0 0) content-box exclude, linear-gradient(#000 0 0);
    animation: turn 1.1s linear infinite;
  }

  .corner {
    position: absolute;
    inset: 0;
    pointer-events: none;
    rotate: var(--corner, 0rad);
  }

  .mark {
    rotate: var(--upright, 0rad);
    position: absolute;
    right: 5%;
    bottom: 5%;
    display: grid;
    place-items: center;
    width: clamp(16px, 26%, 24px);
    aspect-ratio: 1;
    border-radius: 50%;
    background: var(--ok);
    box-shadow: 0 0 0 2px #fff;
    color: #fff;
    font-size: 14px;
    font-weight: 700;
    line-height: 1;
    animation: mark 340ms var(--ease-enter) both;
  }

  .ask .mark {
    background: var(--accent);
  }

  .stuck .mark {
    background: var(--off);
  }

  .mark svg {
    width: 62%;
    height: 62%;
  }

  .tag {
    position: absolute;
    top: 0;
    left: 0;
    padding: 5px 9px;
    border-radius: 8px;
    background: var(--ink);
    color: var(--bg);
    font-size: 13px;
    font-weight: 500;
    line-height: 1.2;
    white-space: nowrap;
    pointer-events: none;
  }

  @keyframes turn {
    to {
      --turn: 360deg;
    }
  }

  @keyframes light {
    40% {
      transform: scale(1.22);
    }
  }

  @keyframes mark {
    from {
      opacity: 0;
      transform: scale(0.4);
    }
    60% {
      transform: scale(1.18);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .tile.connecting::before,
    .tile img,
    .mark {
      animation: none;
    }
  }
</style>
