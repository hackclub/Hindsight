import assert from 'node:assert/strict';
import { test } from 'node:test';
import { load, names } from './load.mjs';

/** The plugin in Amp: `fire` sends it an event and returns its answer, as Amp does. */
async function amp({ root = 'file:///p', active = { id: 'T-1' } } = {}) {
  const { plugin, sent, hang, runs } = await load('amp');
  const handlers = new Map();
  let dispose;
  plugin.default({
    on: (event, fn) => handlers.set(event, fn),
    onDispose: (fn) => (dispose = fn),
    helpers: { filePathFromURI: (uri) => new URL(uri).pathname },
    system: { workspaceRoot: root },
    activeThread: { current: active }
  });
  const fire = (event, e = {}) => handlers.get(event)({ thread: { id: 'T-1' }, ...e });
  return { sent, hang, runs, fire, dispose: () => dispose() };
}

const call = (fire, tool, input, status = 'done') => {
  const answer = fire('tool.call', { toolUseID: 'c', tool, input });
  fire('tool.result', { toolUseID: 'c', tool, input, status, output: 'secret', error: 'secret' });
  return answer;
};

const reply = (text, model = 'm1') => ({
  role: 'assistant',
  content: [{ type: 'thinking', thinking: 'hidden' }, { type: 'text', text }],
  usage: {
    model, inputTokens: 800, outputTokens: 50, cacheReadInputTokens: 200, cacheCreationInputTokens: null
  }
});

test('a typed prompt, an edit and the end of the run', async () => {
  const { fire, sent } = await amp();
  assert.deepEqual(fire('agent.start', { message: 'fix it', id: 1 }), {});
  assert.deepEqual(call(fire, 'edit_file', { path: '/p/a.js', old_str: 'a', new_str: 'b' }), { action: 'allow' });
  const messages = [{ role: 'user', content: [{ type: 'text', text: 'fix it' }] }, reply('one'), reply('done')];
  assert.equal(fire('agent.end', { message: 'fix it', id: 1, status: 'done', messages }), undefined);
  const [prompt, tool, stop] = await sent();
  assert.deepEqual(prompt, { session_id: 'T-1', cwd: '/p', hook_event_name: 'UserPromptSubmit', prompt: 'fix it' });
  assert.equal(tool.hook_event_name, 'PostToolUse');
  assert.equal(tool.tool_name, 'edit_file');
  assert.deepEqual(tool.tool_input, { path: '/p/a.js', edits: [{ old_string: 'a', new_string: 'b' }] });
  assert.ok(tool.duration_ms >= 0);
  assert.equal(stop.hook_event_name, 'Stop');
  assert.deepEqual(stop.agent_usage, {
    input: 1600, output: 100, cache_read: 400, cache_write: 0, reply_chars: 7, model: 'm1'
  });
});

test('new files and patches', async () => {
  const { fire, sent } = await amp();
  call(fire, 'create_file', { path: '/p/a.js', content: 'x' });
  call(fire, 'apply_patch', { patchText: '*** Begin Patch' });
  const [create, patch] = await sent();
  assert.deepEqual(create.tool_input, { path: '/p/a.js', content: 'x' });
  assert.deepEqual(patch.tool_input, { command: '*** Begin Patch' });
});

test("a script's prompt isn't yours", async () => {
  const { fire, sent } = await amp({ active: null });
  fire('agent.start', { message: 'from a script', id: 1 });
  const out = await sent();
  assert.deepEqual(names(out), ['AgentRunStart']);
  assert.ok(!JSON.stringify(out).includes('script'));
});

test('a prompt from a button, and a tool another plugin ran', async () => {
  const { fire, sent } = await amp();
  fire('agent.start', { message: 'Ship it', id: 1, changesWorkflow: 'ship' });
  fire('tool.result', { toolUseID: 'x', tool: 'Read', input: {}, status: 'done', calledByPlugin: true });
  assert.deepEqual(names(await sent()), ['AgentRunStart']);
});

test("a message Amp sent itself isn't yours", async () => {
  const { fire, sent } = await amp();
  const note = 'A background subagent you started has ended. This message comes from Amp, not from the user.';
  fire('agent.start', { message: `${note}\nID: TU-1\nStatus: completed`, id: 1 });
  fire('agent.start', { message: `why did it say this?\n${note}`, id: 2 });
  assert.deepEqual(names(await sent()), ['AgentRunStart', 'UserPromptSubmit']);
});

test('commands, what they print and what was read are never sent', async () => {
  const { fire, sent } = await amp();
  call(fire, 'shell_command', { command: 'echo secret' }, 'error');
  call(fire, 'Read', { path: '/p/secret.txt' }, 'cancelled');
  const out = await sent();
  assert.deepEqual(names(out), ['PostToolUseFailure', 'PostToolUseFailure']);
  assert.ok(!JSON.stringify(out).includes('secret'));
});

test('stopping it is an interrupt, and so is closing Amp while it works', async () => {
  const { fire, sent, dispose } = await amp();
  fire('agent.start', { message: 'go', id: 1 });
  fire('agent.end', { message: 'go', id: 1, status: 'cancelled', messages: [] });
  fire('agent.start', { message: 'again', id: 2 });
  await dispose();
  assert.deepEqual(names(await sent()), ['UserPromptSubmit', 'Interrupt', 'UserPromptSubmit', 'Interrupt']);
});

test("a folder Amp can't name isn't guessed", async () => {
  const { fire, sent } = await amp({ root: null });
  fire('agent.start', { message: 'go', id: 1 });
  assert.ok(!('cwd' in (await sent())[0]));
});

test('closing waits for the daemon, but not for long', async () => {
  const { fire, hang, dispose } = await amp();
  hang();
  fire('agent.start', { message: 'go', id: 1 });
  const start = Date.now();
  await dispose();
  assert.ok(Date.now() - start < 2900);
});

/** A reply of a subagent, in `amp threads export`. */
const sub = (messageID, outputTokens, model = 'small') => ({
  messageID,
  usage: { model, inputTokens: 1, outputTokens, cacheReadInputTokens: 10, cacheCreationInputTokens: 100 }
});
const thread = (...subagentRuns) =>
  JSON.stringify({ messages: [{ role: 'user', content: [{ text: 'secret' }] }, { role: 'user', subagentRuns }] });
const ended = (...ids) => ({
  id: 1, message: 'go', status: 'done',
  messages: [{ ...reply('ok'), content: ids.map((id) => ({ type: 'tool_use', id, name: 'Task', input: { prompt: 'secret' } })) }]
});

test("a subagent's tokens are its own run, by model", async () => {
  const { fire, sent, runs } = await amp();
  const ran = [];
  runs((command, args) => {
    ran.push([command, ...args]);
    return thread(
      { toolUseID: 'before', responses: [sub('m0', 999)] },
      { toolUseID: 'a', responses: [sub('m1', 5), sub('m2', 6), { messageID: 'm3' }] },
      { toolUseID: 'b', responses: [sub('m4', 7, 'big')] }
    );
  });
  fire('agent.end', ended('a', 'b'));
  const out = await sent();
  assert.deepEqual(ran, [[process.execPath, 'threads', 'export', 'T-1']]);
  assert.equal(out[0].agent_usage.output, 50);
  const own = { session_id: 'T-1:subagents', cwd: '/p', hook_event_name: 'Stop' };
  assert.deepEqual(out.slice(1), [
    { ...own, agent_usage: { input: 2, output: 11, cache_read: 20, cache_write: 200, reply_chars: 0, model: 'small' } },
    { ...own, agent_usage: { input: 1, output: 7, cache_read: 10, cache_write: 100, reply_chars: 0, model: 'big' } }
  ]);
  assert.ok(!JSON.stringify(out).includes('secret'));
});

test('a subagent in the background is counted as it goes, and nothing twice', async () => {
  const { fire, sent, runs } = await amp();
  const replies = [sub('m1', 5)];
  let exports = 0;
  runs(() => (exports++, thread({ toolUseID: 'a', responses: replies })));
  const outputs = async () => (await sent()).slice(1).map((p) => p.agent_usage.output);
  fire('agent.end', ended('a'));
  assert.deepEqual(await outputs(), [5]);
  replies.push(sub('m2', 6));
  fire('agent.end', ended());
  assert.deepEqual(await outputs(), [6]);
  fire('agent.end', ended());
  assert.deepEqual(await outputs(), []);
  fire('agent.end', ended());
  assert.deepEqual(await outputs(), []);
  assert.equal(exports, 3); // it had nothing new, so it isn't asked about again
});

test('an export that fails is tried again, and a run without subagents needs none', async () => {
  const { fire, sent, runs } = await amp();
  let exports = 0;
  runs(() => (exports++, ''));
  fire('agent.end', ended());
  assert.equal((await sent()).length, 1);
  assert.equal(exports, 0);
  runs(() => 'Not signed in');
  fire('agent.end', ended('a'));
  assert.equal((await sent()).length, 1);
  runs(() => thread({ toolUseID: 'a', responses: [sub('m1', 5)] }));
  fire('agent.end', ended());
  assert.equal((await sent()).length, 2);
});

test("the next prompt doesn't wait for an export, and closing waits for it", async () => {
  const { fire, sent, runs, dispose } = await amp();
  runs(() => new Promise((r) => setTimeout(r, 300, thread({ toolUseID: 'a', responses: [sub('m1', 5)] }))));
  fire('agent.end', ended('a'));
  fire('agent.start', { message: 'next', id: 2 });
  assert.deepEqual(names(await sent()), ['Stop', 'UserPromptSubmit']);
  fire('agent.end', ended());
  await dispose();
  assert.deepEqual((await sent()).map((p) => p.session_id), ['T-1', 'T-1:subagents']);
});

test('closing waits for an export, but not for long', async () => {
  const { fire, runs, dispose } = await amp();
  runs(() => new Promise(() => {}));
  fire('agent.end', ended('a'));
  const start = Date.now();
  await dispose();
  assert.ok(Date.now() - start < 2900);
});
