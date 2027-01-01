// Hindsight's plugin for Amp. `hindsight-daemon connect` writes it to Amp's plugins folder
// (`~/.config/amp/plugins/hindsight.js`) and `disconnect` removes it.
//
// Privacy: the daemon turns what is sent here into lengths, counts and keyed hashes and
// stores nothing else. This file narrows it further: a prompt's text is sent (the daemon
// needs it to count and hash it), but shell commands, file reads and tool output are never
// sent, and file contents only for the tools that write files. When a run used subagents, its
// thread is fetched from Amp with `amp threads export`, for their token counts and model ids
// only. Nothing is written to disk.

import { spawn } from "node:child_process";

export const description = "Counts the time you spend coding with Amp";

// `hindsight-daemon connect` puts the daemon's full path here.
const DAEMON = "hindsight-daemon";
const EMIT_TIMEOUT_MS = 5_000;
const EXIT_TIMEOUT_MS = 2_500;
const EXPORT_TIMEOUT_MS = 15_000;

/** Amp's tools that hand work to other agents. */
const SUBAGENT_TOOLS = new Set([
  "Task", "agents_in_code", "oracle", "librarian", "finder", "code_review",
]);

/** How Amp opens a message it sends the agent itself, such as when a subagent in the background
 * has ended. */
const FROM_AMP = /^.*This message comes from Amp, not from the user\./;

let queue = Promise.resolve();
/** Exports of threads, one at a time too, but never in the way of `queue`. */
let exporting = Promise.resolve();

/** Hand a payload to `hindsight-daemon emit`, one process at a time and in order, so a prompt
 * is recorded before the tool calls it caused. Never throws, never prints: a missing daemon
 * must not disturb Amp. */
function send(payload) {
  const body = JSON.stringify(payload);
  queue = queue.then(
    () =>
      new Promise((resolve) => {
        try {
          const child = spawn(DAEMON, ["emit", "--source", "amp"], {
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
}

/** Resolves when everything is sent, or after EXIT_TIMEOUT_MS: Amp is waiting to close. */
function flushed() {
  let timer;
  const late = new Promise((resolve) => (timer = setTimeout(resolve, EXIT_TIMEOUT_MS)));
  const all = exporting.then(() => queue);
  return Promise.race([all, late]).finally(() => clearTimeout(timer));
}

/** A thread's messages from `amp threads export`, or undefined if that didn't work. */
function exported(thread) {
  return new Promise((resolve) => {
    try {
      // Amp runs its plugins with its own executable.
      const child = spawn(process.execPath, ["threads", "export", thread], {
        stdio: ["ignore", "pipe", "ignore"],
        windowsHide: true,
        env: { ...process.env, AMP_SKIP_UPDATE_CHECK: "1" },
      });
      const timer = setTimeout(() => child.kill(), EXPORT_TIMEOUT_MS);
      const chunks = [];
      child.stdout.on("data", (chunk) => chunks.push(chunk));
      child.on("error", () => {
        clearTimeout(timer);
        resolve();
      });
      child.on("close", () => {
        clearTimeout(timer);
        try {
          resolve(JSON.parse(Buffer.concat(chunks).toString("utf8")).messages);
        } catch {
          resolve();
        }
      });
    } catch {
      resolve();
    }
  });
}

const noUsage = () => ({ input: 0, output: 0, cache_read: 0, cache_write: 0, reply_chars: 0 });

/** Add what one reply of a model used. */
function addUsage(total, used) {
  total.input += used?.inputTokens ?? 0;
  total.output += used?.outputTokens ?? 0;
  total.cache_read += used?.cacheReadInputTokens ?? 0;
  total.cache_write += used?.cacheCreationInputTokens ?? 0;
  if (used?.model) total.model = used.model;
}

/** The parts of a tool's input the daemon reads: the file, and the lines that changed. */
function fileInput(tool, input) {
  // The daemon reads `apply_patch` from `command`, as Codex names it.
  if (tool === "apply_patch") return { command: input?.patchText };
  if (typeof input?.path !== "string") return undefined;
  if (tool === "create_file" || tool === "write_file") {
    return { path: input.path, content: input.content };
  }
  if (tool !== "edit_file") return undefined;
  return {
    path: input.path,
    edits: [{ old_string: input.old_str, new_string: input.new_str }],
  };
}

export default function hindsight(amp) {
  // Not `process.cwd()`, which can be the folder this file is in.
  const root = amp.system.workspaceRoot;
  const cwd = root ? amp.helpers.filePathFromURI(root) : undefined;
  /** Threads with a run in progress. One plugin process serves several. */
  const runs = new Set();
  /** When each tool call began. */
  const calls = new Map();
  /** By thread: the calls that started subagents, and the replies of theirs already counted. */
  const subagents = new Map();

  const base = (e) => ({ session_id: e.thread.id, cwd });

  /** Record what a thread's subagents used, which `agent.end` leaves out. */
  async function countSubagents(thread) {
    const { started, counted } = subagents.get(thread);
    const asked = [...started];
    const messages = await exported(thread);
    if (!Array.isArray(messages)) return; // the next run's end tries again
    const models = new Map();
    const working = new Set();
    for (const run of messages.flatMap((m) => m.subagentRuns ?? [])) {
      if (!asked.includes(run.toolUseID)) continue;
      for (const reply of run.responses ?? []) {
        if (!reply.usage || counted.has(reply.messageID)) continue;
        counted.add(reply.messageID);
        working.add(run.toolUseID);
        const { model } = reply.usage;
        if (!models.has(model)) models.set(model, noUsage());
        addUsage(models.get(model), reply.usage);
      }
    }
    // One in the background goes on after the run that started it, so each is looked at again
    // when the next run ends, until it has nothing new.
    for (const id of asked) if (!working.has(id)) started.delete(id);
    // Tokens are priced by model, and a finished run has one: each model gets its own. In a
    // session of their own, they can't end a run that began in the meantime.
    for (const usage of models.values()) {
      send({ session_id: `${thread}:subagents`, cwd, hook_event_name: "Stop", agent_usage: usage });
    }
  }

  amp.on("agent.start", (e) => {
    runs.add(e.thread.id);
    // The terminal UI and the desktop app have a thread open; `amp -x`, run by a script, never
    // does. Ship and Push to Branch send a prompt of Amp's own.
    const typed = amp.activeThread?.current && !e.changesWorkflow && !FROM_AMP.test(e.message);
    send(
      typed
        ? { ...base(e), hook_event_name: "UserPromptSubmit", prompt: e.message }
        : { ...base(e), hook_event_name: "AgentRunStart" },
    );
    return {};
  });

  amp.on("tool.call", (e) => {
    calls.set(e.toolUseID, Date.now());
    return { action: "allow" };
  });

  amp.on("tool.result", (e) => {
    const began = calls.get(e.toolUseID);
    calls.delete(e.toolUseID);
    if (e.calledByPlugin) return;
    const input = fileInput(e.tool, e.input);
    send({
      ...base(e),
      hook_event_name: e.status === "done" ? "PostToolUse" : "PostToolUseFailure",
      tool_name: e.tool,
      ...(input && { tool_input: input }),
      ...(began !== undefined && { duration_ms: Date.now() - began }),
    });
  });

  amp.on("agent.end", (e) => {
    runs.delete(e.thread.id);
    const usage = noUsage();
    const thread = e.thread.id;
    if (!subagents.has(thread)) subagents.set(thread, { started: new Set(), counted: new Set() });
    const { started } = subagents.get(thread);
    for (const m of e.messages ?? []) {
      if (m.role !== "assistant") continue;
      addUsage(usage, m.usage);
      for (const part of m.content ?? []) {
        if (part.type === "text") usage.reply_chars += part.text.length;
        if (part.type === "tool_use" && SUBAGENT_TOOLS.has(part.name)) started.add(part.id);
      }
    }
    send({
      ...base(e),
      hook_event_name: e.status === "cancelled" ? "Interrupt" : "Stop",
      agent_usage: usage,
    });
    if (started.size) exporting = exporting.then(() => countSubagents(thread)).catch(() => {});
  });

  // Amp waits for this, so the last events get out before it exits.
  amp.onDispose(async () => {
    for (const id of runs) {
      send({ session_id: id, cwd, hook_event_name: "Interrupt" });
    }
    runs.clear();
    await flushed();
  });
}
