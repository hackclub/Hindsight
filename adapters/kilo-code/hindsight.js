// Hindsight's plugin for Kilo Code (its CLI, and the editor extension that runs it).
// `hindsight-daemon connect` writes it to Kilo's plugin folder
// (`~/.config/kilo/plugin/hindsight.js`) and `disconnect` removes it.
//
// Kilo Code is a fork of OpenCode 1, whose plugins are nothing like OpenCode 2's, so it
// doesn't share `adapters/opencode`.
//
// Privacy: the daemon turns what is sent here into lengths, counts and keyed hashes and
// stores nothing else. This file narrows it further: a prompt's text is sent (the daemon
// needs it to count and hash it), but shell commands, file reads and tool output are never
// sent, and file contents only for the tools that write files. Nothing is written to disk.

import { spawn } from "node:child_process";

// `hindsight-daemon connect` puts the daemon's full path here.
const DAEMON = "hindsight-daemon";
const EMIT_TIMEOUT_MS = 5_000;
const EXIT_TIMEOUT_MS = 2_000;

let queue = Promise.resolve();

/** Hand a payload to `hindsight-daemon emit`, one process at a time and in order, so a prompt
 * is recorded before the tool calls it caused. Never throws, never prints: a missing daemon
 * must not disturb Kilo Code. */
function send(payload) {
  const body = JSON.stringify(payload);
  queue = queue.then(
    () =>
      new Promise((resolve) => {
        try {
          const child = spawn(DAEMON, ["emit", "--source", "kilo-code"], {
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

/** Resolves when everything is sent, or after EXIT_TIMEOUT_MS: Kilo is waiting to close. */
function flushed() {
  let timer;
  const late = new Promise((resolve) => (timer = setTimeout(resolve, EXIT_TIMEOUT_MS)));
  return Promise.race([queue, late]).finally(() => clearTimeout(timer));
}

/** The parts of a tool's input the daemon reads: the file, and the lines that changed. */
function fileInput(tool, input) {
  if (tool === "apply_patch" || tool === "patch") {
    // The daemon reads `apply_patch` from `command`, as Codex names it.
    return { patchText: input?.patchText, command: input?.patchText };
  }
  if (typeof input?.filePath !== "string") return undefined;
  if (tool === "write") return { path: input.filePath, content: input.content };
  if (tool !== "edit") return undefined;
  return { path: input.filePath, old_string: input.oldString, new_string: input.newString };
}

/** `kilo run "..."` runs one prompt and exits: a script gave it. */
const headless = process.argv.includes("run");

const plugin = {
  id: "hindsight",
  async server({ directory }) {
    /** Runs in progress, by session. */
    const runs = new Map();
    /** Sessions an agent started, whose prompts are its own. */
    const subagents = new Set();

    const base = (session) => ({ session_id: session, cwd: directory });

    const open = (session) => {
      let run = runs.get(session);
      if (!run) {
        // `done` holds the tool calls already sent: their last update can come more than once.
        run = { messages: new Map(), text: new Map(), done: new Set() };
        runs.set(session, run);
      }
      return run;
    };

    const finish = (session) => {
      const run = runs.get(session);
      if (!run) return;
      runs.delete(session);
      const usage = { input: 0, output: 0, cache_read: 0, cache_write: 0, reply_chars: 0 };
      for (const m of run.messages.values()) {
        usage.input += m.tokens?.input ?? 0;
        // Reasoning is billed as output.
        usage.output += (m.tokens?.output ?? 0) + (m.tokens?.reasoning ?? 0);
        usage.cache_read += m.tokens?.cache?.read ?? 0;
        usage.cache_write += m.tokens?.cache?.write ?? 0;
        if (m.modelID) usage.model = m.modelID;
      }
      for (const [message, parts] of run.text) {
        if (!run.messages.has(message)) continue;
        for (const chars of parts.values()) usage.reply_chars += chars;
      }
      send({
        ...base(session),
        hook_event_name: run.aborted ? "Interrupt" : "Stop",
        agent_usage: usage,
      });
    };

    return {
      async "chat.message"({ sessionID }, { parts }) {
        // Kilo adds parts of its own to your message (a file you mentioned, a note).
        const prompt = parts
          .filter((p) => p.type === "text" && !p.synthetic && !p.ignored)
          .map((p) => p.text)
          .join("\n");
        open(sessionID);
        send(
          headless || subagents.has(sessionID) || !prompt
            ? { ...base(sessionID), hook_event_name: "AgentRunStart" }
            : { ...base(sessionID), hook_event_name: "UserPromptSubmit", prompt },
        );
      },

      // So a commit made in the agent's shell is recorded as the agent's.
      async "shell.env"({ sessionID }, { env }) {
        if (sessionID) env.KILO_SESSION_ID ??= sessionID;
      },

      async event({ event }) {
        const p = event.properties;
        const session = p?.sessionID ?? p?.info?.id;
        switch (event.type) {
          case "session.created":
            if (p.info?.parentID) subagents.add(p.info.id);
            break;
          case "message.updated":
            if (p.info?.role === "assistant" && runs.has(session)) {
              runs.get(session).messages.set(p.info.id, p.info);
            }
            break;
          case "message.part.updated": {
            const part = p.part;
            if (part.type === "text" && runs.has(part.sessionID)) {
              const { text } = runs.get(part.sessionID);
              if (!text.has(part.messageID)) text.set(part.messageID, new Map());
              text.get(part.messageID).set(part.id, part.text.length);
            }
            const state = part.type === "tool" ? part.state : undefined;
            if (state?.status !== "completed" && state?.status !== "error") break;
            // Old calls are updated too: when Kilo shortens a long session, and when you fork
            // one, which copies them into a session with no run.
            const done = runs.get(part.sessionID)?.done;
            if (!done || state.time?.compacted || done.has(part.id)) break;
            done.add(part.id);
            const input = fileInput(part.tool, state.input);
            send({
              ...base(part.sessionID),
              hook_event_name: state.status === "error" ? "PostToolUseFailure" : "PostToolUse",
              tool_name: part.tool,
              ...(input && { tool_input: input }),
              ...(state.time?.end && { duration_ms: Math.max(0, state.time.end - state.time.start) }),
            });
            break;
          }
          case "session.error":
            if (p.error?.name === "MessageAbortedError" && runs.has(session)) {
              runs.get(session).aborted = true;
            }
            break;
          case "session.idle":
            finish(session);
            break;
        }
      },

      // Kilo waits for this, so the last events get out before it exits.
      async dispose() {
        for (const session of [...runs.keys()]) finish(session);
        await flushed();
      },
    };
  },
};

export default plugin;
