// Loads one of the single-file plugins (adapters/pi, cline, kilo-code, amp) with a daemon that only
// remembers what it was sent.

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const DAEMON = `import { EventEmitter } from "node:events";
export const sent = [];
export const state = { hangs: false, run: () => "" };
export function spawn(command, args) {
  const child = new EventEmitter();
  child.kill = () => {};
  if (command !== "hindsight-daemon") {
    child.stdout = new EventEmitter();
    Promise.resolve(state.run(command, args)).then((out) => {
      child.stdout.emit("data", Buffer.from(out));
      child.emit("close", 0);
    });
    return child;
  }
  child.stdin = new EventEmitter();
  child.stdin.end = (body) => {
    sent.push({ command, args, ...JSON.parse(body) });
    if (!state.hangs) setImmediate(() => child.emit("close", 0));
  };
  return child;
}
`;

/** The plugin's exports, `sent`: resolves to the payloads so far, and forgets them, and
 * `hang`: from now on the daemon never answers, and `runs`: what any other program it runs
 * prints, from its path and arguments. */
export async function load(name) {
  const dir = mkdtempSync(join(tmpdir(), 'hindsight-plugin-'));
  try {
    const source = readFileSync(new URL(`../${name}/hindsight.js`, import.meta.url), 'utf8');
    const swapped = source.replace('"node:child_process"', '"./daemon.mjs"');
    if (swapped === source) throw new Error(`${name} doesn't import node:child_process`);
    writeFileSync(join(dir, 'daemon.mjs'), DAEMON);
    writeFileSync(join(dir, 'hindsight.mjs'), swapped);
    const plugin = await import(pathToFileURL(join(dir, 'hindsight.mjs')).href);
    const daemon = await import(pathToFileURL(join(dir, 'daemon.mjs')).href);
    const sent = async () => {
      // One at a time, each finishing on the next turn of the event loop.
      for (let i = 0; i < 50; i++) await new Promise((r) => setImmediate(r));
      return daemon.sent.splice(0).map(({ command, args, ...payload }) => {
        if (command !== 'hindsight-daemon' || args.join(' ') !== `emit --source ${name}`) {
          throw new Error(`ran ${command} ${args.join(' ')}`);
        }
        return payload;
      });
    };
    const hang = () => { daemon.state.hangs = true; };
    const runs = (print) => { daemon.state.run = print; };
    return { plugin, sent, hang, runs };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

export const names = (payloads) => payloads.map((p) => p.hook_event_name);
