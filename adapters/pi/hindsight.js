// Hindsight's extension for Pi. `hindsight-daemon connect` writes it to Pi's extensions folder
// (`~/.pi/agent/extensions/hindsight.js`) and `disconnect` removes it.
//
// Privacy: the daemon turns what is sent here into lengths, counts and keyed hashes and
// stores nothing else. This file narrows it further: a prompt's text is sent (the daemon
// needs it to count and hash it), but shell commands, file reads and tool output are never
// sent, and file contents only for the two tools that write files. Nothing is written to disk.

import { spawn } from "node:child_process";

// `hindsight-daemon connect` puts the daemon's full path here.
const DAEMON = "hindsight-daemon";
const EMIT_TIMEOUT_MS = 5_000;
const EXIT_TIMEOUT_MS = 2_000;

let queue = Promise.resolve();

/** Hand a payload to `hindsight-daemon emit`, one process at a time and in order, so a prompt
 * is recorded before the tool calls it caused. Never throws, never prints: a missing daemon
 * must not disturb Pi. */
function send(payload) {
  const body = JSON.stringify(payload);
  queue = queue.then(
    () =>
      new Promise((resolve) => {
        try {
          const child = spawn(DAEMON, ["emit", "--source", "pi"], {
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

/** Resolves when everything is sent, or after EXIT_TIMEOUT_MS: Pi is waiting to close. */
function flushed() {
  let timer;
  const late = new Promise((resolve) => (timer = setTimeout(resolve, EXIT_TIMEOUT_MS)));
  return Promise.race([queue, late]).finally(() => clearTimeout(timer));
}

/** The parts of a tool's input the daemon reads: the file, and the lines that changed. */
function fileInput(tool, args) {
  if (typeof args?.path !== "string") return undefined;
  if (tool === "write") return { path: args.path, content: args.content };
  if (tool !== "edit") return undefined;
  const edits = Array.isArray(args.edits) ? args.edits : [args];
  // Joined, so the daemon counts them as the one change they are.
  const join = (key) => edits.map((e) => e?.[key]).filter((t) => typeof t === "string").join("\n");
  return { path: args.path, old_string: join("oldText"), new_string: join("newText") };
}

export default function hindsight(pi) {
  /** What you sent, until the run it starts begins. Undefined when nobody typed it. */
  let typed;
  /** The run in progress. */
  let run;
  const calls = new Map();

  const base = (ctx) => ({ session_id: ctx.sessionManager.getSessionId(), cwd: ctx.cwd });

  const finish = (ctx, event) => {
    if (!run) return;
    const { usage } = run;
    run = undefined;
    calls.clear();
    send({ ...base(ctx), hook_event_name: event, agent_usage: usage });
  };

  pi.on("input", (e, ctx) => {
    // An extension's prompt isn't yours, and in print or JSON mode a script gave it.
    if (e.source === "extension" || !ctx.hasUI) return;
    if (e.streamingBehavior) {
      // Sent while the agent works: it joins the run in progress.
      send({ ...base(ctx), hook_event_name: "UserPromptSubmit", prompt: e.text });
    } else {
      typed = e.text;
    }
  });

  pi.on("before_agent_start", (e, ctx) => {
    const prompt = e.messageType === "user" ? typed : undefined;
    typed = undefined;
    run = { usage: { input: 0, output: 0, cache_read: 0, cache_write: 0, reply_chars: 0 } };
    send(
      prompt === undefined
        ? { ...base(ctx), hook_event_name: "AgentRunStart" }
        : { ...base(ctx), hook_event_name: "UserPromptSubmit", prompt },
    );
  });

  pi.on("message_end", (e) => {
    const m = e.message;
    if (!run || m?.role !== "assistant") return;
    const u = run.usage;
    // Pi counts cache reads apart from input, and reasoning inside output, as the daemon does.
    u.input += m.usage?.input ?? 0;
    u.output += m.usage?.output ?? 0;
    u.cache_read += m.usage?.cacheRead ?? 0;
    u.cache_write += m.usage?.cacheWrite ?? 0;
    if (m.usage?.output) u.model = m.model;
    for (const part of m.content ?? []) if (part.type === "text") u.reply_chars += part.text.length;
  });

  pi.on("tool_execution_start", (e) => {
    calls.set(e.toolCallId, fileInput(e.toolName, e.args));
  });

  pi.on("tool_execution_end", (e, ctx) => {
    const input = calls.get(e.toolCallId);
    calls.delete(e.toolCallId);
    send({
      ...base(ctx),
      hook_event_name: e.isError ? "PostToolUseFailure" : "PostToolUse",
      tool_name: e.toolName,
      ...(input && { tool_input: input }),
      ...(e.durationMs !== undefined && { duration_ms: Math.round(e.durationMs) }),
    });
  });

  pi.on("agent_settled", (e, ctx) => finish(ctx, e.aborted ? "Interrupt" : "Stop"));

  // Pi waits for this, so the last events get out before it exits.
  pi.on("session_shutdown", (_e, ctx) => {
    finish(ctx, "Interrupt");
    return flushed();
  });
}
