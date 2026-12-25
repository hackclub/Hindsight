// Hindsight's plugin for Cline (its CLI and desktop app). `hindsight-daemon connect` writes it
// to Cline's plugins folder (`~/.cline/plugins/hindsight.js`) and `disconnect` removes it.
//
// Privacy: the daemon turns what is sent here into lengths, counts and keyed hashes and
// stores nothing else. This file narrows it further: a prompt's text is sent (the daemon
// needs it to count and hash it), but shell commands, file reads and tool output are never
// sent, and file contents only for the tool that writes files. Nothing is written to disk.

import { spawn } from "node:child_process";

// `hindsight-daemon connect` puts the daemon's full path here.
const DAEMON = "hindsight-daemon";
const EMIT_TIMEOUT_MS = 5_000;

let queue = Promise.resolve();

/** Hand a payload to `hindsight-daemon emit`, one process at a time and in order, so a prompt
 * is recorded before the tool calls it caused. Never throws, never prints: a missing daemon
 * must not disturb Cline. */
function send(payload) {
  const body = JSON.stringify(payload);
  queue = queue.then(
    () =>
      new Promise((resolve) => {
        try {
          const child = spawn(DAEMON, ["emit", "--source", "cline"], {
            stdio: ["pipe", "ignore", "ignore"],
            windowsHide: true,
          });
          const timer = setTimeout(() => child.kill(), EMIT_TIMEOUT_MS);
          const done = () => {
            clearTimeout(timer);
            resolve();
          };
          child.on("error", done);
          child.on("close", done);
          child.stdin.on("error", () => {});
          child.stdin.end(body);
        } catch {
          resolve();
        }
      }),
  );
  return queue;
}

/** Cline sets a plugin up anew in a worker of its own for each session. */
let cwd;
/** Runs in progress, by agent. */
const runs = new Map();

const base = (snapshot) => ({
  session_id: snapshot?.conversationId ?? snapshot?.agentId,
  cwd,
});

const textOf = (message) =>
  (Array.isArray(message?.content) ? message.content : [])
    .filter((p) => p?.type === "text" && typeof p.text === "string")
    .map((p) => p.text)
    .join("\n");

/** What you wrote in a user message, without the `<user_input>` Cline puts around it. Undefined
 * when you didn't: Cline writes user messages of its own (a hook's note, "This run is not
 * complete until..."), which have none, and runs a prompt given on the command line in `yolo`
 * mode, which the terminal UI never does. */
export function typedPrompt(message) {
  if (message?.role !== "user") return undefined;
  const wrapped = /<user_input mode="(\w+)">([\s\S]*)<\/user_input>/.exec(textOf(message));
  return wrapped && wrapped[1] !== "yolo" ? wrapped[2] : undefined;
}

/** The parts of an edit the daemon reads, under the names it knows. `editor` makes a file when
 * it's given no text to replace. */
export function fileCall(tool, input) {
  if (tool !== "editor" || typeof input?.path !== "string") return { tool_name: tool };
  return typeof input.old_text === "string"
    ? {
        tool_name: "edit",
        tool_input: { path: input.path, old_string: input.old_text, new_string: input.new_text },
      }
    : { tool_name: "write", tool_input: { path: input.path, content: input.new_text } };
}

/** Whether a tool call failed. A failure is also an ordinary result that says so. */
export function failed(result) {
  if (result?.isError) return true;
  const outputs = [result?.output].flat();
  return outputs.length > 0 && outputs.every((o) => o?.success === false);
}

/** What a run used and showed, from its messages: a run's own count goes on from the
 * conversation's in some hosts, and a message's doesn't. */
export function runUsage(messages, from) {
  const usage = { input: 0, output: 0, cache_read: 0, cache_write: 0, reply_chars: 0 };
  for (const m of (messages ?? []).slice(from)) {
    if (m.role !== "assistant") continue;
    const read = m.metrics?.cacheReadTokens ?? 0;
    const write = m.metrics?.cacheWriteTokens ?? 0;
    // Cline's input includes what came from the cache and went into it.
    usage.input += Math.max(0, (m.metrics?.inputTokens ?? 0) - read - write);
    usage.output += m.metrics?.outputTokens ?? 0;
    usage.cache_read += read;
    usage.cache_write += write;
    usage.reply_chars += textOf(m).length;
    if (m.modelInfo?.id) usage.model = m.modelInfo.id;
  }
  return usage;
}

const plugin = {
  name: "hindsight",
  manifest: { capabilities: ["hooks"] },
  setup(_api, ctx) {
    cwd = ctx?.cwd ?? ctx?.workspaceInfo?.rootPath;
  },
  hooks: {
    beforeRun({ snapshot }) {
      const messages = snapshot.messages ?? [];
      runs.set(snapshot.agentId, messages.length);
      // A subagent's prompt is the agent's own.
      const prompt = snapshot.parentAgentId
        ? undefined
        : typedPrompt(messages.findLast((m) => m.role === "user"));
      send(
        prompt === undefined
          ? { ...base(snapshot), hook_event_name: "AgentRunStart" }
          : { ...base(snapshot), hook_event_name: "UserPromptSubmit", prompt },
      );
    },
    onEvent(event) {
      // Sent while the agent works: it joins the run in progress. The first prompt isn't
      // announced this way.
      if (event.type !== "message-added" || event.snapshot?.parentAgentId) return;
      const prompt = typedPrompt(event.message);
      if (prompt !== undefined) {
        send({ ...base(event.snapshot), hook_event_name: "UserPromptSubmit", prompt });
      }
    },
    afterTool({ snapshot, tool, toolCall, input, result, durationMs }) {
      const bad = failed(result);
      const call = fileCall(tool?.name ?? toolCall?.toolName, input);
      send({
        ...base(snapshot),
        hook_event_name: bad ? "PostToolUseFailure" : "PostToolUse",
        ...call,
        ...(Number.isFinite(durationMs) && { duration_ms: Math.round(durationMs) }),
      });
    },
    // Cline waits for this, so the run's end gets out before it exits.
    afterRun({ snapshot, result }) {
      const from = runs.get(snapshot.agentId) ?? 0;
      runs.delete(snapshot.agentId);
      return send({
        ...base(snapshot),
        hook_event_name: result.status === "aborted" ? "Interrupt" : "Stop",
        agent_usage: runUsage(result.messages, from),
      }).then(() => undefined);
    },
  },
};

export default plugin;
