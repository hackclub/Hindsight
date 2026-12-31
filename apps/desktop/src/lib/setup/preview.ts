// The browser preview (`vite dev`, no daemon) acts `connect` out. `?apps=` picks what's there:
// `all`, `none`, `stuck` (some need a hand), or by default a few, one of which needs a retry.

import type { ToolSetup } from '#lib/api.ts';
import { tools } from './tools';

const FEW = ['Claude Code', 'Codex', 'Copilot', 'Cursor agent', 'Cursor', 'VS Code', 'OpenCode', 'JetBrains IDEs'];
const EDITORS = ['VS Code', 'Cursor', 'Antigravity', 'Devin', 'Windsurf', 'VSCodium'];

let run = 0;

export async function previewConnect(on: (t: ToolSetup) => void): Promise<void> {
  const apps = new URLSearchParams(location.search).get('apps');
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const parts = tools.flatMap((t) => t.parts);
  const here = apps === 'none' ? [] : apps === 'all' ? parts : apps === 'stuck' ? [...FEW, 'Zed'] : FEW;
  run += 1;

  function answer(tool: string): ToolSetup {
    if (!here.includes(tool)) return { tool, state: 'missing', detail: null };
    if (apps === 'stuck' && (tool === 'Codex' || tool === 'Zed')) return { tool, state: 'needs_you', detail: 'trust Hindsight’s hooks in Codex (Settings > Hooks, or /hooks)' };
    if (apps === 'stuck' && tool === 'OpenCode') return { tool, state: 'skipped', detail: '~/.config/opencode/plugins/hindsight holds another plugin; left it alone' };
    if (tool === 'Cursor' && run === 1) return { tool, state: 'failed', detail: 'cursor.cmd exited with 1' };
    return { tool, state: 'connected', detail: null };
  }

  await wait(300);
  const slow = EDITORS.filter((e) => here.includes(e));
  slow.forEach((tool) => on({ tool, state: 'connecting', detail: null }));
  parts.filter((p) => !slow.includes(p)).forEach((p) => on(answer(p)));
  for (const tool of slow) {
    await wait(900);
    on(answer(tool));
  }
}
