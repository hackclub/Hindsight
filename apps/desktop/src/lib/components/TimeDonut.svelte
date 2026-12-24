<script lang="ts">
  import { effort, formatDuration, splitWords } from '#lib/api.ts';

  // Where the time went: Hands-on (ink), Watching (accent) and Testing (its pale step) make up
  // Effort; Unattended (hatched) is never counted.
  // Hovering a ring segment or a legend row shows that slice in the centre.
  let {
    hand,
    ai,
    test,
    away,
    size = 176
  }: { hand: number; ai: number; test: number; away: number; size?: number } = $props();

  const uid = $props.id();

  type Key = 'hand' | 'ai' | 'test' | 'away';
  let active = $state<Key | null>(null);

  const counted = $derived(effort({ hand, ai, test }));
  const total = $derived(counted + away);
  const pct = (v: number) => (counted ? Math.round((v / counted) * 100) : 0);

  const slices = $derived(
    [
      { key: 'hand' as Key, label: 'Hands-on', value: hand, note: `${pct(hand)}% of effort` },
      { key: 'ai' as Key, label: 'Watching', value: ai, note: `${pct(ai)}% of effort` },
      { key: 'test' as Key, label: 'Testing', value: test, note: `${pct(test)}% of effort` },
      { key: 'away' as Key, label: 'Unattended', value: away, note: 'Not counted' }
    ]
  );

  // Ring geometry in a 120-unit box. Each segment gives up `gap` units of arc so a 2px surface gap
  // separates neighbours.
  const R = 50;
  const C = 2 * Math.PI * R;
  const arcs = $derived.by(() => {
    const shown = slices.filter((s) => s.value > 0);
    const gap = shown.length > 1 ? 1.6 : 0;
    let offset = 0;
    return shown.map((s) => {
      const len = (s.value / total) * C;
      const arc = { ...s, dash: Math.max(len - gap, 0.5), offset };
      offset += len;
      return arc;
    });
  });

  const focus = $derived(slices.find((s) => s.key === active) ?? null);
</script>

<div class="donut" style:--size="{size}px">
  <div class="ring">
    <svg viewBox="0 0 120 120" role="img" aria-label="{splitWords({ hand, ai, test })}, {formatDuration(away)} unattended">
      <defs>
        <pattern id="hatch-{uid}" width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
          <rect width="5" height="5" class="hatch-bg" />
          <line x1="0" y1="0" x2="0" y2="5" class="hatch-line" />
        </pattern>
      </defs>
      <circle cx="60" cy="60" r={R} class="track" />
      {#each arcs as a (a.key)}
        <circle
          cx="60"
          cy="60"
          r={R}
          class="seg seg--{a.key}"
          class:dim={active !== null && active !== a.key}
          style:stroke={a.key === 'away' ? `url(#hatch-${uid})` : undefined}
          stroke-dasharray="{a.dash} {C}"
          stroke-dashoffset={-a.offset}
          transform="rotate(-90 60 60)"
          role="presentation"
          onpointerenter={() => (active = a.key)}
          onpointerleave={() => (active = null)}
        />
      {/each}
    </svg>
    <div class="centre" aria-hidden="true">
      <span class="value">{formatDuration(focus ? focus.value : counted)}</span>
      <span class="what">{focus ? focus.label : 'effort'}</span>
    </div>
  </div>

  <ul class="legend">
    {#each slices as s (s.key)}
      <li
        class:active={active === s.key}
        class:away={s.key === 'away'}
        onpointerenter={() => (active = s.key)}
        onpointerleave={() => (active = null)}
      >
        <span class="swatch swatch--{s.key}" class:hatched={s.key === 'away'} aria-hidden="true"></span>
        <span class="label">{s.label}<span class="note">{s.note}</span></span>
        <span class="mono dur">{formatDuration(s.value)}</span>
      </li>
    {/each}
  </ul>
</div>

<style>
  .donut {
    display: flex;
    align-items: center;
    gap: 28px;
  }

  .ring {
    position: relative;
    width: var(--size);
    height: var(--size);
    flex-shrink: 0;
  }

  svg {
    width: 100%;
    height: 100%;
    display: block;
    overflow: visible;
  }

  circle {
    fill: none;
    stroke-width: 13;
  }

  .track {
    stroke: var(--raised);
  }

  .seg {
    transition:
      opacity var(--m-in) var(--ease),
      stroke-width var(--m-in) var(--ease);
  }

  .seg--hand {
    stroke: var(--ink);
  }

  .seg--ai {
    stroke: var(--accent);
  }

  .seg--test {
    stroke: var(--test);
  }

  .seg:hover {
    stroke-width: 15;
  }

  .dim {
    opacity: 0.25;
  }

  .hatch-bg {
    fill: var(--raised);
  }

  .hatch-line {
    stroke: color-mix(in srgb, var(--ink) 32%, transparent);
    stroke-width: 2.2;
  }

  .centre {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    pointer-events: none;
  }

  .value {
    font-size: calc(var(--size) * 0.15);
    line-height: 1.1;
    font-weight: 500;
    letter-spacing: -0.035em;
    font-variant-numeric: tabular-nums;
  }

  .what {
    font-size: 13px;
    color: var(--muted);
  }

  .legend {
    flex: 1;
    min-width: 0;
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .legend li {
    display: grid;
    grid-template-columns: 12px minmax(0, 1fr) auto;
    align-items: center;
    gap: 12px;
    min-height: 52px;
    padding: 6px 8px;
    margin: 0 -8px;
    border-radius: var(--r-control);
    outline: none;
    transition: background-color var(--m-out) var(--ease);
  }

  .legend li.away {
    margin-top: 6px;
    border-top: 1px solid var(--line);
    border-top-left-radius: 0;
    border-top-right-radius: 0;
  }

  .legend li.active {
    background: var(--raised);
  }

  .swatch {
    width: 12px;
    height: 12px;
    border-radius: 3px;
  }

  .swatch--hand {
    background: var(--ink);
  }

  .swatch--ai {
    background: var(--accent);
  }

  .swatch--test {
    background: var(--test);
  }

  .swatch--away {
    box-shadow: inset 0 0 0 1px var(--line-strong);
  }

  .label {
    display: flex;
    flex-direction: column;
    font-size: 14px;
    font-weight: 500;
    line-height: 1.3;
  }

  .note {
    font-size: 12px;
    font-weight: 400;
    color: var(--muted);
  }

  .dur {
    font-size: 14px;
  }

  .away .dur {
    color: var(--muted);
  }

  @media (max-width: 520px) {
    .donut {
      flex-direction: column;
      align-items: stretch;
    }

    .ring {
      align-self: center;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .seg {
      transition: none;
    }
  }
</style>
