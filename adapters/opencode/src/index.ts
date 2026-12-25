import { existsSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { makeSender } from "./emit.ts";
import type { Plugin } from "./opencode.ts";
import { EVENT_TYPES, TOOL_HOLD_MS, Tracker } from "./payload.ts";

const EXE = process.platform === "win32" ? "hindsight-daemon.exe" : "hindsight-daemon";

/** The daemon that installed this copy of the plugin (`hindsight-daemon connect` writes
 * `daemon-path` next to `package.json`). */
function installedDaemon(): string | undefined {
  try {
    const file = fileURLToPath(new URL("../daemon-path", import.meta.url));
    const path = readFileSync(file, "utf8").trim();
    return path && existsSync(path) ? path : undefined;
  } catch {
    return undefined;
  }
}

/** An app started from the dock or a launcher doesn't see the shell's PATH, so also look
 * where the installer and `cargo install` put the daemon. */
function defaultCommand(): string {
  const installed = installedDaemon();
  if (installed) return installed;
  const cargo = join(homedir(), ".cargo", "bin", EXE);
  return existsSync(cargo) ? cargo : "hindsight-daemon";
}

const plugin: Plugin = {
  id: "hindsight",
  async setup(ctx) {
    const option = ctx.options.command;
    const command =
      typeof option === "string" && option
        ? option
        : process.env.HINDSIGHT_DAEMON_BIN || defaultCommand();
    const send = makeSender(command);
    const tracker = new Tracker(ctx.location.directory);
    const sendAll = (payloads: ReturnType<Tracker["event"]>) => {
      for (const payload of payloads) send(payload);
    };

    const stop = new AbortController();
    void (async () => {
      try {
        for await (const event of ctx.event.subscribe({
          types: [...EVENT_TYPES],
          signal: stop.signal,
        })) {
          sendAll(tracker.event(event));
        }
      } catch {
        // The stream ends when the plugin unloads.
      }
    })();

    // A tool call that finished before the event stream delivered its run's start waits for
    // that start (see `Tracker.toolFinished`); this sends any whose start never comes.
    const sweep = setInterval(() => sendAll(tracker.overdue()), TOOL_HOLD_MS / 2);
    sweep.unref?.();

    const before = await ctx.tool.hook("execute.before", (e) => {
      tracker.toolStarted(e.id);
    });
    const after = await ctx.tool.hook("execute.after", (e) => {
      try {
        sendAll(
          tracker.toolFinished({
            tool: e.tool,
            sessionID: e.sessionID,
            id: e.id,
            input: e.input,
            failed: e.status !== "completed",
            result: e.result,
          }),
        );
      } catch {
        // Recording must never fail a tool call.
      }
    });

    return async () => {
      stop.abort();
      clearInterval(sweep);
      sendAll(tracker.overdue(true));
      await before.dispose();
      await after.dispose();
    };
  },
};

export default plugin;
