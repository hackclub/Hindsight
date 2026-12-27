// Talking to the Hindsight daemon on this computer. No `vscode` import: settings are
// passed in.

import { promises as fs } from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';

import type { Report } from './reports';
import type { ProjectDay } from './ring';

export const DEFAULT_PORT = 5292;
/** The daemon accepts reports up to 10 minutes late; older ones are dropped here first. */
const MAX_REPORT_AGE_MS = 9 * 60_000;
/** Reports kept while the daemon can't be reached. */
const OUTBOX_MAX = 500;
/** Most reports the daemon takes in one request. */
const BATCH_MAX = 200;
/** Times in a row the daemon may fail on a batch (5xx) before it's dropped: one it can never
 *  store mustn't hold up everything after it. */
const MAX_FAILURES = 20;

export interface DaemonSettings {
  /** Empty: `HINDSIGHT_DATA_DIR`, or the daemon's default. */
  dataDir: string;
  /** 0: `HINDSIGHT_PORT`, or 5292. */
  port: number;
}

/** The daemon settings you made yourself. A folder's `.vscode/settings.json` is ignored:
 *  opening someone's repo mustn't decide where the token is read from or sent to. */
export function daemonSettings(config: {
  inspect<T>(key: string): { globalValue?: T } | undefined;
}): DaemonSettings {
  return {
    dataDir: (config.inspect<string>('dataDir')?.globalValue ?? '').trim(),
    port: config.inspect<number>('port')?.globalValue ?? 0,
  };
}

/** Where the daemon keeps `local-token`: the same place the `directories` crate puts
 *  `ProjectDirs::from("org", "hackclub", "hindsight").data_local_dir()`. */
export function defaultDataDir(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
  home: string = os.homedir(),
): string {
  if (env.HINDSIGHT_DATA_DIR) {
    return env.HINDSIGHT_DATA_DIR;
  }
  switch (platform) {
    case 'win32':
      return path.win32.join(
        env.LOCALAPPDATA ?? path.win32.join(home, 'AppData', 'Local'),
        'hackclub',
        'hindsight',
        'data',
      );
    case 'darwin':
      return path.posix.join(home, 'Library', 'Application Support', 'org.hackclub.hindsight');
    default:
      return path.posix.join(env.XDG_DATA_HOME || path.posix.join(home, '.local', 'share'), 'hindsight');
  }
}

export function resolvePort(settings: DaemonSettings, env: NodeJS.ProcessEnv = process.env): number {
  if (settings.port > 0) {
    return settings.port;
  }
  const fromEnv = Number(env.HINDSIGHT_PORT);
  return Number.isInteger(fromEnv) && fromEnv > 0 ? fromEnv : DEFAULT_PORT;
}

export type Connection = 'connected' | 'no-token' | 'unreachable' | 'unauthorized';

export class Daemon {
  private token: string | undefined;
  private outbox: Report[] = [];
  private sending = false;
  /** Times in a row the daemon failed (5xx) on the reports at the front of the outbox. */
  private failures = 0;
  /** The daemon doesn't know `lines` reports. */
  private linesRefused = false;
  /** The daemon doesn't know `read` reports. */
  private readsRefused = false;
  /** The daemon doesn't know `deleted_keys`. */
  private deletionsRefused = false;
  private readonly appName: string | undefined;
  connection: Connection = 'unreachable';

  /** @param app The editor's name, sent with every report. */
  constructor(
    private settings: DaemonSettings,
    private log: (line: string) => void,
    private app?: string,
  ) {
    this.appName = app;
  }

  configure(settings: DaemonSettings): void {
    this.settings = settings;
    this.token = undefined;
    this.linesRefused = false;
    this.readsRefused = false;
    this.deletionsRefused = false;
  }

  get baseUrl(): string {
    return `http://127.0.0.1:${resolvePort(this.settings)}`;
  }

  get tokenPath(): string {
    return path.join(this.settings.dataDir || defaultDataDir(), 'local-token');
  }

  private async readToken(): Promise<string | undefined> {
    if (this.token === undefined) {
      try {
        this.token = (await fs.readFile(this.tokenPath, 'utf8')).trim() || undefined;
      } catch {
        this.token = undefined;
      }
    }
    return this.token;
  }

  private async request(method: 'GET' | 'POST', route: string, body?: unknown): Promise<Response | undefined> {
    const token = await this.readToken();
    if (!token) {
      this.connection = 'no-token';
      return undefined;
    }
    let res: Response;
    try {
      res = await fetch(this.baseUrl + route, {
        method,
        headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: AbortSignal.timeout(5_000),
      });
    } catch {
      this.connection = 'unreachable';
      return undefined;
    }
    if (res.status === 401) {
      // The daemon made a new token (a fresh data dir): read it again next time.
      this.token = undefined;
      this.connection = 'unauthorized';
      return undefined;
    }
    this.connection = 'connected';
    return res;
  }

  /** Queue reports and try to send everything queued. */
  async send(reports: Report[]): Promise<void> {
    let wanted = reports.filter(
      (r) => !(this.linesRefused && r.kind === 'lines') && !(this.readsRefused && r.kind === 'read'),
    );
    if (this.deletionsRefused) {
      wanted = wanted.map(({ deleted_keys: _deleted, ...r }) => r);
    }
    this.outbox.push(...wanted.map((r) => (this.app ? { ...r, app: this.app } : r)));
    if (this.outbox.length > OUTBOX_MAX) {
      this.outbox.splice(0, this.outbox.length - OUTBOX_MAX);
    }
    if (this.sending) {
      return;
    }
    this.sending = true;
    try {
      while (this.outbox.length > 0) {
        const cutoff = Date.now() - MAX_REPORT_AGE_MS;
        this.outbox = this.outbox.filter((r) => r.ts >= cutoff);
        const batch = this.outbox.slice(0, BATCH_MAX);
        if (batch.length === 0) {
          break;
        }
        const res = await this.request('POST', '/v1/editor', batch);
        if (!res) {
          break; // Keep them for the next try.
        }
        const refusal = res.ok ? '' : await res.text();
        if (refusal.includes('unknown field `app`') && batch.some((r) => r.app !== undefined)) {
          // A daemon from before reports named the editor: send them without it.
          this.app = undefined;
          this.outbox = this.outbox.map(({ app: _app, ...r }) => r);
          continue;
        }
        if (refusal.includes('unknown field `deleted_keys`') && batch.some((r) => r.deleted_keys !== undefined)) {
          // A daemon from before deletions were counted: send the reports without them.
          this.deletionsRefused = true;
          this.outbox = this.outbox.map(({ deleted_keys: _deleted, ...r }) => r);
          continue;
        }
        if (refusal.includes('unknown variant `read`') && batch.some((r) => r.kind === 'read')) {
          // A daemon from before reads were reported: keep sending everything else.
          this.readsRefused = true;
          this.outbox = this.outbox.filter((r) => r.kind !== 'read');
          continue;
        }
        if (refusal.includes('unknown variant `lines`') && batch.some((r) => r.kind === 'lines')) {
          // A daemon from before typed lines were tracked: keep sending everything else.
          this.linesRefused = true;
          this.outbox = this.outbox.filter((r) => r.kind !== 'lines');
          this.log('the daemon is too old to tell typed lines apart; update it');
          continue;
        }
        if (res.status >= 500 && ++this.failures < MAX_FAILURES) {
          this.log(`daemon failed on ${batch.length} report(s), trying again later: ${res.status} ${refusal}`);
          break; // Its trouble, not the reports': keep them for the next try.
        }
        this.failures = 0;
        this.outbox.splice(0, batch.length);
        if (!res.ok) {
          // Refused, or failed too often: retrying wouldn't help, and would hold up
          // everything after it.
          this.log(`daemon refused ${batch.length} report(s): ${res.status} ${refusal}`);
        }
      }
    } finally {
      this.sending = false;
    }
  }

  /** Say whether the tab you're in is a preview of your site. Not queued: only now matters.
   *  A daemon from before previews were tests answers 404, which changes nothing. */
  async preview(open: boolean, window: string, workspace: string | undefined): Promise<void> {
    if (this.appName) {
      await this.request('POST', '/v1/preview', { open, window, app: this.appName, workspace });
    }
  }

  /** Today's projects, as the daemon counts them (the server's numbers when it can
   *  reach it). */
  async today(): Promise<ProjectDay[] | undefined> {
    const res = await this.request('GET', '/v1/recap/today');
    if (!res?.ok) {
      return undefined;
    }
    return parseRecap(await res.json());
  }

  get queued(): number {
    return this.outbox.length;
  }
}

interface RecapJson {
  projects?: {
    project?: string | null;
    human_seconds?: number;
    ai_assisted_seconds?: number;
    testing_seconds?: number;
    unattended_seconds?: number;
  }[];
}

/** The projects in `GET /v1/recap/today`. */
export function parseRecap(json: unknown): ProjectDay[] {
  const r = (json ?? {}) as RecapJson;
  const n = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
  return (Array.isArray(r.projects) ? r.projects : []).map((p) => ({
    name: typeof p.project === 'string' ? p.project : null,
    hand: n(p.human_seconds),
    watch: n(p.ai_assisted_seconds),
    test: n(p.testing_seconds),
    away: n(p.unattended_seconds),
  }));
}
