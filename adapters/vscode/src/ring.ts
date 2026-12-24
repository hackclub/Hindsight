// The effort ring, drawn like the desktop dashboard's (apps/desktop TimeDonut.svelte):
// Hands-on in ink, Watching in the accent, Testing in a lighter accent, Unattended hatched
// (shown, never counted), and the effort in the middle. Pure logic, no `vscode` import.

import { formatEffort } from './reports';

/** One project's day, in seconds. */
export interface Slices {
  hand: number;
  watch: number;
  test: number;
  away: number;
}

export interface ProjectDay extends Slices {
  name: string | null;
}

export type ThemeKind = 'light' | 'dark' | 'hc-dark' | 'hc-light';

interface Palette {
  /** The theme's text colour: Hands-on, and the effort in the middle. */
  ink: string;
  muted: string;
  /** The dashboard's accent, lifted on dark themes so it reads as well. */
  accent: string;
  /** The accent halfway to white (to the ink on a dark theme). */
  test: string;
  /** The empty ring, and the ground under the hatching. */
  raised: string;
  hatch: string;
}

/** VS Code's default themes (Light Modern, Dark Modern, High Contrast), since a hover
 *  picture can't read the theme. */
export const PALETTES: Record<ThemeKind, Palette> = {
  light: { ink: '#3b3b3b', muted: '#616161', accent: '#1a4be0', test: '#88abf6', raised: '#e8e8e8', hatch: 'rgba(59,59,59,0.32)' },
  dark: { ink: '#cccccc', muted: '#9d9d9d', accent: '#4f7bff', test: '#8ca7e9', raised: '#313131', hatch: 'rgba(204,204,204,0.32)' },
  'hc-dark': { ink: '#ffffff', muted: '#ffffff', accent: '#6f9bff', test: '#b5ceff', raised: '#3a3a3a', hatch: 'rgba(255,255,255,0.55)' },
  'hc-light': { ink: '#292929', muted: '#292929', accent: '#0f3fd0', test: '#82a5ee', raised: '#d6d6d6', hatch: 'rgba(41,41,41,0.55)' },
};

// The dashboard's geometry, in a 120-unit box.
const R = 50;
const C = 2 * Math.PI * R;
const STROKE = 13;
const GAP = 1.6;

export type SliceKey = keyof Slices;

export interface Arc {
  key: SliceKey;
  dash: number;
  offset: number;
}

/** One arc per non-empty slice; each gives up `GAP` units so neighbours are apart. */
export function arcs(s: Slices): Arc[] {
  const total = effort(s) + s.away;
  const shown = (['hand', 'watch', 'test', 'away'] as const).filter((k) => s[k] > 0);
  const gap = shown.length > 1 ? GAP : 0;
  let offset = 0;
  return shown.map((key) => {
    const len = (s[key] / total) * C;
    const arc = { key, dash: Math.max(len - gap, 0.5), offset };
    offset += len;
    return arc;
  });
}

export function effort(s: Slices): number {
  return s.hand + s.watch + s.test;
}

export function summary(s: Slices): string {
  return `${formatEffort(effort(s))} effort: ${formatEffort(s.hand)} hands-on, ${formatEffort(s.watch)} watching, ${s.test ? `${formatEffort(s.test)} testing, ` : ''}${formatEffort(s.away)} unattended`;
}

/**
 * The ring as a standalone SVG, `size` pixels square. `geist` is the Geist woff2 (base64)
 * the dashboard uses; a picture can't load fonts, so it travels inside.
 */
export function ringSvg(s: Slices, theme: ThemeKind, size: number, geist?: string): string {
  const p = PALETTES[theme];
  const paint: Record<SliceKey, string> = { hand: p.ink, watch: p.accent, test: p.test, away: 'url(#hatch)' };
  const segs = arcs(s)
    .map(
      (a) =>
        `<circle cx="60" cy="60" r="${R}" fill="none" stroke="${paint[a.key]}" stroke-width="${STROKE}" ` +
        `stroke-dasharray="${a.dash.toFixed(2)} ${C.toFixed(2)}" stroke-dashoffset="${(-a.offset).toFixed(2)}" transform="rotate(-90 60 60)"/>`,
    )
    .join('');
  const font = geist
    ? `<style>@font-face{font-family:Geist;src:url(data:font/woff2;base64,${geist}) format('woff2');font-weight:100 900}</style>`
    : '';
  // The middle, like the dashboard: the value at 15% of the ring, "effort" at 13px below.
  const value = size * 0.15;
  const label = 13;
  const block = value * 1.1 + label * 1.5;
  const top = (size - block) / 2;
  const family = "Geist, 'Segoe UI', system-ui, sans-serif";
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 ${size} ${size}">` +
    `<defs>${font}<pattern id="hatch" width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">` +
    `<rect width="5" height="5" fill="${p.raised}"/><line x1="0" y1="0" x2="0" y2="5" stroke="${p.hatch}" stroke-width="2.2"/></pattern></defs>` +
    `<g transform="scale(${(size / 120).toFixed(4)})">` +
    `<circle cx="60" cy="60" r="${R}" fill="none" stroke="${p.raised}" stroke-width="${STROKE}"/>${segs}</g>` +
    `<text x="${size / 2}" y="${(top + value * 0.92).toFixed(1)}" text-anchor="middle" font-family="${family}" font-size="${value.toFixed(1)}" font-weight="500" letter-spacing="${(-0.035 * value).toFixed(2)}" fill="${p.ink}" style="font-variant-numeric:tabular-nums">${formatEffort(effort(s))}</text>` +
    `<text x="${size / 2}" y="${(top + value * 1.1 + label * 1.15).toFixed(1)}" text-anchor="middle" font-family="${family}" font-size="${label}" fill="${p.muted}">effort</text>` +
    `</svg>`
  );
}
