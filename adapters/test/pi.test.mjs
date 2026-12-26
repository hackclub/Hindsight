import assert from 'node:assert/strict';
import { test } from 'node:test';
import { load, names } from './load.mjs';

/** The extension in a session: `fire` sends it an event, as Pi 1.11 does. */
async function session({ hasUI = true } = {}) {
  const { plugin, sent, hang } = await load('pi');
  const handlers = new Map();
  plugin.default({ on: (event, fn) => handlers.set(event, fn) });
  const ctx = { cwd: '/p', hasUI, sessionManager: { getSessionId: () => 's1' } };
  return { sent, hang, fire: (event, e = {}) => handlers.get(event)(e, ctx) };
}

const reply = (text, output = 50) => ({
  message: {
    role: 'assistant',
    model: 'm1',
    content: [{ type: 'thinking', text: 'hidden' }, { type: 'text', text }],
    usage: { input: 800, output, cacheRead: 200, cacheWrite: 0 }
  }
});

test('a typed prompt, an edit and the end of the run', async () => {
  const { fire, sent } = await session();
  fire('input', { source: 'interactive', text: 'fix it' });
  fire('before_agent_start', { messageType: 'user' });
  fire('tool_execution_start', {
    toolCallId: 'c1',
    toolName: 'edit',
    args: { path: 'a.js', edits: [{ oldText: 'a', newText: 'b' }, { oldText: 'c', newText: 'd' }] }
  });
  fire('tool_execution_end', { toolCallId: 'c1', toolName: 'edit', isError: false, durationMs: 3.6 });
  fire('message_end', reply('one'));
  fire('message_end', reply('done'));
  fire('agent_settled', { aborted: false });
  const [prompt, tool, stop] = await sent();
  assert.deepEqual(prompt, { session_id: 's1', cwd: '/p', hook_event_name: 'UserPromptSubmit', prompt: 'fix it' });
  assert.equal(tool.hook_event_name, 'PostToolUse');
  assert.deepEqual(tool.tool_input, { path: 'a.js', old_string: 'a\nc', new_string: 'b\nd' });
  assert.equal(tool.duration_ms, 4);
  assert.equal(stop.hook_event_name, 'Stop');
  assert.deepEqual(stop.agent_usage, {
    input: 1600, output: 100, cache_read: 400, cache_write: 0, reply_chars: 7, model: 'm1'
  });
});

test("a script's prompt and an extension's aren't yours", async () => {
  const print = await session({ hasUI: false });
  print.fire('input', { source: 'interactive', text: 'from a script' });
  print.fire('before_agent_start', { messageType: 'user' });
  assert.deepEqual(names(await print.sent()), ['AgentRunStart']);

  const ui = await session();
  ui.fire('input', { source: 'extension', text: 'from an extension' });
  ui.fire('before_agent_start', { messageType: 'user' });
  assert.deepEqual(names(await ui.sent()), ['AgentRunStart']);
});

test('a prompt sent while it works joins the run; stopping it is an interrupt', async () => {
  const { fire, sent } = await session();
  fire('input', { source: 'interactive', text: 'go' });
  fire('before_agent_start', { messageType: 'user' });
  fire('input', { source: 'interactive', text: 'also this', streamingBehavior: 'steer' });
  fire('agent_settled', { aborted: true });
  assert.deepEqual(names(await sent()), ['UserPromptSubmit', 'UserPromptSubmit', 'Interrupt']);
});

test('commands, what they print and what was read are never sent', async () => {
  const { fire, sent } = await session();
  fire('tool_execution_start', { toolCallId: 'c', toolName: 'bash', args: { command: 'echo secret' } });
  fire('tool_execution_end', { toolCallId: 'c', toolName: 'bash', isError: true, result: 'secret' });
  const out = await sent();
  assert.deepEqual(names(out), ['PostToolUseFailure']);
  assert.ok(!JSON.stringify(out).includes('secret'));
});

test('closing waits for the daemon, but not for long', async () => {
  const { fire, hang } = await session();
  hang();
  fire('before_agent_start', { messageType: 'user' });
  const start = Date.now();
  await fire('session_shutdown');
  assert.ok(Date.now() - start < 4000);
});
