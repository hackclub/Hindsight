import assert from 'node:assert/strict';
import { test } from 'node:test';
import { load, names } from './load.mjs';

const user = (text, metadata) => ({ role: 'user', content: [{ type: 'text', text }], metadata });
const typed = (text, mode = 'act') => user(`<user_input mode="${mode}">${text}</user_input>`);
const reply = (text) => ({
  role: 'assistant',
  content: [{ type: 'text', text }],
  metrics: { inputTokens: 1000, outputTokens: 50, cacheReadTokens: 200, cacheWriteTokens: 0 },
  modelInfo: { id: 'm1' }
});

async function session() {
  const { plugin, sent } = await load('cline');
  plugin.default.setup({}, { cwd: '/p' });
  return { sent, hooks: plugin.default.hooks };
}

test('a typed prompt and the end of its run', async () => {
  const { hooks, sent } = await session();
  // A conversation that goes on: only this run's messages count.
  const before = [typed('earlier'), reply('old')];
  const messages = [...before, typed('fix it')];
  const snapshot = { agentId: 'a', conversationId: 's1', messages };
  hooks.beforeRun({ snapshot });
  await hooks.afterRun({
    snapshot,
    result: { status: 'completed', messages: [...messages, reply('one'), reply('done')] }
  });
  const [prompt, stop] = await sent();
  assert.deepEqual(prompt, { session_id: 's1', cwd: '/p', hook_event_name: 'UserPromptSubmit', prompt: 'fix it' });
  assert.equal(stop.hook_event_name, 'Stop');
  assert.deepEqual(stop.agent_usage, {
    input: 1600, output: 100, cache_read: 400, cache_write: 0, reply_chars: 7, model: 'm1'
  });
});

test("a prompt from the command line and a subagent's aren't yours", async () => {
  const { hooks, sent } = await session();
  hooks.beforeRun({ snapshot: { agentId: 'a', messages: [typed('from a script', 'yolo')] } });
  hooks.beforeRun({ snapshot: { agentId: 'b', parentAgentId: 'a', messages: [typed('look around')] } });
  assert.deepEqual(names(await sent()), ['AgentRunStart', 'AgentRunStart']);
});

test("Cline's own user messages aren't prompts", async () => {
  const { hooks, sent } = await session();
  const snapshot = { agentId: 'a', messages: [] };
  const added = (message) => hooks.onEvent({ type: 'message-added', snapshot, message });
  // Sent over and over in a headless run (seen in 3.0.77).
  added(user('[SYSTEM] This run is not complete until you call one of these terminal completion tools: x.'));
  added(user('context from a hook', { displayRole: 'system' }));
  added(reply('hi'));
  assert.deepEqual(await sent(), []);
  // Typed while it works.
  added(typed('also this', 'plan'));
  assert.deepEqual(names(await sent()), ['UserPromptSubmit']);
});

test('edits, failures and commands', async () => {
  const { hooks, sent } = await session();
  const after = (name, input, result) =>
    hooks.afterTool({ snapshot: { agentId: 'a' }, tool: { name }, input, result, durationMs: 2.4 });
  after('editor', { path: 'a.js', new_text: 'new' }, { output: { success: true } });
  after('editor', { path: 'a.js', old_text: 'a', new_text: 'b' }, { output: [{ success: false }] });
  after('run_commands', { commands: ['echo secret'] }, { output: [{ result: 'secret', success: true }] });
  const [write, edit, run] = await sent();
  assert.equal(write.tool_name, 'write');
  assert.deepEqual(write.tool_input, { path: 'a.js', content: 'new' });
  assert.equal(edit.hook_event_name, 'PostToolUseFailure');
  assert.deepEqual(edit.tool_input, { path: 'a.js', old_string: 'a', new_string: 'b' });
  assert.equal(run.hook_event_name, 'PostToolUse');
  assert.ok(!JSON.stringify(run).includes('secret'));
});

test('stopping a run is an interrupt', async () => {
  const { hooks, sent } = await session();
  const snapshot = { agentId: 'a', messages: [typed('go')] };
  hooks.beforeRun({ snapshot });
  await hooks.afterRun({ snapshot, result: { status: 'aborted', messages: snapshot.messages } });
  assert.deepEqual(names(await sent()), ['UserPromptSubmit', 'Interrupt']);
});
