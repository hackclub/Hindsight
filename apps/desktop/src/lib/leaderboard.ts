// The leaderboard's ranges, bars and words, and a sample board for the browser preview. The web
// dashboard's twin is crates/hindsight-server/src/dashboard/leaderboard.rs.

import {
  formatDuration,
  type Leaderboard,
  type LeaderboardBy,
  type LeaderboardEntry,
  type LeaderboardRange,
  type LeaderboardTotals
} from './api';
import { byPrice, compactTokens, exact, tokenKinds, tokenTotal } from './usage';

export const boardRanges: { id: LeaderboardRange; label: string; hours: number }[] = [
  { id: '24h', label: '24 hours', hours: 24 },
  { id: '7d', label: '7 days', hours: 24 * 7 }
];

export const boardBys: { id: LeaderboardBy; label: string }[] = [
  { id: 'time', label: 'Time' },
  { id: 'tokens', label: 'Tokens' }
];

/** A range's label and length. */
export const boardRange = (id: LeaderboardRange) => boardRanges.find((r) => r.id === id) ?? boardRanges[1];
export const isBoardRange = (s: unknown): s is LeaderboardRange => boardRanges.some((r) => r.id === s);
export const isBoardBy = (s: unknown): s is LeaderboardBy => boardBys.some((b) => b.id === s);

export const effort = (t: LeaderboardTotals) => t.hands_on_s + t.watching_s + (t.testing_s ?? 0);

/** What ranks them; under a minute of time reads as "0m" and is no place, as on the server. */
export function score(t: LeaderboardTotals, by: LeaderboardBy): number {
  if (by === 'tokens') return tokenTotal(t.tokens);
  return effort(t) < 60 ? 0 : effort(t);
}

/** `12h 05m` or `3.4M`. */
export const amount = (by: LeaderboardBy, n: number) => (by === 'time' ? formatDuration(n) : compactTokens(n));

export interface Part {
  /** The CSS class that colours it. */
  key: string;
  label: string;
  n: number;
}

/** What someone's bar is made of, in the order it's drawn. */
export function parts(t: LeaderboardTotals, by: LeaderboardBy): Part[] {
  if (by === 'time')
    return [
      { key: 'hand', label: 'Hands-on', n: t.hands_on_s },
      { key: 'ai', label: 'Watching', n: t.watching_s },
      { key: 'test', label: 'Testing', n: t.testing_s ?? 0 }
    ];
  return byPrice.map((k) => ({
    key: `tok-${k}`,
    label: tokenKinds.find((x) => x.key === k)?.label ?? k,
    n: t.tokens[k]
  }));
}

/** The parts worth drawing on a bar whose longest is `scale`: one under ~2px is left out, but
 * the biggest always draws, so nobody is left without a bar. */
export function drawn(t: LeaderboardTotals, by: LeaderboardBy, scale: number): Part[] {
  const all = parts(t, by);
  const biggest = Math.max(...all.map((p) => p.n));
  return all.filter((p) => p.n > 0 && (p.n === biggest || p.n / Math.max(1, scale) >= 0.006));
}

/** `6h 10m hands-on, 2h 05m watching`: what a bar says to a pointer and a screen reader. */
export const said = (t: LeaderboardTotals, by: LeaderboardBy) =>
  parts(t, by)
    .filter((p) => p.n > 0)
    .map((p) => `${by === 'time' ? formatDuration(p.n) : exact(p.n)} ${p.label.toLowerCase()}`)
    .join(', ');

/** The page numbers worth a button: all of them up to seven, else the first, the last and the
 * ones around `page`, with null where some are left out. */
export function pageNumbers(page: number, pages: number): (number | null)[] {
  if (pages <= 7) return Array.from({ length: pages }, (_, i) => i + 1);
  const from = Math.min(Math.max(page - 1, 2), pages - 3);
  return [1, ...(from > 2 ? [null] : []), from, from + 1, from + 2, ...(from + 3 < pages ? [null] : []), pages];
}

// ---- the browser preview's sample -------------------------------------------------------------

/** Name, username, hours in a week, hands-on share, millions of tokens in a week. */
const people: [string, string, number, number, number][] = [
  ['Heidi', 'heidi', 41.2, 0.62, 212],
  ['Zach Moreno', 'zmoreno', 36.8, 0.71, 96],
  ['Orpheus', 'orpheus', 29.4, 0.58, 148],
  ['Nila', 'nila-codes', 27.9, 0.44, 263],
  ['Tomasz', 'tomasz', 21.3, 0.83, 41],
  ['Ada Park', 'adapark', 18.6, 0.66, 77],
  ['Ruben', 'ruben', 14.2, 0.9, 12],
  ['Mei', 'mei', 9.7, 0.52, 58],
  ['Jonas Lind', 'jlind', 6.1, 0.75, 19],
  ['Sofia', 'sofia', 2.4, 0.64, 4]
];

/** The server's page size (`PAGE_ROWS`). */
const pageRows = 50;

/** The board as someone who is on it (`listed`) or isn't sees it. `?people=1000` fills it up, all
 * of them ahead of you but the first few. */
export function sampleBoard(range: LeaderboardRange, by: LeaderboardBy, wanted: number, listed: boolean): Leaderboard {
  const extra = Math.max(0, Number(new URLSearchParams(location.search).get('people') ?? 0) - people.length);
  const crowd = Array.from({ length: extra }, (_, i): (typeof people)[number] => {
    const share = 1 - i / extra;
    return [`Person ${i + 11}`, `person-${i + 11}`, 2 + 36 * share, 0.4 + ((i * 7) % 50) / 100, 3 + 200 * share];
  });
  const scale = range === '24h' ? 0.17 : 1;
  const all: LeaderboardEntry[] = [...people, ...crowd].map(([name, username, hours, hands, millions], i) => {
    // A different day reads differently: the order isn't the same in every range.
    const h = hours * scale * 3600 * (range === '24h' ? 0.6 + ((i * 7) % 5) / 5 : 1);
    const t = millions * scale * 1e6;
    return {
      rank: 0,
      name,
      username,
      avatar_url: null,
      you: username === 'orpheus',
      hands_on_s: Math.round(h * hands),
      watching_s: Math.round(h * (1 - hands) * 0.85),
      testing_s: Math.round(h * (1 - hands) * 0.15),
      tokens: {
        cache_read: Math.round(t * 0.88),
        input: Math.round(t * 0.03),
        cache_write: Math.round(t * 0.06),
        output: Math.round(t * 0.03)
      }
    };
  });
  all.sort((a, b) => score(b, by) - score(a, by));
  const me = all.findIndex((e) => e.you);
  const near = (e: LeaderboardEntry | undefined, rank: number) =>
    e ? { rank, name: e.name, gap: Math.abs(score(e, by) - score(all[me], by)) } : null;
  const rows = all.filter((e) => listed || !e.you).map((e, i) => ({ ...e, rank: i + 1 }));
  const pages = Math.max(1, Math.ceil(rows.length / pageRows));
  const page = Math.min(Math.max(wanted, 1), pages);
  const mine = rows.findIndex((e) => e.you);
  return {
    range,
    by,
    start: new Date(Date.now() - boardRange(range).hours * 3_600_000).toISOString(),
    people: rows.length,
    top: rows[0] ? score(rows[0], by) : 0,
    page,
    pages,
    rows: rows.slice((page - 1) * pageRows, page * pageRows),
    me: {
      ...all[me],
      rank: me + 1,
      listed,
      on_leaderboard: listed,
      page: mine < 0 ? null : Math.floor(mine / pageRows) + 1,
      ahead: near(all[me - 1], me),
      behind: near(all[me + 1], me + 2)
    }
  };
}
