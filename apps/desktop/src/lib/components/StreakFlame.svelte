<script lang="ts" module>
  // The streak's flame: five that grow with the run, Ember, Flame, Fire, Blaze and Inferno.
  // Each keeps the one before and adds a tongue or a hot core. One path each, drawn on a 64
  // box, filled with the text colour; the cores of the last two are holes, so whatever is
  // behind shows through. The web dashboard draws the same five
  // (crates/hindsight-server/src/dashboard/mod.rs, FLAMES).
  //
  // Each comes with its own bounds on that box (x, y, width, height), and the svg is cut to
  // them, so a flame centres on whatever it sits beside. A small flame drawn in the full box
  // would sit low in it, under a band of empty space.
  const FLAMES: { d: string; box: [number, number, number, number] }[] = [
    { d: 'M28.35 21.83C38.22 25.23 45.46 41.27 45.02 49.63A13.04 13.04 0 1 1 19.03 47.59C20.05 37.83 31.9 31.08 28.35 21.83Z', box: [18.95, 21.83, 26.09, 40.19] },
    { d: 'M26.78 6.17C37.31 9.19 41.36 21.19 38.78 29.13C41.13 26.33 45.27 27.03 45.57 22.87C49 29.32 51.05 38.57 50.76 44.2A18.78 18.78 0 1 1 13.32 41.26C14.76 27.53 31.06 17.94 26.78 6.17Z', box: [13.23, 6.17, 37.56, 55.64] },
    { d: 'M27.83 4.09C37.71 7.1 42.39 19.89 40.35 28.09C42.66 25.12 46.17 24.47 46.61 20.26C49.91 27.01 51.96 39.67 50.38 47.12A18.78 18.78 0 0 1 13.62 47.12C11.51 37.13 18.43 29.69 16.87 22.35C20.47 25.36 21.29 26.15 23.65 29.65C22.77 21.24 31.36 13.79 27.83 4.09Z', box: [13.21, 4.09, 37.72, 57.96] },
    { d: 'M27.83 3.04C38.25 6.24 43.03 18.9 40.87 27.57C43.31 24.45 46.66 23.13 47.13 18.7C50.61 25.82 52.13 40.13 50.23 47.76A18.78 18.78 0 0 1 13.77 47.76C11.32 37.91 17.47 28.54 15.83 20.78C19.62 23.97 20.64 25.44 23.13 29.13C22.2 20.26 31.55 13.29 27.83 3.04ZM29.88 31.92C35.6 33.89 39.81 43.2 39.55 48.05A7.57 7.57 0 1 1 24.48 46.86C25.07 41.2 31.94 37.28 29.88 31.92Z', box: [13.18, 3.04, 37.88, 58.99] },
    { d: 'M27.83 2C38.8 5.36 44.19 17.93 41.91 27.04C44.48 23.76 48.21 21.81 48.7 17.13C52.36 24.63 52.7 40.53 50.55 48.02A19.3 19.3 0 0 1 13.45 48.02C10.54 37.87 16.51 27.39 14.78 19.22C18.78 22.57 19.98 24.72 22.61 28.61C21.63 19.27 31.75 12.79 27.83 2ZM29.55 29.51C34.49 30.93 36.4 36.56 35.18 40.3C36.29 38.97 38.24 39.3 38.38 37.35C39.98 40.38 40.95 44.73 40.82 47.37A8.83 8.83 0 1 1 23.22 45.99C23.9 39.53 31.56 35.03 29.55 29.51Z', box: [12.63, 2, 39.26, 60] }
  ];

  /** Which flame a run of `days` gets: the Ember from 3 days, the Flame from 7, Fire from 14,
   *  Blaze from 30 and the Inferno from 90. Under 3 it's the Ember, unlit (`flameLit`). */
  export function flameTier(days: number): number {
    return days >= 90 ? 4 : days >= 30 ? 3 : days >= 14 ? 2 : days >= 7 ? 1 : 0;
  }

  /** The flame lights at 3 days in a row. Under that it's the Ember in grey: there, but not lit.
   *  Whatever holds the flame colours it, so it greys it out when this is false. */
  export function flameLit(days: number): boolean {
    return days >= 3;
  }
</script>

<script lang="ts">
  // `size` is the whole 64 box in px, so every tier keeps the same scale: at 16 the Inferno
  // stands 15px tall and the Ember 10px.
  let { days, size = 16 }: { days: number; size?: number } = $props();

  const flame = $derived(FLAMES[flameTier(days)]);
  const [x, y, w, h] = $derived(flame.box);
</script>

<svg viewBox="{x} {y} {w} {h}" width={(size * w) / 64} height={(size * h) / 64} fill="currentColor" aria-hidden="true">
  <path fill-rule="evenodd" d={flame.d} />
</svg>
