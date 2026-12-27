// The Hindsight extension: tells the daemon when you type in a file, review a diff or spend
// a while reading a file, and which lines you typed.
//
// It also says when the tab you're in is a preview of your site (Live Preview, or a
// local page in VS Code's browser), which is Testing, but not of what.
//
// It sends nothing else: no cursor moves, no file opens, no scrolling (the daemon already
// sees that you're at the computer). A file you read counts only if an agent edited it
// since you last reviewed it; the daemon checks, and records nothing otherwise. The only
// text it sends is the lines you typed yourself, to the daemon on this computer, which
// key-hashes them to count which committed lines are yours and never stores or uploads the
// text. See README.md.

import { randomUUID } from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';

import * as vscode from 'vscode';

import { Daemon, DaemonSettings, daemonSettings } from './daemon';
import { LocalPages, PreviewWatch, isPreview } from './preview';
import { currentProject, projectDay } from './project';
import { EditBatch, ReviewTracker, Report, fnv1a, formatEffort } from './reports';
import { ProjectDay, Slices, ThemeKind, effort, ringSvg, summary } from './ring';
import { KeystrokeCounter, LineTracker, visibleLength } from './typing';

function themeKind(): ThemeKind {
  switch (vscode.window.activeColorTheme.kind) {
    case vscode.ColorThemeKind.Dark:
      return 'dark';
    case vscode.ColorThemeKind.HighContrast:
      return 'hc-dark';
    case vscode.ColorThemeKind.HighContrastLight:
      return 'hc-light';
    default:
      return 'light';
  }
}

/** Text safe inside markdown and an HTML attribute. */
function escapeMd(s: string): string {
  return s.replace(/[\\`*_[\]<>&"]/g, (c) => `&#${c.charCodeAt(0)};`);
}

/** Edits are sent this often while you type, so consecutive ones stay within the
 *  daemon's 35 second attention window. */
const FLUSH_MS = 15_000;
const TICK_MS = 2_000;
const STATUS_MS = 60_000;
/** The ring in the bubble, in pixels: the dashboard's size on the Today page. */
const RING_PX = 176;
/** Documents that are files you work on, not output panels, settings or git views. */
const SCHEMES = new Set(['file', 'untitled', 'vscode-remote']);

function settings(): DaemonSettings & { enabled: boolean; statusBar: boolean } {
  const c = vscode.workspace.getConfiguration('hindsight');
  return {
    enabled: c.get<boolean>('enabled', true),
    statusBar: c.get<boolean>('statusBar', true),
    ...daemonSettings(c),
  };
}

/** The path to report for a document: on disk locally, or the remote path. */
function filePath(uri: vscode.Uri): string | undefined {
  switch (uri.scheme) {
    case 'file':
      return uri.fsPath;
    case 'vscode-remote':
      return uri.path;
    default:
      return undefined;
  }
}

/** The path a report carries. None until you trust the folder: the daemon runs git where the
 *  file is. */
function reportedFile(uri: vscode.Uri): string | undefined {
  return vscode.workspace.isTrusted ? filePath(uri) : undefined;
}

function workspaceOf(uri: vscode.Uri): string | undefined {
  const folder = vscode.workspace.getWorkspaceFolder(uri);
  return folder ? (filePath(folder.uri) ?? folder.name) : undefined;
}

/** Feed one document change event to its line tracker. */
function trackLines(tracker: LineTracker, e: vscode.TextDocumentChangeEvent, typed: boolean): void {
  const doc = e.document;
  // VS Code applies an event's changes one after another, each against the text the one
  // before it left, so the tracker takes them in the same order.
  for (const c of e.contentChanges) {
    const pieces = c.text.split('\n');
    const k = pieces.length - 1;
    let around: [number, number] | undefined;
    // A single change that splits a line: the document now shows how much of the old line
    // went to each half.
    if (k > 0 && e.contentChanges.length === 1 && c.range.start.line + k < doc.lineCount) {
      const first = doc.lineAt(c.range.start.line).text;
      const last = doc.lineAt(c.range.start.line + k).text;
      around = [
        Math.max(0, visibleLength(first) - visibleLength(pieces[0])),
        Math.max(0, visibleLength(last) - visibleLength(pieces[k])),
      ];
    }
    tracker.apply(
      { startLine: c.range.start.line, endLine: c.range.end.line, text: c.text, rangeLength: c.rangeLength, around },
      typed,
    );
  }
}

/** The text diff on screen, keyed by what it shows. */
function activeDiff(): { key: string; modified: vscode.Uri } | undefined {
  const input = vscode.window.tabGroups.activeTabGroup.activeTab?.input;
  if (!(input instanceof vscode.TabInputTextDiff)) {
    return undefined;
  }
  const text = (uri: vscode.Uri) =>
    vscode.workspace.textDocuments.find((d) => d.uri.toString() === uri.toString())?.getText() ?? '';
  const key = `${input.modified.toString()}#${fnv1a(text(input.original))}:${fnv1a(text(input.modified))}`;
  return { key, modified: input.modified };
}

/** Whether the tab you're in is a preview of your site. */
function previewOnScreen(pages: LocalPages): boolean {
  const tab = vscode.window.tabGroups.activeTabGroup.activeTab;
  if (!tab) {
    return false;
  }
  return tab.input instanceof vscode.TabInputWebview ? isPreview(tab.input.viewType) : pages.has(tab);
}

/** The window's folder. With several, there's no telling whose site it is: the daemon takes
 *  the project you're working on. */
function onlyWorkspace(): string | undefined {
  const folders = vscode.workspace.workspaceFolders ?? [];
  return folders.length === 1 ? (filePath(folders[0].uri) ?? folders[0].name) : undefined;
}

/** The file on screen when it isn't a diff, keyed by its version, so the agent changing it
 *  makes it a new read. None where the file can't be reported: a read is nothing without it. */
function activeFile(): { key: string; uri: vscode.Uri } | undefined {
  const doc = vscode.window.activeTextEditor?.document;
  if (!doc || reportedFile(doc.uri) === undefined) {
    return undefined;
  }
  return { key: `${doc.uri.toString()}@${doc.version}`, uri: doc.uri };
}

export function activate(context: vscode.ExtensionContext): void {
  const out = vscode.window.createOutputChannel('Hindsight');
  const log = (line: string) => out.appendLine(`[${new Date().toISOString()}] ${line}`);
  let cfg = settings();
  const daemon = new Daemon(cfg, log, vscode.env.appName);
  const edits = new EditBatch();
  const counters = new Map<string, KeystrokeCounter>();
  const trackers = new Map<string, LineTracker>();
  const reviews = new ReviewTracker();
  const reads = new ReviewTracker();
  let diffOnScreen: vscode.Uri | undefined;
  let fileOnScreen: vscode.Uri | undefined;
  let lastFlush = Date.now();
  const preview = new PreviewWatch();
  const localPages = new LocalPages();
  const sawTabs = (e: vscode.TabChangeEvent) => {
    const now = Date.now();
    const unknown = (t: vscode.Tab) => t.input === undefined;
    e.opened.filter(unknown).forEach((t) => localPages.opened(t, t.label, now));
    e.changed.filter(unknown).forEach((t) => localPages.changed(t, t.label));
    e.closed.forEach((t) => localPages.gone(t, now));
  };
  const windowId = randomUUID();

  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 100);
  status.command = 'hindsight.refresh';
  status.name = 'Hindsight';

  /** A `lines` report of what you typed in `doc` since the last one, if anything. */
  const typedLines = (doc: vscode.TextDocument, at: number): Report | undefined => {
    const tracker = trackers.get(doc.uri.toString());
    if (!tracker || tracker.size === 0) {
      return undefined;
    }
    const lines = tracker.takeTyped((i) => (i < doc.lineCount ? doc.lineAt(i).text : undefined));
    return lines.length === 0
      ? undefined
      : { kind: 'lines', ts: at, file: reportedFile(doc.uri), workspace: workspaceOf(doc.uri), lines };
  };

  const flush = () => {
    lastFlush = Date.now();
    const reports = edits.drain();
    for (const doc of vscode.workspace.textDocuments) {
      const r = typedLines(doc, lastFlush);
      if (r) {
        reports.push(r);
      }
    }
    if (reports.length > 0 || daemon.queued > 0) {
      void daemon.send(reports).then(renderStatus);
    }
  };

  const report = (r: Report) => {
    void daemon.send([r]).then(renderStatus);
  };

  let projects: ProjectDay[] | undefined;
  /** The dashboard's font, embedded in the ring picture. */
  let geist: string | undefined;
  try {
    geist = fs.readFileSync(path.join(context.extensionPath, 'media', 'geist-latin-wght-normal.woff2')).toString('base64');
  } catch {
    geist = undefined; // Falls back to the system font.
  }

  /** The project of the file you're in, or of the first workspace folder. */
  const project = (): string | undefined => {
    const uri = vscode.window.activeTextEditor?.document.uri;
    const folder = uri ? vscode.workspace.getWorkspaceFolder(uri) : vscode.workspace.workspaceFolders?.[0];
    if (!vscode.workspace.isTrusted) {
      return folder?.name; // All the daemon is told (see `reportedFile`).
    }
    return currentProject(
      uri?.scheme === 'file' ? uri.fsPath : undefined,
      folder && { path: folder.uri.scheme === 'file' ? folder.uri.fsPath : undefined, name: folder.name },
    );
  };

  /** The bubble VS Code shows over the eye: this project's effort ring, nothing else. */
  const tooltip = (name: string | undefined, day: Slices | undefined): vscode.MarkdownString | string => {
    if (daemon.connection !== 'connected' || !day) {
      return daemon.connection === 'no-token'
        ? `Hindsight: no daemon token at ${daemon.tokenPath}`
        : daemon.connection === 'unauthorized'
          ? 'Hindsight: the daemon refused the token'
          : `Hindsight: nothing is answering at ${daemon.baseUrl}`;
    }
    const md = new vscode.MarkdownString();
    md.supportHtml = true;
    const svg = Buffer.from(ringSvg(day, themeKind(), RING_PX, geist)).toString('base64');
    const alt = escapeMd(`${name ?? 'This project'}: ${summary(day)}`);
    md.appendMarkdown(`<img src="data:image/svg+xml;base64,${svg}" width="${RING_PX}" height="${RING_PX}" alt="${alt}">`);
    return md;
  };

  function renderStatus(): void {
    if (!cfg.enabled || !cfg.statusBar) {
      status.hide();
      return;
    }
    const name = project();
    const day = projects && projectDay(projects, name);
    const ok = daemon.connection === 'connected';
    status.text = ok ? `$(eye) ${day ? formatEffort(effort(day)) : 'Hindsight'}` : '$(eye-closed) Hindsight';
    status.tooltip = tooltip(name, day);
    status.accessibilityInformation = {
      label: ok && day ? `Hindsight, ${name ?? 'this project'}: ${summary(day)}` : 'Hindsight: not connected',
    };
    status.show();
  }

  const refreshStatus = async () => {
    if (cfg.enabled && cfg.statusBar) {
      projects = (await daemon.today()) ?? projects;
    }
    renderStatus();
  };

  const updatePreview = () => {
    const open = cfg.enabled && vscode.window.state.focused && previewOnScreen(localPages);
    if (preview.due(open, Date.now())) {
      void daemon.preview(open, windowId, onlyWorkspace());
    }
  };

  /** Re-read which diff, file or preview is on screen and whether the window is focused. */
  const updateDiff = () => {
    const shown = cfg.enabled && vscode.window.state.focused;
    const diff = shown ? activeDiff() : undefined;
    const file = shown && !diff ? activeFile() : undefined;
    diffOnScreen = diff?.modified;
    fileOnScreen = file?.uri;
    const now = Date.now();
    reviews.show(diff?.key, now);
    reads.show(file?.key, now);
    updatePreview();
  };
  /** Whether `doc` is the diff or file on screen, and so which tracker an interaction is
   *  for. */
  const onScreen = (doc: vscode.TextDocument) => {
    const uri = doc.uri.toString();
    if (diffOnScreen?.toString() === uri) {
      return reviews;
    }
    return fileOnScreen?.toString() === uri ? reads : undefined;
  };

  context.subscriptions.push(
    out,
    status,

    vscode.workspace.onDidChangeTextDocument((e) => {
      const doc = e.document;
      if (!cfg.enabled || !SCHEMES.has(doc.uri.scheme) || e.contentChanges.length === 0) {
        return;
      }
      const key = doc.uri.toString();
      // Only the file you're looking at, while the window is focused, can be typing: the
      // agent rewriting some other open file isn't you.
      const yours = vscode.window.state.focused && vscode.window.activeTextEditor?.document === doc;
      let typed = false;
      if (yours) {
        let counter = counters.get(key);
        if (!counter) {
          counter = new KeystrokeCounter();
          counters.set(key, counter);
        }
        const undoRedo =
          e.reason === vscode.TextDocumentChangeReason.Undo || e.reason === vscode.TextDocumentChangeReason.Redo;
        const now = Date.now();
        const counts = counter.add(e.contentChanges, now, undoRedo);
        typed = counts.typed > 0;
        edits.add(key, reportedFile(doc.uri), workspaceOf(doc.uri), counts, now);
      }
      // Every change to a file you've typed in moves its lines, whoever made it.
      let tracker = trackers.get(key);
      if (!tracker && yours) {
        tracker = new LineTracker();
        trackers.set(key, tracker);
      }
      if (tracker) {
        trackLines(tracker, e, typed);
      }
      // The file on screen changed (you, or the agent rewriting it): reading it starts over.
      if (fileOnScreen?.toString() === key) {
        updateDiff();
      }
    }),

    vscode.workspace.onDidCloseTextDocument((doc) => {
      const key = doc.uri.toString();
      const r = cfg.enabled ? typedLines(doc, Date.now()) : undefined;
      if (r) {
        report(r);
      }
      counters.delete(key);
      trackers.delete(key);
    }),
    vscode.workspace.onDidSaveTextDocument(() => flush()),

    vscode.window.onDidChangeWindowState((state) => {
      if (!state.focused) {
        flush();
      }
      updateDiff();
    }),
    vscode.window.tabGroups.onDidChangeTabs((e) => {
      sawTabs(e);
      updateDiff();
    }),
    vscode.window.tabGroups.onDidChangeTabGroups(updateDiff),
    vscode.window.onDidChangeActiveTextEditor(() => {
      updateDiff();
      renderStatus();
    }),

    // Scrolling or clicking in the diff or file on screen: someone is reading it, not just
    // leaving it open.
    vscode.window.onDidChangeTextEditorVisibleRanges((e) => onScreen(e.textEditor.document)?.interact()),
    vscode.window.onDidChangeTextEditorSelection((e) => onScreen(e.textEditor.document)?.interact()),

    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration('hindsight')) {
        cfg = settings();
        daemon.configure(cfg);
        updateDiff();
        void refreshStatus();
      }
    }),

    vscode.window.onDidChangeActiveColorTheme(() => renderStatus()),
    vscode.commands.registerCommand('hindsight.showLog', () => {
      log(`daemon ${daemon.baseUrl}, token ${daemon.tokenPath}: ${daemon.connection}, ${daemon.queued} queued`);
      out.show(true);
    }),
    vscode.commands.registerCommand('hindsight.refresh', () => {
      daemon.configure(cfg);
      flush();
      void refreshStatus();
    }),
  );

  const tick = setInterval(() => {
    const now = Date.now();
    if (cfg.enabled && reviews.check(now) !== undefined && diffOnScreen) {
      report({
        kind: 'review',
        ts: now,
        file: reportedFile(diffOnScreen),
        workspace: workspaceOf(diffOnScreen),
      });
    }
    if (cfg.enabled && reads.check(now) !== undefined && fileOnScreen) {
      report({ kind: 'read', ts: now, file: reportedFile(fileOnScreen), workspace: workspaceOf(fileOnScreen) });
    }
    updatePreview();
    if (now - lastFlush >= FLUSH_MS) {
      flush();
    }
  }, TICK_MS);
  const statusTimer = setInterval(() => void refreshStatus(), STATUS_MS);
  context.subscriptions.push({
    dispose: () => {
      clearInterval(tick);
      clearInterval(statusTimer);
      flush();
    },
  });

  sawTabs({ opened: vscode.window.tabGroups.all.flatMap((g) => g.tabs), changed: [], closed: [] });
  updateDiff();
  void refreshStatus();
  log(`watching edits, diff reviews and reads; daemon ${daemon.baseUrl}`);
}

export function deactivate(): void {}
