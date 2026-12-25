// A fork's start (docs/contracts/harness-pi.md, Subagents): a copy of this
// session up to the call that starts it.

import { randomUUID } from "node:crypto";
import { open, readFile } from "node:fs/promises";
import { join } from "node:path";

import type { ExtensionContext } from "@earendil-works/pi-coding-agent";

import { agentsDir } from "./socket";

// Writes a copy of this session holding every entry before the assistant
// message that makes this tool call (so no call is left without its result), under a new header, in
// the subagents' directory. Pi has written that message by now: it is the
// session file's last entry, so it is looked for from the end, and only a
// line that holds the call's id is parsed. The entries before it are copied
// as they are, byte for byte, from the one copy of the file read (without
// blocking Pi's event loop on the disk).
export async function writeForkCopy(ctx: ExtensionContext, toolCallId: string): Promise<string> {
  const file = ctx.sessionManager.getSessionFile();
  if (file === undefined || file === "") {
    throw new Error("this session has no file to fork from");
  }
  const data = await readFile(file);
  const NL = 0x0a;
  const firstNl = data.indexOf(NL);
  if (firstNl < 0) {
    throw new Error("the session file does not start with its header");
  }
  const header = JSON.parse(data.toString("utf8", 0, firstNl)) as Record<string, unknown>;
  if (header.type !== "session") {
    throw new Error("the session file does not start with its header");
  }
  const needle = Buffer.from(JSON.stringify(toolCallId), "utf8");
  const calls = (line: string): boolean => {
    try {
      const entry = JSON.parse(line) as {
        type?: unknown;
        message?: { role?: unknown; content?: unknown };
      };
      const content = entry.message?.content;
      return (
        entry.type === "message" &&
        entry.message?.role === "assistant" &&
        Array.isArray(content) &&
        content.some((c: { type?: unknown; id?: unknown }) => c.type === "toolCall" && c.id === toolCallId)
      );
    } catch {
      return false;
    }
  };
  const bodyStart = firstNl + 1;
  let end = data.length;
  let at = -1;
  while (end > bodyStart) {
    let lineEnd = end;
    while (lineEnd > bodyStart && data[lineEnd - 1] === NL) {
      lineEnd--;
    }
    if (lineEnd <= bodyStart) {
      break;
    }
    // The header's newline is found at worst.
    const lineStart = data.lastIndexOf(NL, lineEnd - 1) + 1;
    const line = data.subarray(lineStart, lineEnd);
    if (line.indexOf(needle) >= 0 && calls(line.toString("utf8"))) {
      at = lineStart;
      break;
    }
    end = lineStart;
  }
  if (at < 0) {
    throw new Error("the message that makes this call is not in the session yet");
  }
  const id = randomUUID();
  const copy = join(agentsDir(), `fork_${id}.jsonl`);
  const newHeader = { ...header, id, timestamp: new Date().toISOString(), parentSession: file };
  const out = await open(copy, "wx", 0o600);
  try {
    await out.write(JSON.stringify(newHeader) + "\n");
    await out.write(data.subarray(bodyStart, at));
  } finally {
    await out.close();
  }
  return copy;
}
