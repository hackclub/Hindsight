// Everything the dashboard pages show, in one shape. In the app it is built from the
// daemon's history (one rollup per local day); in a plain browser preview it comes from
// `mock.ts`, so the pages can be designed without a daemon.

import { effort, formatDuration, isoDay, percents, localDate, type DayRollup, type History, type ProjectDay } from './api';
import * as mock from './mock';
import type { DayActivity, DayRecap, Marker, Project, Range, Session, Share, Snapshot } from './mock';
import { tokenTotal, type UsageDay } from './usage';

export interface Overview {
  days: DayActivity[];
  hand: number;
  ai: number;
  test: number;
  away: number;
  counted: number;
  activeDays: number;
  bestDay: DayActivity | null;
  projects: { name: string; hand: number; ai: number; test: number }[];
  languages: Share[];
  tools: Share[];
  steering: {
    /** Prompts after the first, per agent session. */
    reprompts: number | null;
    /** The same for the period before, for comparison. */
    repromptsBefore: number | null;
    /** % of agent-written lines still in the repo a week later. */
    keptAi: number | null;
    checkins: number;
    /** % of the code lines you committed that the agent didn't write. */
    ownCode: number | null;
    /** Prompts that sent the agent back to change files it had already changed. */
    rework: number;
    /** A tool call failed, you told the agent what to do, and it then worked. */
    fixLoops: number;
  };
  tokens: { total: string; apiPrice: string; paid: string | null };
}

export interface TodayView {
  date: string;
  now: string | null;
  sessions: Session[];
  markers: Marker[];
  stats: { prompts: number; diffsReviewed: number; checkins: number; commits: number; agentSeconds: number };
  notes: { at: string; text: string }[];
}

/** One project on one day, zero-filled on days it saw no work. */
export interface ProjectDayRow extends ProjectDay {
  date: string;
  /** Check-ins answered for Byte about this project. */
  checkins: number;
  /** What every project's tokens cost that day at API prices, for this one's share. */
  dayCost: number;
}

/** Something that happened in a project, at a local `HH:MM`. */
export type LogEntry =
  | { kind: 'session'; at: string; end: string; seconds: number; counted: boolean; prompts: number }
  | { kind: 'commit'; at: string; commit: string; byAgent: boolean; added: number | null; removed: number | null }
  | { kind: 'checkin' | 'note'; at: string; text: string | null }
  | { kind: 'snapshot'; at: string; branch: string; commit: string; files: number };

export interface LogDay {
  date: string;
  /** Effort that day (Hands-on, Watching and Testing). */
  seconds: number;
  /** Oldest first. */
  entries: LogEntry[];
}

export interface ProjectDetail {
  name: string;
  /** Every day since tracking started, oldest first. */
  days: ProjectDayRow[];
  /** Days with anything recorded, newest first. */
  log: LogDay[];
  /** Unix ms of the last thing recorded. */
  lastTs: number | null;
}

export interface Dashboard {
  /** Today, `YYYY-MM-DD`. */
  end: string;
  trackingSince: string;
  /** `server`: effort is the official number; `local`: counted on this computer; `sample`: preview. */
  source: 'server' | 'local' | 'sample';
  today: TodayView;
  byteLine: string;
  /** Every day since tracking started, oldest first. */
  activity: DayActivity[];
  overview(range: Range): Overview;
  /** Every project with counted time since tracking started, most recent first. */
  projects: Project[];
  /** Everything about one project, or null when nothing was ever recorded for it. */
  project(name: string): ProjectDetail | null;
  /** Every day from `from` to `to` (inclusive, `YYYY-MM-DD`), newest first, clipped to
   *  the days tracked so far. */
  recaps(from: string, to: string): DayRecap[];
  /** Newest first. */
  snapshots: Snapshot[];
  /** Agent tokens and their price, every day since tracking started, oldest first. */
  usage: UsageDay[];
  planMonthlyUsd: number | null;
}

/** Days in a row with counted time, ending today, and the longest run ever. An empty today
 *  doesn't break the run: today isn't over, so until something is counted yesterday's stands. */
export function streaks(days: DayActivity[]): { current: number; best: number } {
  let best = 0;
  let run = 0;
  let toYesterday = 0;
  for (const d of days) {
    toYesterday = run;
    run = effort(d) > 0 ? run + 1 : 0;
    best = Math.max(best, run);
  }
  return { current: run || toYesterday, best };
}

// ---- formatting helpers ----------------------------------------------------------------

const pad = (n: number) => String(n).padStart(2, '0');

/** Unix ms -> `HH:MM` local, 24-hour (what the timeline positions by). */
function hhmm(ms: number): string {
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** `3_400_000` -> `3.4M`. */
export function compactNumber(n: number): string {
  if (n >= 1e9) return `${(n / 1e9).toFixed(1)}B`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${Math.round(n / 1e3)}K`;
  return String(n);
}

export function dollars(v: number): string {
  if (v < 10) return `$${v.toFixed(2)}`;
  return `$${Math.round(v).toLocaleString('en-US')}`;
}

/** "12 min ago", "3 h ago", "Yesterday", "Thursday", "2 Nov". */
export function lastActive(ms: number | null, now = Date.now()): string {
  if (!ms) return '–';
  const min = Math.round((now - ms) / 60000);
  if (min < 1) return 'Just now';
  if (min < 60) return `${min} min ago`;
  const today = localDate(isoDay(new Date(now)));
  const days = Math.round((today.getTime() - localDate(isoDay(new Date(ms))).getTime()) / 86_400_000);
  if (days === 0) return `${Math.round(min / 60)} h ago`;
  if (days === 1) return 'Yesterday';
  if (days < 7) return new Date(ms).toLocaleDateString('en-GB', { weekday: 'long' });
  return new Date(ms).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
}

export function addDays(iso: string, n: number): string {
  const d = localDate(iso);
  d.setDate(d.getDate() + n);
  return isoDay(d);
}

/** The start of a day's last minute, unix ms. A day isn't always 24 hours: the clocks change. */
const lastMinute = (iso: string) => localDate(addDays(iso, 1)).getTime() - 60_000;

export function sumMaps(maps: Record<string, number>[]): Share[] {
  const out = new Map<string, number>();
  for (const m of maps) for (const [k, v] of Object.entries(m)) out.set(k, (out.get(k) ?? 0) + v);
  return [...out].map(([name, seconds]) => ({ name, seconds })).sort((a, b) => b.seconds - a.seconds);
}

/**
 * The top `n` of `shares`, where they're a share of `total` seconds. When some of `total` is in
 * none of them (time with no language: a terminal, an agent chat, a file type nobody named),
 * the last place goes to an "Other" row holding that and whatever ranked below, so the rows
 * add up to the total.
 */
export function withOther(shares: Share[], total: number, n = 6): Share[] {
  const named = shares.reduce((t, s) => t + s.seconds, 0);
  if (total - named < 60) return shares.slice(0, n);
  const top = shares.slice(0, n - 1);
  return [...top, { name: 'Other', seconds: total - top.reduce((t, s) => t + s.seconds, 0), other: true }];
}

export const ratio = (a: number, b: number) => (b > 0 ? a / b : null);
export const pct = (a: number, b: number) => (b > 0 ? Math.round((a / b) * 100) : null);
const projectName = (p: string | null) => p ?? 'No project';

/** Where a project's page lives (the app is prerendered, so the name rides in the query). */
export const projectHref = (name: string) => `/projects/view?name=${encodeURIComponent(name)}`;

export function emptyProjectDay(date: string, project: string | null): ProjectDayRow {
  return {
    date,
    project,
    hand: 0,
    ai: 0,
    test: 0,
    away: 0,
    prompts: 0,
    tasks: 0,
    reprompts: 0,
    commits: 0,
    languages: {},
    tools: {},
    last_ts: null,
    ai_lines_checked: 0,
    ai_lines_kept: 0,
    rework_rounds: 0,
    agent_lines: 0,
    own_lines: 0,
    tokens: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
    cost_usd: 0,
    checkins: 0,
    dayCost: 0
  };
}

/** Whole days from `a` to `b` (`YYYY-MM-DD`), never shifted by daylight saving. */
export const daysBetween = (a: string, b: string) =>
  Math.round((localDate(b).getTime() - localDate(a).getTime()) / 86_400_000);

/** How many weekly columns the project timeline shows: every week since tracking started, up to a year. */
export const timelineWeeks = (since: string, end: string) =>
  Math.min(52, Math.max(4, Math.ceil((daysBetween(since, end) + 1) / 7)));

type ProjectDaySlice = Pick<
  ProjectDay,
  'hand' | 'ai' | 'test' | 'tasks' | 'reprompts' | 'ai_lines_checked' | 'ai_lines_kept' | 'languages' | 'tools' | 'last_ts'
> & { date: string };

/** One project's row on the Projects page, from its days (any order, gaps allowed). */
export function summarizeProject(name: string, rows: ProjectDaySlice[], end: string, weeks: number): Project {
  const sum = (f: (r: ProjectDaySlice) => number, rs = rows) => rs.reduce((t, r) => t + f(r), 0);
  const worked = rows.filter((r) => effort(r) > 0);
  const shares = percents({ hand: sum((r) => r.hand), ai: sum((r) => r.ai), test: sum((r) => r.test) });
  const weekFrom = addDays(end, -6);
  const bins = new Array<number>(weeks).fill(0);
  for (const r of worked) {
    const i = weeks - 1 - Math.floor(daysBetween(r.date, end) / 7);
    if (i >= 0) bins[i] += effort(r) / 60;
  }
  const langs = sumMaps(rows.map((r) => r.languages)).slice(0, 2).map((x) => x.name);
  const tool = sumMaps(rows.map((r) => r.tools))[0]?.name;
  const lastTs = Math.max(0, ...rows.map((r) => r.last_ts ?? 0)) || null;
  return {
    name,
    stack: [...langs, ...(tool ? [tool] : [])],
    totalSeconds: sum(effort),
    weekSeconds: sum(effort, worked.filter((r) => r.date >= weekFrom && r.date <= end)),
    todaySeconds: sum(effort, worked.filter((r) => r.date === end)),
    weeks: bins.map(Math.round),
    shares,
    keptAi: pct(sum((r) => r.ai_lines_kept), sum((r) => r.ai_lines_checked)),
    reprompts: ratio(sum((r) => r.reprompts), sum((r) => r.tasks)),
    activeDays: new Set(worked.map((r) => r.date)).size,
    firstDate: worked.reduce<string | null>((m, r) => (m === null || r.date < m ? r.date : m), null),
    lastTs,
    lastActive: lastActive(lastTs)
  };
}

/** Most recently active first; projects never stamped fall back to their last day. */
export const byRecency = (a: Project, b: Project) => (b.lastTs ?? 0) - (a.lastTs ?? 0) || b.totalSeconds - a.totalSeconds;

// ---- from the daemon's history -------------------------------------------------------------

export function fromHistory(h: History): Dashboard {
  // A daemon from before Testing doesn't send it.
  const days = h.days.map((d) => ({
    ...d,
    test: d.test ?? 0,
    projects: d.projects.map((p) => ({ ...p, test: p.test ?? 0 }))
  }));
  const end = h.today;
  const byDate = new Map(days.map((d) => [d.date, d]));
  const todayRoll: DayRollup | undefined = byDate.get(end);
  const activity: DayActivity[] = days.map((d) => ({ date: d.date, hand: d.hand, ai: d.ai, test: d.test, away: d.away }));
  const plan = h.settings.plan_monthly_usd;

  const lastN = (n: number) => days.slice(-n);

  function overview(range: Range): Overview {
    const span = mock.ranges.find((r) => r.id === range)?.days ?? null;
    const slice = span ? lastN(span) : days;
    const act = slice.map((d) => ({ date: d.date, hand: d.hand, ai: d.ai, test: d.test, away: d.away }));
    const hand = slice.reduce((t, d) => t + d.hand, 0);
    const ai = slice.reduce((t, d) => t + d.ai, 0);
    const test = slice.reduce((t, d) => t + d.test, 0);
    const away = slice.reduce((t, d) => t + d.away, 0);
    const best = act.reduce<DayActivity | null>((b, d) => (effort(d) > (b ? effort(b) : 0) ? d : b), null);

    const proj = new Map<string, Overview['projects'][number]>();
    for (const d of slice)
      for (const p of d.projects) {
        const name = projectName(p.project);
        const row = proj.get(name) ?? { name, hand: 0, ai: 0, test: 0 };
        row.hand += p.hand;
        row.ai += p.ai;
        row.test += p.test;
        proj.set(name, row);
      }

    const reprompts = (ds: DayRollup[]) =>
      ratio(
        ds.reduce((t, d) => t + d.reprompts, 0),
        ds.reduce((t, d) => t + d.tasks, 0)
      );
    const before = span ? days.slice(Math.max(0, days.length - 2 * span), days.length - span) : [];

    // Kept code is judged a week after it was written: look at lines from a week earlier.
    const keptWindow = span
      ? days.filter((d) => d.date >= addDays(end, -span - 6) && d.date <= addDays(end, -7))
      : days;
    const kept = pct(
      keptWindow.reduce((t, d) => t + d.ai_lines_kept, 0),
      keptWindow.reduce((t, d) => t + d.ai_lines_checked, 0)
    );

    const tokens = slice.reduce((t, d) => t + d.tokens.input + d.tokens.output + d.tokens.cache_read + d.tokens.cache_write, 0);
    const cost = slice.reduce((t, d) => t + d.cost_usd, 0);
    // The subscription, spread evenly over the days in the range.
    const paid = plan === null ? null : dollars((plan * slice.length) / 30.4);

    return {
      days: act,
      hand,
      ai,
      test,
      away,
      counted: effort({ hand, ai, test }),
      activeDays: act.filter((d) => effort(d) > 0).length,
      bestDay: best,
      projects: [...proj.values()],
      languages: withOther(sumMaps(slice.map((d) => d.languages)), effort({ hand, ai, test })),
      tools: sumMaps(slice.map((d) => d.tools)).slice(0, 6),
      steering: {
        reprompts: reprompts(slice),
        repromptsBefore: before.length ? reprompts(before) : null,
        keptAi: kept,
        checkins: slice.reduce((t, d) => t + d.checkins, 0),
        ownCode: pct(
          slice.reduce((t, d) => t + (d.own_lines ?? 0), 0),
          slice.reduce((t, d) => t + (d.own_lines ?? 0) + (d.agent_lines ?? 0), 0)
        ),
        rework: slice.reduce((t, d) => t + (d.rework_rounds ?? 0), 0),
        fixLoops: slice.reduce((t, d) => t + (d.fix_loops ?? 0), 0)
      },
      tokens: { total: compactNumber(tokens), apiPrice: dollars(cost), paid }
    };
  }

  // ---- today ----
  const blocks = todayRoll?.blocks ?? [];
  const dayEnd = lastMinute(end);
  const sessions: Session[] = blocks.map((b) => ({
    start: hhmm(b.start),
    end: hhmm(Math.min(b.end, dayEnd)),
    counted: b.counted,
    task: b.prompts ? `${b.prompts} prompt${b.prompts === 1 ? '' : 's'}` : 'At the computer',
    project: b.project,
    prompts: b.prompts,
    seconds: b.seconds
  }));
  const markerLabel = (m: DayRollup['markers'][number]) =>
    m.kind === 'commit'
      ? `Commit${m.commit ? ` ${m.commit}` : ''}${m.by_agent ? ' (agent)' : ''}`
      : m.kind === 'note'
        ? 'Note'
        : m.kind === 'snapshot'
          ? 'Snapshot'
          : 'Check-in';
  const today: TodayView = {
    date: end,
    now: hhmm(Date.now()),
    sessions,
    markers: (todayRoll?.markers ?? []).map((m) => ({
      at: hhmm(m.ts),
      kind: m.kind === 'commit' ? 'commit' : 'checkin',
      label: markerLabel(m)
    })),
    stats: {
      prompts: todayRoll?.prompts ?? 0,
      diffsReviewed: todayRoll?.diffs_reviewed ?? 0,
      checkins: todayRoll?.checkins ?? 0,
      commits: todayRoll?.commits ?? 0,
      agentSeconds: todayRoll?.agent_seconds ?? 0
    },
    notes: (todayRoll?.markers ?? [])
      .filter((m) => m.text)
      .map((m) => ({ at: hhmm(m.ts), text: m.text as string }))
  };

  // ---- Byte's line: one honest observation about today ----
  const yesterday = byDate.get(addDays(end, -1));
  const streak = streaks(activity).current;
  const soFar = todayRoll ? effort(todayRoll) : 0;
  const before = yesterday ? effort(yesterday) : 0;
  const rate = (d?: DayRollup) => (d && d.tasks ? d.reprompts / d.tasks : null);
  const rNow = rate(todayRoll);
  const rThen = rate(yesterday);
  let byteLine: string;
  if (soFar === 0) byteLine = 'Nothing counted yet today. Your first prompt or keystroke starts the clock.';
  else if (rNow !== null && rThen !== null && rThen > 0 && rNow <= rThen * 0.85)
    byteLine = `You reprompted ${Math.round((1 - rNow / rThen) * 100)}% less than yesterday. Good steering.`;
  else if (before > 0 && soFar > before)
    byteLine = `${formatDuration(soFar - before)} more effort than yesterday already.`;
  else if (streak >= 3) byteLine = `${streak} days in a row. Keep it going.`;
  else byteLine = `${formatDuration(soFar)} of effort so far today.`;

  // ---- projects: every one since tracking started ----
  const perProject = new Map<string, ProjectDaySlice[]>();
  for (const d of days)
    for (const p of d.projects) {
      const name = projectName(p.project);
      const rows = perProject.get(name) ?? [];
      rows.push({ ...p, date: d.date });
      perProject.set(name, rows);
    }
  const weeks = timelineWeeks(h.since ?? end, end);
  const projects: Project[] = [...perProject]
    .map(([name, rows]) => summarizeProject(name, rows, end, weeks))
    .filter((p) => p.totalSeconds > 0)
    .sort(byRecency);

  // ---- one project ----
  function project(name: string): ProjectDetail | null {
    const mine = <T extends { project: string | null }>(x: T) => projectName(x.project) === name;
    const rows: ProjectDayRow[] = days.map((d) => {
      const p = d.projects.find(mine);
      const checkins = d.markers.filter((m) => m.kind === 'checkin' && mine(m)).length;
      const dayCost = d.cost_usd;
      return p
        ? { ...p, date: d.date, checkins, dayCost }
        : { ...emptyProjectDay(d.date, name), checkins, dayCost };
    });
    const log: LogDay[] = [];
    for (let i = days.length - 1; i >= 0; i--) {
      const d = days[i];
      const dEnd = lastMinute(d.date);
      const timed: { ts: number; entry: LogEntry }[] = [
        ...d.blocks.filter(mine).map((b) => ({
          ts: b.start,
          entry: {
            kind: 'session',
            at: hhmm(b.start),
            end: hhmm(Math.min(b.end, dEnd)),
            // A block that didn't count has no counted seconds: show how long the agent ran.
            seconds: b.counted ? b.seconds : Math.round((Math.min(b.end, dEnd) - b.start) / 1000),
            counted: b.counted,
            prompts: b.prompts
          } satisfies LogEntry
        })),
        ...d.markers.filter(mine).map((m) => {
          const at = hhmm(m.ts);
          const entry: LogEntry =
            m.kind === 'commit'
              ? {
                  kind: 'commit',
                  at,
                  commit: m.commit ?? '',
                  byAgent: !!m.by_agent,
                  added: m.lines_added ?? null,
                  removed: m.lines_removed ?? null
                }
              : m.kind === 'snapshot'
                ? { kind: 'snapshot', at, branch: m.branch ?? '', commit: m.commit ?? '', files: m.files_changed ?? 0 }
                : { kind: m.kind, at, text: m.text ?? null };
          return { ts: m.ts, entry };
        })
      ];
      if (timed.length === 0) continue;
      const row = rows[i];
      log.push({
        date: d.date,
        seconds: effort(row),
        entries: timed.sort((a, b) => a.ts - b.ts).map((t) => t.entry)
      });
    }
    if (log.length === 0 && !rows.some((r) => effort(r) + r.away > 0)) return null;
    const lastTs = Math.max(0, ...rows.map((r) => r.last_ts ?? 0)) || null;
    return { name, days: rows, log, lastTs };
  }

  // ---- recaps ----
  function factsLine(d: DayRollup): string {
    const top = d.projects.filter((p) => effort(p) > 0).slice(0, 2);
    const parts = [
      top.map((p) => `${formatDuration(effort(p))} on ${projectName(p.project)}`).join(', '),
      d.prompts ? `${d.prompts} prompt${d.prompts === 1 ? '' : 's'}` : '',
      d.commits ? `${d.commits} commit${d.commits === 1 ? '' : 's'}` : ''
    ].filter(Boolean);
    return parts.length ? `${parts.join(', ')}.` : 'A little time counted.';
  }
  function recaps(from: string, to: string): DayRecap[] {
    const out: DayRecap[] = [];
    const first = h.since ?? days[0]?.date ?? end;
    for (let date = to < end ? to : end; date >= from && date >= first; date = addDays(date, -1)) {
      const d = byDate.get(date);
      const effortD = d ? effort(d) : 0;
      out.push({
        date,
        handSeconds: d?.hand ?? 0,
        aiSeconds: d?.ai ?? 0,
        testSeconds: d?.test ?? 0,
        awaySeconds: d?.away ?? 0,
        checkins: d?.checkins ?? 0,
        projects: (d?.projects ?? [])
          .filter((p) => effort(p) > 0)
          .map((p) => ({ name: projectName(p.project), seconds: effort(p) }))
          .sort((a, b) => b.seconds - a.seconds),
        summary: !d || effortD === 0 ? 'Nothing tracked.' : (d.summary ?? factsLine(d))
      });
    }
    return out;
  }

  // ---- snapshots ----
  const snapshots: Snapshot[] = days
    .flatMap((d) =>
      d.markers
        .filter((m) => m.kind === 'snapshot')
        .map((m) => {
          const block = d.blocks.find((b) => b.counted && b.start <= m.ts + 60_000 && b.end >= m.ts - 60_000);
          return {
            date: d.date,
            at: hhmm(m.ts),
            project: projectName(m.project),
            branch: m.branch ?? '',
            commit: m.commit ?? '',
            filesChanged: m.files_changed ?? 0,
            window: block ? `${hhmm(block.start)}–${hhmm(block.end)}` : '–',
            ts: m.ts,
            picture: null
          };
        })
    )
    .sort((a, b) => b.ts - a.ts);

  return {
    end,
    trackingSince: h.since ?? end,
    source: h.source,
    today,
    byteLine,
    activity,
    overview,
    projects,
    project,
    recaps,
    snapshots,
    usage: days.map((d) => ({
      date: d.date,
      tokens: d.tokens,
      cost: d.cost_usd,
      models: d.models ?? {},
      agents: d.agents ?? {},
      projects: d.projects
        .filter((p) => p.tokens && tokenTotal(p.tokens) > 0)
        .map((p) => ({ name: projectName(p.project), tokens: p.tokens!, cost: p.cost_usd ?? 0 }))
    })),
    planMonthlyUsd: plan
  };
}

// ---- from the sample data (browser preview) ------------------------------------------------

export function fromMock(): Dashboard {
  const end = mock.today.date;
  const activity = mock.activity(end);
  const weeks = timelineWeeks(mock.trackingSince, end);
  const details = mock.projectNames
    .map((name) => mock.projectDetail(name, end))
    .filter((p): p is ProjectDetail => p !== null);
  const projects = details
    .map((d) => ({ ...summarizeProject(d.name, d.days, end, weeks), lastTs: d.lastTs, lastActive: lastActive(d.lastTs) }))
    .filter((p) => p.totalSeconds > 0)
    .sort(byRecency);

  // Per day: which sample projects had time, and their check-ins.
  const perDay = new Map<string, { projects: { name: string; seconds: number }[]; checkins: number }>();
  for (const p of details)
    for (const r of p.days) {
      if (effort(r) === 0) continue;
      const day = perDay.get(r.date) ?? { projects: [], checkins: 0 };
      day.projects.push({ name: p.name, seconds: effort(r) });
      day.checkins += r.checkins;
      perDay.set(r.date, day);
    }
  const byDate = new Map(activity.map((d, i) => [d.date, { d, i }]));

  // Agent tokens per day, from the sample projects' tokens.
  const tokensOn = new Map<string, { name: string; tokens: DayRollup['tokens'] }[]>();
  for (const p of details)
    for (const r of p.days)
      if (r.tokens && tokenTotal(r.tokens) > 0) tokensOn.set(r.date, [...(tokensOn.get(r.date) ?? []), { name: p.name, tokens: r.tokens }]);
  const usage = activity.map((a, i) => mock.usageDay(a.date, activity.length - 1 - i, tokensOn.get(a.date) ?? []));

  function recaps(from: string, to: string): DayRecap[] {
    const out: DayRecap[] = [];
    for (let date = to < end ? to : end; date >= from && date >= mock.trackingSince; date = addDays(date, -1)) {
      const hit = byDate.get(date);
      const d = hit?.d ?? { date, hand: 0, ai: 0, test: 0, away: 0 };
      const on = effort(d) > 0;
      const extra = perDay.get(date);
      out.push({
        date,
        handSeconds: d.hand,
        aiSeconds: d.ai,
        testSeconds: d.test,
        awaySeconds: d.away,
        checkins: on ? Math.max(1, extra?.checkins ?? 0) : 0,
        projects: on ? [...(extra?.projects ?? [])].sort((a, b) => b.seconds - a.seconds) : [],
        summary: on ? mock.summaries[(hit?.i ?? 0) % mock.summaries.length] : 'Nothing tracked.'
      });
    }
    return out;
  }

  return {
    end,
    trackingSince: mock.trackingSince,
    source: 'sample',
    today: { ...mock.today, notes: mock.byte.notes },
    byteLine: mock.byte.line,
    activity,
    overview: (range) => mock.overview(range, end),
    projects,
    project: (name) => mock.projectDetail(name, end),
    recaps,
    snapshots: mock.snapshots,
    usage,
    planMonthlyUsd: 20
  };
}
