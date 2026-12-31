// Thin wrappers over the Tauri commands in src-tauri/src/lib.rs.
// The webview never talks to the daemon directly: the Rust side holds the local API token.

import { Channel, invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export type ByteMode = 'question' | 'note' | 'info';
/** Matches `static/byte/byte-<mood>.png`: wave (default), happy (excited), nerd (smart), dumb
 * (confused), agent (sunglasses and a tie: setup's agents and privacy steps). */
export type ByteMood = 'wave' | 'happy' | 'nerd' | 'dumb' | 'agent';

export interface BytePrompt {
  mode: ByteMode;
  id: string | null;
  text: string;
  mood: ByteMood;
  project: string | null;
}

export interface RecapProject {
  project: string | null;
  human_seconds: number;
  ai_assisted_seconds: number;
  /** Missing from servers older than Testing. */
  testing_seconds?: number;
  unattended_seconds: number;
}

export interface Recap {
  date: string;
  human_seconds: number;
  ai_assisted_seconds: number;
  /** Missing from servers older than Testing. */
  testing_seconds?: number;
  unattended_seconds: number;
  checkins: number;
  projects: RecapProject[];
  /** True when the server couldn't be reached and the daemon counted this computer locally. */
  estimated?: boolean;
}

export interface DaemonStatus {
  version: string;
  uptime_s: number;
  event_count: number;
  pending_events: number;
  last_sync_at: string | null;
  logged_in: boolean;
  /** Set after `hindsight-daemon login`; missing on older daemons. */
  username?: string | null;
  /** Slack ID shared by Hack Club Auth at sign-in. */
  slack_id?: string | null;
  snoozed_until: string | null;
  /** Attention window in seconds, set by the server. */
  attention_window_s: number;
  /** Seconds you have to react for Watching to count, set by the server. */
  confirm_window_s?: number;
}

// ---- history: one rollup per local day (crates/hindsight-daemon/src/rollup.rs) ----

export interface Tokens {
  input: number;
  output: number;
  cache_read: number;
  cache_write: number;
}

/** Finished agent runs of one model or one agent (`UsageRow` in crates/hindsight-core/src/rollup.rs). */
export interface UsageRow {
  runs: number;
  tokens: Tokens;
  /** Null when no run used a model with a known price: unknown, never $0. */
  cost_usd: number | null;
  /** What the cache reads saved against the input price; null like `cost_usd`. */
  cache_saved_usd?: number | null;
}

export interface ProjectDay {
  project: string | null;
  hand: number;
  ai: number;
  test: number;
  away: number;
  prompts: number;
  tasks: number;
  reprompts: number;
  commits: number;
  languages: Record<string, number>;
  tools: Record<string, number>;
  /** Unix ms. */
  last_ts: number | null;
  ai_lines_checked: number;
  ai_lines_kept: number;
  /** Prompts that sent the agent back to change a file it had already changed that day. */
  rework_rounds: number;
  /** Failed tool calls you steered the agent through. Absent from older servers. */
  fix_loops?: number;
  /** Tests, builds and lints the agents ran, how many failed, and how many of those passed
   *  later that day. Never counted as time. Absent from older servers. */
  checks?: number;
  checks_failed?: number;
  checks_fixed?: number;
  /** Lines this day's commits added to code files: written by the agent, and not. */
  agent_lines: number;
  own_lines: number;
  /** Tokens the agent used on this project, and their price at API rates (daemons from
   *  before per-project tokens leave these out). */
  tokens?: Tokens;
  cost_usd?: number;
}

export interface Block {
  /** Unix ms. */
  start: number;
  end: number;
  counted: boolean;
  project: string | null;
  prompts: number;
  /** Seconds that count inside the block (it may span short gaps). */
  seconds: number;
}

export interface DayMarker {
  ts: number;
  kind: 'checkin' | 'note' | 'snapshot' | 'commit';
  project: string | null;
  text?: string;
  branch?: string;
  commit?: string;
  files_changed?: number;
  lines_added?: number;
  lines_removed?: number;
  by_agent?: boolean;
}

export interface DayRollup {
  date: string;
  hand: number;
  ai: number;
  test: number;
  away: number;
  checkins: number;
  projects: ProjectDay[];
  languages: Record<string, number>;
  tools: Record<string, number>;
  prompts: number;
  tasks: number;
  reprompts: number;
  diffs_reviewed: number;
  commits: number;
  agent_seconds: number;
  ai_lines_added: number;
  tokens: Tokens;
  cost_usd: number;
  /** Runs by model id (`unknown` when a run didn't say) and by agent (`claude_code`,
   *  `codex`, `cursor_agent`, ...). Rollups from older daemons and servers leave them out. */
  models?: Record<string, UsageRow>;
  agents?: Record<string, UsageRow>;
  blocks: Block[];
  markers: DayMarker[];
  first_ts: number | null;
  last_ts: number | null;
  ai_lines_checked: number;
  ai_lines_kept: number;
  rework_rounds: number;
  fix_loops?: number;
  agent_lines: number;
  own_lines: number;
  /** Effort numbers are the server's (all devices). */
  official: boolean;
  summary: string | null;
}

export interface Settings {
  plan_monthly_usd: number | null;
  summaries: boolean;
  /** Snapshot pictures go up to the website. Off, only proof of each one travels. */
  upload_pictures: boolean;
  /** Which agent writes the day summaries (`SummaryAgent.id`); null is the one you use most. */
  summary_agent: string | null;
}

export interface SummaryAgent {
  id: string;
  name: string;
  installed: boolean;
}

export interface SummaryAgents {
  /** Every agent that can write summaries, the ones you use most first. */
  agents: SummaryAgent[];
  /** The id automatic picks: the one you use most that's installed. */
  automatic: string | null;
}

export interface History {
  source: 'server' | 'local';
  since: string | null;
  today: string;
  /** Every day from `since` to `today`, oldest first. */
  days: DayRollup[];
  settings: Settings;
}

export interface Connection {
  id: string;
  name: string;
  detail: string;
  connected: boolean;
  last_seen: string | null;
}

/** Mirrors `DaemonInfo` in src-tauri/src/lib.rs. */
export interface DaemonInfo {
  /** The app keeps the daemon running (an installed app). */
  managed: boolean;
  /** How to run the daemon in a terminal: the installed one's full path, or `hindsight-daemon`. */
  command: string;
  /** Why the daemon last failed to start or stopped, if it did. */
  problem: string | null;
}

/** Your account as the server keeps it (`Profile` in crates/hindsight-server/src/profile.rs). */
export interface Profile {
  username: string;
  display_name: string | null;
  /** Your Slack picture, copied when the account was made. */
  avatar_url: string | null;
  slack_id: string | null;
  /** ISO 3166-1 alpha-2, like `PL`. */
  country: string | null;
  /** An IANA zone, like `Europe/Warsaw`; null when each computer uses its own clock. */
  timezone: string | null;
  public_profile: boolean;
  /** Listed on the leaderboard; apart from Public stats. Missing from an older server. */
  on_leaderboard?: boolean;
  /** When the username can change next (once every 30 days); null when it can now. */
  username_locked_until: string | null;
}

/** What to change; a field left out stays. An empty country or time zone clears it. */
export type ProfileChange = Partial<{
  display_name: string;
  username: string;
  country: string;
  timezone: string;
  public_profile: boolean;
  on_leaderboard: boolean;
}>;

/** A computer signed in to your account (`DeviceRow` in profile.rs). */
export interface Device {
  id: string;
  name: string;
  /** `windows`, `macos`, `linux` or `unknown`. */
  platform: string;
  created_at: string;
  last_seen_at: string | null;
  this_device: boolean;
}

export type LeaderboardRange = '24h' | '7d';
export type LeaderboardBy = 'time' | 'tokens';

/** One person's range on the leaderboard (`Totals` in crates/hindsight-server/src/leaderboard.rs). */
export interface LeaderboardTotals {
  hands_on_s: number;
  watching_s: number;
  /** Missing from a server without Testing. */
  testing_s?: number;
  tokens: Tokens;
}

export interface LeaderboardEntry extends LeaderboardTotals {
  /** People level with each other share a place: 1, 1, 3. */
  rank: number;
  username: string;
  /** The display name, else the username. */
  name: string;
  avatar_url: string | null;
  you: boolean;
}

/** The person one place up or down; `gap` is in seconds or tokens. */
export interface LeaderboardNeighbour {
  rank: number;
  name: string;
  gap: number;
}

export interface LeaderboardMe extends LeaderboardTotals {
  /** Your place, or the one you'd have if you were listed; null with nothing to rank. */
  rank: number | null;
  username: string;
  name: string;
  avatar_url: string | null;
  /** Others see you on the board. */
  listed: boolean;
  /** Your Leaderboard switch. On without being `listed`, your account is held. */
  on_leaderboard: boolean;
  /** The page of the list you're on; null when you aren't in it. */
  page: number | null;
  ahead: LeaderboardNeighbour | null;
  behind: LeaderboardNeighbour | null;
}

export interface Leaderboard {
  range: LeaderboardRange;
  by: LeaderboardBy;
  /** Where the range starts. */
  start: string;
  /** How many people have a place, on any page. */
  people: number;
  /** The first place's seconds or tokens: what every page's bars are drawn against. */
  top: number;
  /** Which page `rows` is, from 1, and how many there are. */
  page: number;
  pages: number;
  rows: LeaderboardEntry[];
  me: LeaderboardMe;
}

/** True when running inside the Tauri webview (false in a plain browser `vite dev` tab). */
export const inTauri = (): boolean => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

export const getBytePrompt = () => invoke<BytePrompt | null>('get_byte_prompt');
export const byteSubmit = (text: string) => invoke<void>('byte_submit', { text });
export const byteSkip = () => invoke<void>('byte_skip');
export const byteDismiss = () => invoke<void>('byte_dismiss');
export const getRecap = () => invoke<Recap>('get_recap');
export const getStatus = () => invoke<DaemonStatus>('get_status');
export const getHistory = () => invoke<History>('get_history');
export const getConnections = () => invoke<Connection[]>('get_connections');
/** Send only what changed; answers with every setting as saved. */
export const setSettings = (change: Partial<Settings>) => invoke<Settings>('set_settings', { change });
export const getSummaryAgents = () => invoke<SummaryAgents>('get_summary_agents');
export const getProfile = () => invoke<Profile>('get_profile');
export const setProfile = (change: ProfileChange) => invoke<Profile>('set_profile', { change });
/** Copy the Slack name and picture onto your profile again. */
export const refreshSlack = () => invoke<Profile>('refresh_slack');
/** Opens the download page (GitHub releases) in the browser. */
export const openDownload = () => invoke<void>('open_download');
/** The stores that have the browser extension. */
export type ExtensionStore = 'chrome' | 'firefox';
/** Opens the browser extension's page in a store in the browser. */
export const openExtensionStore = (store: ExtensionStore) => invoke<void>('open_extension_store', { store });
export const getDevices = () => invoke<Device[]>('get_devices');
export const getLeaderboard = (range: LeaderboardRange, by: LeaderboardBy, page: number) =>
  invoke<Leaderboard>('get_leaderboard', { range, by, page });
export const renameDevice = (id: string, name: string) => invoke<void>('rename_device', { id, name });
/** Sign another computer out; its key stops working. */
export const revokeDevice = (id: string) => invoke<void>('revoke_device', { id });
/** Opens the Byte popup in note mode. */
export const openNote = () => invoke<void>('open_note');
/** Mirrors `SnapshotTaken` in src-tauri/src/lib.rs. */
export interface SnapshotTaken {
  /** The snapshot's time (ms), which names its picture. */
  ts: number;
  /** Why there is no picture, when the capture or the save failed. */
  picture_error: string | null;
}

/** Captures the screen (Hindsight's windows step aside) and records a snapshot. */
export const takeSnapshot = () => invoke<SnapshotTaken>('take_snapshot');
/** Times (ms) of the snapshots with a picture on this computer. */
export const snapshotPictures = () => invoke<number[]>('snapshot_pictures');
/** Deletes a snapshot's picture; the snapshot stays in your history. */
export const deleteSnapshotPicture = (ts: number) => invoke<void>('delete_snapshot_picture', { ts });
/** Upload one picture and have the server check it is the one taken with its snapshot. */
export const verifySnapshotPicture = (ts: number) => invoke<void>('verify_snapshot_picture', { ts });
/** The tray took a snapshot. */
export const onSnapshotTaken = (cb: () => void): Promise<UnlistenFn> =>
  listen('snapshot:taken', () => cb());

/** Where a snapshot's picture is served (the `snapshot` URI scheme, pictures.rs). A picture
 * name that starts with `/` is a sample file of the browser preview. */
export function snapshotPictureUrl(picture: string, thumb = false): string {
  if (picture.startsWith('/')) return picture;
  const name = `${picture}${thumb ? '.thumb' : ''}.jpg`;
  return /Windows/i.test(navigator.userAgent)
    ? `http://snapshot.localhost/${name}`
    : `snapshot://localhost/${name}`;
}
export const snoozeByte = (minutes: number) => invoke<void>('snooze_byte', { minutes });
export const daemonInfo = () => invoke<DaemonInfo>('daemon_info');
/** Starts the installed daemon if it isn't running; true if it was started. */
export const startDaemon = () => invoke<boolean>('start_daemon');

// ---- account (daemon `account.rs`) ----

/** Where a sign in from Settings stands; a finished one shows as `logged_in` in the status. */
export type LoginState =
  | { state: 'idle' }
  | { state: 'waiting'; user_code: string; verification_uri: string; expires_at: string }
  | { state: 'failed'; error: string };

export interface SignedOut {
  /** The last upload went through. */
  synced: boolean;
  /** The server ended this computer's key. */
  revoked: boolean;
  /** Events only on this computer; they upload after the next sign in. */
  pending_events: number;
}

export interface SyncResult {
  uploaded_events: number;
  uploaded_batches: number;
}

/** Gets a sign-in code; the daemon opens the approval page in the browser. */
export const loginStart = () => invoke<LoginState>('login_start');
export const loginState = () => invoke<LoginState>('login_state');
export const loginOpen = () => invoke<void>('login_open');
export const loginCancel = () => invoke<void>('login_cancel');
export const logout = () => invoke<SignedOut>('logout');
export const syncNow = () => invoke<SyncResult>('sync_now');
/** One tool's line from `hindsight-daemon connect` (`ToolSetup` in src-tauri/src/lib.rs). */
export interface ToolSetup {
  /** As `connect` names it: `Claude Code`, `Codex`, `Cursor agent`, `Cursor`, `VS Code`, ... */
  tool: string;
  state: 'connecting' | 'connected' | 'missing' | 'needs_you' | 'skipped' | 'failed';
  detail: string | null;
}

/** Connect every installed tool now, saying how each goes as it happens. False when this is a
 * development build with nothing to connect with. */
export const connectTools = (onTool: (t: ToolSetup) => void) =>
  invoke<boolean>('connect_tools', { onTool: new Channel<ToolSetup>(onTool) });

/** Null when this build can't start at login (a development build). */
export const getStartAtLogin = () => invoke<boolean | null>('get_start_at_login');
export const setStartAtLogin = (on: boolean) => invoke<boolean>('set_start_at_login', { on });

export const onBytePrompt =(cb: (p: BytePrompt) => void): Promise<UnlistenFn> =>
  listen<BytePrompt>('byte:prompt', (e) => cb(e.payload));
/** The question with this id no longer matters: you're back at work, or the agent is done. */
export const onByteLeave = (cb: (id: string | null) => void): Promise<UnlistenFn> =>
  listen<string | null>('byte:leave', (e) => cb(e.payload));

/** `3725` -> `1h 02m`; `540` -> `9m`; `0` -> `0m`. */
export function formatDuration(seconds: number): string {
  const minutes = Math.floor(Math.max(0, seconds) / 60);
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return h > 0 ? `${h}h ${String(m).padStart(2, '0')}m` : `${m}m`;
}

/** `'14:05'` -> 845 (minutes after midnight). */
export function clockMinutes(hhmm: string): number {
  const [h, m] = hhmm.split(':').map(Number);
  return h * 60 + m;
}

/** `'2026-11-21'` for a local Date. */
export function isoDay(date: Date): string {
  const p = (n: number) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${p(date.getMonth() + 1)}-${p(date.getDate())}`;
}

/** `'2026-11-21'` read as a local date, never shifted by time zone. */
export function localDate(isoDate: string): Date {
  const [y, mo, d] = isoDate.split('-').map(Number);
  return new Date(y, mo - 1, d);
}

/** `2026-11-21` -> `Saturday, 21 November`. */
export function formatDay(isoDate: string): string {
  const date = localDate(isoDate);
  if (Number.isNaN(date.getTime())) return isoDate;
  const weekday = date.toLocaleDateString('en-GB', { weekday: 'long' });
  const rest = date.toLocaleDateString('en-GB', { day: 'numeric', month: 'long' });
  return `${weekday}, ${rest}`;
}

/** `2026-11-21` -> `Sat 21 Nov`. */
export function formatShortDay(isoDate: string): string {
  return localDate(isoDate).toLocaleDateString('en-GB', {
    weekday: 'short',
    day: 'numeric',
    month: 'short'
  });
}

/** "just now", "4 min ago", "2 h ago". */
export function ago(iso: string | null, now = Date.now()): string | null {
  if (!iso) return null;
  const min = Math.round((now - new Date(iso).getTime()) / 60000);
  if (min < 1) return 'just now';
  if (min < 60) return `${min} min ago`;
  return `${Math.round(min / 60)} h ago`;
}

/** `14:05` in the user's own clock style. */
export const formatClock = (date: Date): string =>
  date.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });

/** Seconds by kind. Hands-on, Watching and Testing make up effort; Unattended isn't counted. */
export interface Split {
  hand: number;
  ai: number;
  test: number;
  away: number;
}

export const effort = (t: Omit<Split, 'away'>) => t.hand + t.ai + t.test;

/** Hands-on, Watching and Testing as whole percents of effort, which add up to 100. */
export function percents(t: Omit<Split, 'away'>): Omit<Split, 'away'> {
  const total = effort(t);
  if (!total) return { hand: 0, ai: 0, test: 0 };
  const hand = Math.round((t.hand / total) * 100);
  const test = Math.min(100 - hand, Math.round((t.test / total) * 100));
  return { hand, ai: 100 - hand - test, test };
}

/** `1h 20m hands-on, 40m watching`, and the testing if there was any. */
export const splitWords = (t: Omit<Split, 'away'>, sep = ', ') =>
  [
    `${formatDuration(t.hand)} hands-on`,
    `${formatDuration(t.ai)} watching`,
    ...(t.test ? [`${formatDuration(t.test)} testing`] : [])
  ].join(sep);

/** The same as shares. */
export function percentWords(t: Omit<Split, 'away'>) {
  const p = percents(t);
  return `${p.hand}% hands-on, ${p.ai}% watching${t.test ? `, ${p.test}% testing` : ''}`;
}
