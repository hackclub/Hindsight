<script lang="ts">
  import { formatDuration } from '#lib/api.ts';
  import type { Share } from '#lib/mock.ts';

  // A ranked list (languages, tools): the leader in ink, the rest neutral, one shared scale.
  // `total` is what the percentages are a share of.
  let { rows, total, none }: { rows: Share[]; total: number; none: string } = $props();

  const peak = $derived(Math.max(1, ...rows.map((r) => r.seconds)));
  const share = (s: number) => (total ? Math.round((s / total) * 100) : 0);
</script>

{#if rows.length === 0}
  <p class="card-sub">{none}</p>
{:else}
  <ul class="ranks">
    {#each rows as r, i (r.name)}
      <li class:first={i === 0}>
        <span class="r-name">{r.name}</span>
        <span class="r-track"><span class="r-bar" style:width="{(r.seconds / peak) * 100}%"></span></span>
        <span class="r-pct mono">{share(r.seconds)}%</span>
        <span class="r-dur mono">{formatDuration(r.seconds)}</span>
      </li>
    {/each}
  </ul>
{/if}

<style>
  .ranks {
    list-style: none;
    margin: 0;
    padding: 0;
    container-type: inline-size;
  }

  .ranks li {
    display: grid;
    grid-template-columns: minmax(80px, 116px) minmax(0, 1fr) 40px 64px;
    align-items: center;
    gap: 12px;
    min-height: 40px;
    font-size: 14px;
  }

  /* Narrow cards drop the duration column so the bars keep their length. */
  @container (max-width: 400px) {
    .ranks li {
      grid-template-columns: minmax(72px, 100px) minmax(0, 1fr) 40px;
    }

    .r-dur {
      display: none;
    }
  }

  .ranks li + li {
    border-top: 1px solid var(--line);
  }

  .r-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .first .r-name {
    font-weight: 600;
  }

  .r-track {
    display: flex;
    height: 8px;
    border-radius: 4px;
    background: var(--raised);
  }

  .r-bar {
    min-width: 4px;
    border-radius: 4px;
    background: var(--neutral);
  }

  .first .r-bar {
    background: var(--ink);
  }

  .r-pct,
  .r-dur {
    font-size: 13px;
    text-align: right;
  }

  .r-dur {
    color: var(--muted);
  }
</style>
