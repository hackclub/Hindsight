import assert from 'node:assert/strict';
import { test } from 'node:test';
import { load, names } from './load.mjs';

async function session() {
  const { plugin, sent, hang } = await load('kilo-code');
  const hooks = await plugin.default.server({ directory: '/p' });
  return {
    sent,
    hang,
    hooks,
    say: (text, extra = {}, sessionID = 's1') =>
      hooks['chat.message']({ sessionID }, { parts: [{ type: 'text', text, ...extra }] }),
    event: (type, properties) => hooks.event({ event: { type, properties } })
  };
}

const message = (id, output = 50) => ({
  sessionID: 's1',
  info: {
    id, role: 'assistant', sessionID: 's1', modelID: 'm1',
    tokens: { input: 800, output, reasoning: 10, cache: { read: 200, write: 0 } }
  }
});
const part = (p) => ({ part: { sessionID: 's1', messageID: 'm', ...p } });

test('a typed prompt, an edit and the end of the run', async () => {
  const { say, event, sent } = await session();
  await say('fix it');
  const tool = part({
    id: 't1', type: 'tool', tool: 'edit',
    state: { status: 'completed', input: { filePath: 'a.js', oldString: 'a', newString: 'b' }, time: { start: 5, end: 9 } }
  });
  await event('message.part.updated', tool);
  await event('message.part.updated', tool);
  await event('message.updated', message('m'));
  // The text grows as it's written, and only its last length counts.
  await event('message.part.updated', part({ id: 'x', type: 'text', text: 'do' }));
  await event('message.part.updated', part({ id: 'x', type: 'text', text: 'done' }));
  await event('session.idle', { sessionID: 's1' });
  await event('session.idle', { sessionID: 's1' });
  const out = await sent();
  assert.deepEqual(names(out), ['UserPromptSubmit', 'PostToolUse', 'Stop']);
  assert.equal(out[0].prompt, 'fix it');
  assert.deepEqual(out[1].tool_input, { path: 'a.js', old_string: 'a', new_string: 'b' });
  assert.equal(out[1].duration_ms, 4);
  assert.deepEqual(out[2].agent_usage, {
    input: 800, output: 60, cache_read: 200, cache_write: 0, reply_chars: 4, model: 'm1'
  });
});

test("a subagent's prompt and text Kilo adds aren't yours", async () => {
  const { say, event, sent } = await session();
  await event('session.created', { info: { id: 's2', parentID: 's1' } });
  await say('look around', {}, 's2');
  await say('a note from Kilo', { synthetic: true });
  assert.deepEqual(names(await sent()), ['AgentRunStart', 'AgentRunStart']);
});

test('stopping a run is an interrupt', async () => {
  const { say, event, sent } = await session();
  await say('go');
  await event('session.error', { sessionID: 's1', error: { name: 'MessageAbortedError' } });
  await event('session.idle', { sessionID: 's1' });
  assert.deepEqual(names(await sent()), ['UserPromptSubmit', 'Interrupt']);
});

test("the agent's shell is marked, and its commands aren't sent", async () => {
  const { hooks, say, event, sent } = await session();
  const env = {};
  await hooks['shell.env']({ sessionID: 's1' }, { env });
  assert.equal(env.KILO_SESSION_ID, 's1');
  const yours = {};
  await hooks['shell.env']({}, { env: yours });
  assert.deepEqual(yours, {});
  await say('run it');
  await event('message.part.updated', part({
    id: 't', type: 'tool', tool: 'bash', state: { status: 'error', input: { command: 'echo secret' }, error: 'secret' }
  }));
  const out = await sent();
  assert.deepEqual(names(out), ['UserPromptSubmit', 'PostToolUseFailure']);
  assert.ok(!JSON.stringify(out).includes('secret'));
});

test('shortening or forking a session sends no old tool calls again', async () => {
  const { say, event, sent } = await session();
  const tool = (id, time = {}, sessionID = 's1') => event('message.part.updated', part({
    id, sessionID, type: 'tool', tool: 'read', state: { status: 'completed', input: {}, time: { start: 1, end: 2, ...time } }
  }));
  await say('go');
  await tool('t1');
  await event('session.idle', { sessionID: 's1' });
  await say('more');
  await tool('t1', { compacted: 3 });
  await tool('t2');
  await tool('t1-copy', {}, 'fork');
  assert.deepEqual(names(await sent()), ['UserPromptSubmit', 'PostToolUse', 'Stop', 'UserPromptSubmit', 'PostToolUse']);
});

test('closing waits for the daemon, but not for long', async () => {
  const { hooks, hang, say } = await session();
  hang();
  await say('go');
  const start = Date.now();
  await hooks.dispose();
  assert.ok(Date.now() - start < 4000);
});
