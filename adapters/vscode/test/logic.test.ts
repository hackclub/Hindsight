import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import * as http from 'node:http';
import type { AddressInfo } from 'node:net';
import * as os from 'node:os';
import * as path from 'node:path';
import { TestContext, test } from 'node:test';

import { Daemon, daemonSettings, defaultDataDir, resolvePort } from '../src/daemon';
import { LocalPages, PreviewWatch, REPEAT_MS, isPreview } from '../src/preview';
import { EditBatch, REVIEW_DWELL_MS, Report, ReviewTracker, formatEffort } from '../src/reports';
import { KeystrokeCounter, LineTracker, REPEAT_ALLOWED, isDeletion, isKeystroke } from '../src/typing';

const ins = (text: string, rangeLength = 0) => [{ text, rangeLength }];

test('keystrokes: a letter, an auto-closed pair, Enter with indentation, backspace', () => {
  assert.ok(isKeystroke(ins('a')));
  assert.ok(isKeystroke(ins('()')));
  assert.ok(isKeystroke(ins('\n        ')));
  assert.ok(isKeystroke(ins('', 1)));
  assert.ok(isKeystroke([{ text: 'x', rangeLength: 0 }, { text: 'x', rangeLength: 0 }]), 'multi-cursor');
  assert.ok(!isKeystroke(ins('fn main() {}')), 'paste or completion');
  assert.ok(!isKeystroke([]));
});

test('typing counts keystrokes, everything else counts characters', () => {
  const c = new KeystrokeCounter();
  assert.deepEqual(c.add(ins('h'), 0), { typed: 1, other: 0, deleted: 0 });
  assert.deepEqual(c.add(ins('i'), 100), { typed: 1, other: 0, deleted: 0 });
  assert.deepEqual(c.add(ins('hello world', 3), 200), { typed: 0, other: 14, deleted: 0 });
  assert.deepEqual(c.add(ins('', 1), 300, true), { typed: 0, other: 1, deleted: 0 }, 'undo is not typing');
  // Five cursors, one keystroke.
  const five = Array.from({ length: 5 }, () => ({ text: 'a', rangeLength: 0 }));
  assert.deepEqual(c.add(five, 400), { typed: 1, other: 0, deleted: 0 });
});

test('backspace, delete and deleting a word are deletions; typing over a selection is not', () => {
  const c = new KeystrokeCounter();
  assert.deepEqual(c.add(ins('', 1), 0), { typed: 1, other: 0, deleted: 1 });
  assert.deepEqual(c.add(ins('', 6), 1_000), { typed: 1, other: 0, deleted: 1 }, 'a word');
  assert.equal(c.add([{ text: '', rangeLength: 1 }, { text: '', rangeLength: 1 }], 2_000).deleted, 1, 'two cursors');
  assert.deepEqual(c.add(ins('a', 4), 3_000), { typed: 1, other: 0, deleted: 0 });
  assert.ok(!isDeletion(ins('')), 'removes nothing');
});

test('a held key only counts a few times', () => {
  const c = new KeystrokeCounter();
  let typed = 0;
  for (let i = 0; i < 50; i++) {
    typed += c.add(ins('j'), i * 33).typed;
  }
  assert.equal(typed, REPEAT_ALLOWED);
  // The same key pressed again after a pause, and a different key, count.
  assert.equal(c.add(ins('j'), 5_000).typed, 1);
  assert.equal(c.add(ins('k'), 5_020).typed, 1);
  // Holding backspace is the same.
  let deleted = 0;
  for (let i = 0; i < 20; i++) {
    deleted += c.add(ins('', 1), 10_000 + i * 33).deleted;
  }
  assert.equal(deleted, REPEAT_ALLOWED);
});

test('a batch reports each file once, and only where something was typed', () => {
  const b = new EditBatch();
  b.add('a', '/p/a.rs', '/p', { typed: 1, other: 0, deleted: 1 }, 1_000);
  b.add('a', '/p/a.rs', '/p', { typed: 2, other: 40, deleted: 0 }, 2_000);
  b.add('b', '/p/b.rs', '/p', { typed: 0, other: 900, deleted: 0 }, 2_500);
  b.add('c', '/p/c.rs', '/p', { typed: 0, other: 0, deleted: 0 }, 2_600);
  assert.deepEqual(b.drain(), [
    { kind: 'edit', ts: 2_000, file: '/p/a.rs', workspace: '/p', typed_chars: 3, other_chars: 40, deleted_keys: 1 },
  ]);
  assert.deepEqual(b.drain(), []);
});

test('a diff counts as reviewed once, after a while on screen and some scrolling', () => {
  const r = new ReviewTracker();
  r.show('d1', 0);
  assert.equal(r.check(REVIEW_DWELL_MS + 1), undefined, 'left open, never scrolled');
  r.interact();
  assert.equal(r.check(REVIEW_DWELL_MS - 1), undefined, 'not long enough');
  assert.equal(r.check(REVIEW_DWELL_MS), 'd1');
  assert.equal(r.check(REVIEW_DWELL_MS * 2), undefined, 'only once');

  // Looking away restarts the clock; the same diff reopened doesn't count again.
  r.show('d2', 0);
  r.interact();
  r.show(undefined, 5_000);
  r.show('d2', 6_000);
  r.interact();
  assert.equal(r.check(6_000 + REVIEW_DWELL_MS - 1), undefined);
  assert.equal(r.check(6_000 + REVIEW_DWELL_MS), 'd2');
  r.show('d1', 100_000);
  r.interact();
  assert.equal(r.check(200_000), undefined);
});

test('finds the daemon where the directories crate puts it', () => {
  assert.equal(
    defaultDataDir('win32', { LOCALAPPDATA: 'C:\\Users\\me\\AppData\\Local' }, 'C:\\Users\\me'),
    'C:\\Users\\me\\AppData\\Local\\hackclub\\hindsight\\data',
  );
  assert.equal(
    defaultDataDir('darwin', {}, '/Users/me'),
    '/Users/me/Library/Application Support/org.hackclub.hindsight',
  );
  assert.equal(defaultDataDir('linux', {}, '/home/me'), '/home/me/.local/share/hindsight');
  assert.equal(defaultDataDir('linux', { XDG_DATA_HOME: '/x' }, '/home/me'), '/x/hindsight');
  assert.equal(defaultDataDir('linux', { HINDSIGHT_DATA_DIR: '/d' }, '/home/me'), '/d');
  assert.equal(resolvePort({ dataDir: '', port: 0 }, {}), 5292);
  assert.equal(resolvePort({ dataDir: '', port: 0 }, { HINDSIGHT_PORT: '6000' }), 6000);
  assert.equal(resolvePort({ dataDir: '', port: 7000 }, { HINDSIGHT_PORT: '6000' }), 7000);
});

test('effort reads like the app', () => {
  assert.equal(formatEffort(59), '0m');
  assert.equal(formatEffort(12 * 60), '12m');
  assert.equal(formatEffort(3_900), '1h 05m');
});

import { parseRecap } from '../src/daemon';
import { currentProject, projectDay, repoName } from '../src/project';
import { arcs, ringSvg, summary } from '../src/ring';

const projects = parseRecap({
  human_seconds: 3_600,
  projects: [
    { project: 'hindsight', human_seconds: 3_000, ai_assisted_seconds: 1_200, unattended_seconds: 600 },
    { project: 'blog', human_seconds: 600 },
  ],
});

test('the ring splits the day like the dashboard, with a gap between slices', () => {
  const day = projectDay(projects, 'hindsight');
  const a = arcs(day);
  assert.deepEqual(a.map((x) => x.key), ['hand', 'watch', 'away']);
  const c = 2 * Math.PI * 50;
  assert.ok(Math.abs(a[1].offset - (3_000 / 4_800) * c) < 1e-9);
  assert.ok(Math.abs(a[0].dash - ((3_000 / 4_800) * c - 1.6)) < 1e-9);
  assert.deepEqual(arcs({ hand: 0, watch: 0, test: 0, away: 0 }), [], 'an empty day is just the track');
  assert.equal(arcs({ hand: 10, watch: 0, test: 0, away: 0 })[0].dash, c, 'one slice, no gap');
});

test('the ring picture carries its font and the theme colours', () => {
  const day = projectDay(projects, 'hindsight');
  const svg = ringSvg(day, 'dark', 176, 'AAAA');
  assert.ok(svg.startsWith('<svg xmlns="http://www.w3.org/2000/svg" width="176" height="176"'));
  assert.ok(svg.includes('base64,AAAA') && svg.includes('#cccccc') && svg.includes('#4f7bff'));
  assert.ok(svg.includes('>1h 10m<') && svg.includes('>effort<'));
  assert.ok(!ringSvg(day, 'light', 176).includes('@font-face'), 'no font, the system font');
  assert.equal(summary(day), '1h 10m effort: 50m hands-on, 20m watching, 10m unattended');
});

test('testing is part of the effort, in its own colour', () => {
  const day = { hand: 3_000, watch: 1_200, test: 600, away: 0 };
  assert.deepEqual(arcs(day).map((x) => x.key), ['hand', 'watch', 'test']);
  assert.ok(ringSvg(day, 'dark', 176).includes('#8ca7e9'));
  assert.equal(summary(day), '1h 20m effort: 50m hands-on, 20m watching, 10m testing, 0m unattended');
});

test('a project with nothing today is an empty ring', () => {
  assert.deepEqual(projectDay(projects, 'blog'), { hand: 600, watch: 0, test: 0, away: 0 });
  assert.deepEqual(projectDay(projects, 'new-thing'), { hand: 0, watch: 0, test: 0, away: 0 });
  assert.deepEqual(projectDay(projects, undefined), { hand: 0, watch: 0, test: 0, away: 0 });
});

test('the current project is named like the daemon names it', () => {
  const root = path.resolve('/work/hindsight');
  const exists = (p: string) => p === path.join(root, '.git');
  assert.equal(repoName(path.join(root, 'crates', 'core', 'src'), exists), 'hindsight');
  assert.equal(repoName(path.resolve('/elsewhere/x'), exists), undefined);
  const file = path.join(root, 'src', 'a.rs');
  assert.equal(currentProject(file, { path: path.resolve('/work'), name: 'work' }, exists), 'hindsight');
  assert.equal(currentProject(path.resolve('/notes/a.md'), { path: path.resolve('/notes'), name: 'notes' }, exists), 'notes');
  assert.equal(currentProject(undefined, { name: 'remote-folder' }, exists), 'remote-folder');
  assert.equal(currentProject(undefined, undefined, exists), undefined);
});

/** A temp folder for one test, deleted after it. */
function tempDir(t: TestContext): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'hindsight-vscode-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

/** Make `wt` a linked worktree of the repository whose git folder is `common`, laid out the
 *  way `git worktree add` does it. */
function linkWorktree(common: string, wt: string, name: string, relative = false): void {
  const admin = path.join(common, 'worktrees', name);
  fs.mkdirSync(admin, { recursive: true });
  fs.writeFileSync(path.join(admin, 'commondir'), '../..\n');
  fs.mkdirSync(path.join(wt, 'src'), { recursive: true });
  const target = (relative ? path.relative(wt, admin) : admin).replace(/\\/g, '/');
  fs.writeFileSync(path.join(wt, '.git'), `gitdir: ${target}\n`);
}

test('a worktree is its main repo, whatever it is called', (t) => {
  const dir = tempDir(t);
  const main = path.join(dir, 'proj');
  fs.mkdirSync(path.join(main, '.git'), { recursive: true });
  const beside = path.join(dir, 'zealous-otter-1f3a');
  linkWorktree(path.join(main, '.git'), beside, 'zealous-otter-1f3a');
  const inside = path.join(main, '.claude', 'worktrees', 'bold-fox');
  linkWorktree(path.join(main, '.git'), inside, 'bold-fox', true);
  for (const d of [main, beside, path.join(beside, 'src'), inside, path.join(inside, 'src')]) {
    assert.equal(repoName(d), 'proj', d);
  }
  assert.equal(currentProject(path.join(beside, 'src', 'a.rs'), { path: beside, name: 'zealous-otter-1f3a' }), 'proj');
});

test('a worktree of a bare repo is named after it', (t) => {
  const dir = tempDir(t);
  linkWorktree(path.join(dir, 'proj.git'), path.join(dir, 'feature-x'), 'feature-x');
  assert.equal(repoName(path.join(dir, 'feature-x')), 'proj');
  linkWorktree(path.join(dir, 'shared'), path.join(dir, 'other'), 'other');
  assert.equal(repoName(path.join(dir, 'other')), 'shared');
});

test('a submodule, and a worktree whose repo is gone, keep their own name', (t) => {
  const dir = tempDir(t);
  const sub = path.join(dir, 'super', 'libs', 'engine');
  fs.mkdirSync(path.join(dir, 'super', '.git', 'modules', 'engine'), { recursive: true });
  fs.mkdirSync(sub, { recursive: true });
  fs.writeFileSync(path.join(sub, '.git'), 'gitdir: ../../.git/modules/engine\n');
  assert.equal(repoName(sub), 'engine');
  const lost = path.join(dir, 'lost');
  fs.mkdirSync(lost);
  fs.writeFileSync(path.join(lost, '.git'), 'gitdir: ../deleted/.git/worktrees/lost\n');
  assert.equal(repoName(lost), 'lost');
  fs.writeFileSync(path.join(lost, '.git'), 'not a pointer');
  assert.equal(repoName(lost), 'lost');
});

test("a folder's settings can't choose the daemon", () => {
  const config = (values: Record<string, object>) => ({
    inspect: <T>(key: string) => values[key] as { globalValue?: T } | undefined,
  });
  const theirs = { workspaceValue: 'x', workspaceFolderValue: 'x' };
  assert.deepEqual(daemonSettings(config({ dataDir: theirs, port: theirs })), { dataDir: '', port: 0 });
  assert.deepEqual(
    daemonSettings(config({ dataDir: { ...theirs, globalValue: ' /mine ' }, port: { ...theirs, globalValue: 6000 } })),
    { dataDir: '/mine', port: 6000 },
  );
  assert.deepEqual(daemonSettings(config({})), { dataDir: '', port: 0 });
  const { properties } = require('../../package.json').contributes.configuration;
  assert.equal(properties['hindsight.dataDir'].scope, 'application');
  assert.equal(properties['hindsight.port'].scope, 'application');
});

/** A stand-in daemon answering `status()` to every request, and what it was sent. */
async function fakeDaemon(t: TestContext, status: () => number) {
  const batches: Report[][] = [];
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      batches.push(JSON.parse(body));
      res.writeHead(status()).end('{}');
    });
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  const dataDir = tempDir(t);
  fs.writeFileSync(path.join(dataDir, 'local-token'), 'secret');
  const port = (server.address() as AddressInfo).port;
  return { daemon: new Daemon({ dataDir, port }, () => {}), batches };
}

const edit = (typed: number): Report => ({ kind: 'edit', ts: Date.now(), typed_chars: typed });
const typedIn = (batch: Report[]) => batch.map((r) => r.typed_chars);

test('reports the daemon failed to store are sent again; refused ones are not', async (t) => {
  let status = 500;
  const { daemon, batches } = await fakeDaemon(t, () => status);
  await daemon.send([edit(1)]);
  assert.equal(batches.length, 1, 'not again at once');
  assert.equal(daemon.queued, 1);
  status = 200;
  await daemon.send([edit(2)]);
  assert.deepEqual(typedIn(batches[1]), [1, 2]);
  assert.equal(daemon.queued, 0);
  status = 400;
  await daemon.send([edit(3)]);
  assert.equal(daemon.queued, 0);
});

test('reports the daemon keeps failing on are dropped in the end', async (t) => {
  let status = 500;
  const { daemon, batches } = await fakeDaemon(t, () => status);
  await daemon.send([edit(1)]);
  while (daemon.queued > 0) {
    assert.ok(batches.length < 100, 'never gave up');
    await daemon.send([]);
  }
  assert.equal(batches.length, 20);
  // The next ones get as many tries.
  await daemon.send([edit(2)]);
  assert.equal(daemon.queued, 1);
  status = 200;
  await daemon.send([]);
  assert.equal(daemon.queued, 0);
});

// ---- typed lines: the same cases as `LineTracker` in the daemon's typing.rs ---------------

const typeInto = (t: LineTracker, line: number, text: string) => {
  for (const ch of text) {
    t.apply({ startLine: line, endLine: line, text: ch, rangeLength: 0 }, true);
  }
};
const insert = (line: number, text: string) => ({ startLine: line, endLine: line, text, rangeLength: 0, around: [0, 0] as const });

test('typed lines are reported once until they change', () => {
  const t = new LineTracker();
  typeInto(t, 0, 'let total = price * count;');
  assert.deepEqual(t.takeTyped(() => 'let total = price * count;'), ['let total = price * count;']);
  assert.deepEqual(t.takeTyped(() => 'let total = price * count;'), []);
  typeInto(t, 0, 'amount');
  assert.deepEqual(t.takeTyped(() => 'let total = price * amount;'), ['let total = price * amount;']);
});

test('pasted, suggested and agent-written lines are not yours', () => {
  let t = new LineTracker();
  t.apply(insert(0, 'fn pasted_function() {\n    do_the_thing();\n}\n'), false);
  const doc = ['fn pasted_function() {', '    do_the_thing();', '}', ''];
  assert.deepEqual(t.takeTyped((i) => doc[i]), []);

  t = new LineTracker();
  typeInto(t, 0, 'let mine = compute(a, b);');
  t.apply({ startLine: 0, endLine: 0, text: 'let theirs = compute_all(a, b, c);', rangeLength: 25 }, false);
  assert.deepEqual(t.takeTyped(() => 'let theirs = compute_all(a, b, c);'), []);

  t = new LineTracker();
  typeInto(t, 0, 'let x');
  t.apply(insert(0, ' = suggested_by_the_editor(42);'), false);
  assert.deepEqual(t.takeTyped(() => 'let x = suggested_by_the_editor(42);'), []);

  // Typed most of it, completed a short name: yours.
  t = new LineTracker();
  typeInto(t, 0, 'let value = ');
  t.apply(insert(0, 'compute'), false);
  typeInto(t, 0, '(left, right);');
  assert.deepEqual(t.takeTyped(() => 'let value = compute(left, right);'), ['let value = compute(left, right);']);
});

test('typed lines move with lines added and removed above them', () => {
  const t = new LineTracker();
  typeInto(t, 5, 'let typed_here = 1;');
  t.apply(insert(0, 'a\nb\nc\n'), false);
  t.apply({ startLine: 0, endLine: 2, text: '', rangeLength: 4, around: [0, 0] }, false);
  assert.deepEqual(t.takeTyped((i) => (i === 6 ? 'let typed_here = 1;' : undefined)), ['let typed_here = 1;']);
});

test('Enter at the end of a typed line starts a fresh one; Enter in the middle splits it', () => {
  let t = new LineTracker();
  typeInto(t, 0, 'let first_line = 1;');
  t.apply({ ...insert(0, '\n    '), around: [16, 0] }, true);
  t.apply(insert(1, 'let pasted_line = 2;'), false);
  let doc = ['let first_line = 1;', '    let pasted_line = 2;'];
  assert.deepEqual(t.takeTyped((i) => doc[i]), ['let first_line = 1;']);

  t = new LineTracker();
  typeInto(t, 0, 'let a_value = 1; let b_value = 2;');
  t.apply({ ...insert(0, '\n'), around: [13, 13] }, true);
  doc = ['let a_value = 1;', 'let b_value = 2;'];
  assert.deepEqual(t.takeTyped((i) => doc[i]), doc);
});

test('previews are Simple Browser and Live Preview, and no other webview', () => {
  assert.ok(isPreview('mainThreadWebview-simpleBrowser.view'));
  assert.ok(isPreview('mainThreadWebview-browserPreview'));
  assert.ok(isPreview('browserPreview'), 'an editor that adds no prefix');
  for (const other of ['markdown.preview', 'claudeVSCodePanel', 'mainThreadWebview-releaseNotes', '']) {
    assert.ok(!isPreview(other), other);
  }
});

test('the daemon hears of a preview when it opens, now and then, and when it closes', () => {
  const w = new PreviewWatch();
  assert.ok(!w.due(false, 0), 'nothing to say yet');
  assert.ok(w.due(true, 1_000));
  assert.ok(!w.due(true, 2_000));
  assert.ok(w.due(true, 1_000 + REPEAT_MS));
  assert.ok(w.due(false, 40_000));
  assert.ok(!w.due(false, 200_000));
});

test('a tab of the built-in browser is known by the address it shows first', () => {
  const pages = new LocalPages();
  const [shop, docs, settings] = [{}, {}, {}];
  pages.opened(shop, 'localhost:5173', 0);
  pages.changed(shop, 'My shop');
  assert.ok(pages.has(shop));
  pages.opened(docs, 'developer.mozilla.org', 0);
  pages.changed(docs, 'Array - MDN');
  assert.ok(!pages.has(docs));
  for (const label of ['Settings', 'Welcome', 'Extension: Git', 'Search: localhost:5173']) {
    pages.opened(settings, label, 0);
    assert.ok(!pages.has(settings), label);
  }
  pages.changed(shop, 'example.com');
  assert.ok(!pages.has(shop), 'the same tab, another site');
  for (const label of ['127.0.0.1:8080', '[::1]:3000', 'shop.localhost:3000', 'localhost']) {
    const tab = {};
    pages.opened(tab, label, 0);
    assert.ok(pages.has(tab), label);
  }
});

test('a page moved to another group is the same page', () => {
  const pages = new LocalPages();
  const [before, after, later] = [{}, {}, {}];
  pages.opened(before, 'localhost:5173', 0);
  pages.changed(before, 'My shop');
  pages.gone(before, 10_000);
  pages.opened(after, 'My shop', 10_005);
  assert.ok(pages.has(after) && !pages.has(before));
  // Or the new one opens first.
  pages.opened(later, 'My shop', 20_000);
  pages.gone(after, 20_005);
  assert.ok(pages.has(later));
  pages.gone(later, 30_000);
  pages.opened(before, 'My shop', 40_000);
  assert.ok(!pages.has(before), 'much later, anything may be called that');
});
