// The daemon's local socket: one connection for each request, a JSON line
// out and a JSON line back (docs/contracts/harness-pi.md, Extension and
// skill).

import { readFileSync } from "node:fs";
import { createConnection } from "node:net";
import { join } from "node:path";

export type Result = Record<string, unknown>;

type Reply = { ok: true; result?: Result } | { ok: false; error: { code: string; message: string } };

// The daemon writes `nanode.json` into Pi's agent directory; Pi's
// environment names that directory and nothing of Nanode's.
function config(): { socket?: unknown; agents_dir?: unknown } {
  const dir = process.env.PI_CODING_AGENT_DIR ?? "";
  return JSON.parse(readFileSync(join(dir, "nanode.json"), "utf8"));
}

function socketPath(): string {
  const socket = config().socket;
  if (typeof socket !== "string" || socket === "") {
    throw new Error("nanode.json names no socket");
  }
  return socket;
}

// Where a fork's copy of the session goes: the only directory the daemon
// takes it from.
export function agentsDir(): string {
  const dir = config().agents_dir;
  if (typeof dir !== "string" || dir === "") {
    throw new Error("nanode.json names no directory for subagents");
  }
  return dir;
}

// Asks the daemon for `method`. The connection stays open until the answer:
// the daemon reads a closed one as an abort, so an abort by `signal` closes
// it, and rejects at once (Pi's abort waits for every tool to return).
// `onDelta` gets the text of the `{"delta"}` lines that may come before the
// answer.
export function request(
  method: string,
  params: Result,
  { signal, onDelta }: { signal?: AbortSignal; onDelta?: (text: string) => void } = {},
): Promise<Result> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      throw new Error("aborted");
    }
    const socket = createConnection(socketPath());
    let settled = false;
    const settle = (done: () => void) => {
      if (!settled) {
        settled = true;
        signal?.removeEventListener("abort", onAbort);
        done();
        socket.destroy();
      }
    };
    const fail = (message: string) => settle(() => reject(new Error(message)));
    const onAbort = () => fail("aborted");
    const onLine = (line: string) => {
      let message: Reply | { delta: string };
      try {
        message = JSON.parse(line);
      } catch {
        fail("the Nanode daemon gave no answer");
        return;
      }
      if ("delta" in message) {
        onDelta?.(message.delta);
      } else if (message.ok) {
        const result = message.result ?? {};
        settle(() => resolve(result));
      } else {
        fail(`${message.error.code}: ${message.error.message}`);
      }
    };

    signal?.addEventListener("abort", onAbort, { once: true });
    socket.setEncoding("utf8");
    socket.on("connect", () => socket.write(JSON.stringify({ method, params }) + "\n"));
    let unread = "";
    socket.on("data", (chunk: string) => {
      const lines = chunk.split("\n");
      lines[0] = unread + lines[0];
      unread = lines.pop() ?? "";
      lines.forEach(onLine);
    });
    socket.on("error", (e: Error) => fail(`the Nanode daemon cannot be reached: ${e.message}`));
    socket.on("close", () => fail("the Nanode daemon gave no answer"));
  });
}
