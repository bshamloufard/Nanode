// Subagents and new threads (docs/contracts/harness-pi.md, Subagents and
// Starting a thread). The daemon runs the subagent, and asks the control
// plane for the thread.

import { unlinkSync } from "node:fs";

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

import { text } from "./answers";
import { CHILD, NOT_FOR_CHILD } from "./child";
import { writeForkCopy } from "./fork";
import { request } from "./socket";

// The longest job a subagent or a new thread takes, in bytes (UTF-8).
const MAX_PROMPT = 32 * 1024;

// Why a job text is refused; undefined when it is taken.
function invalidPrompt(prompt: string, what: string): string | undefined {
  if (prompt.trim() === "") {
    return `prompt is empty: say what the ${what} is to do`;
  }
  const bytes = Buffer.byteLength(prompt, "utf8");
  if (bytes > MAX_PROMPT) {
    return (
      `prompt is ${bytes} bytes, more than the ${MAX_PROMPT / 1024} KiB a ${what} takes: shorten it, and ` +
      "point to files instead of pasting them"
    );
  }
  return undefined;
}

export function registerAgentTools(pi: ExtensionAPI) {
  pi.registerTool({
    name: "run_subagent",
    label: "Run subagent",
    description:
      "Run a subagent: a separate agent started in this machine for one focused job. It works in your " +
      "checkout and returns only its final message, so its reading and searching stay out of your context. " +
      "Use it for focused jobs that would clutter your context: searching a codebase, reviewing a diff, " +
      "verifying a fix. Several run_subagent calls in one message run in parallel (at most 4 at once, 16 " +
      "per turn). A fresh subagent knows only your prompt: say what to do, where to look, and what to report " +
      "back. It cannot ask the user anything, start subagents, threads or background tasks, or open pull " +
      "requests. Subagents share your checkout: give parallel ones work that does not overlap, and let at " +
      'most one edit files at a time. context "fork" starts it from a copy of this conversation, so it ' +
      "knows what you know: a fork re-reads your whole context, so use it only for substantial work that " +
      "needs that context; for anything self-contained a fresh subagent is cheaper. Its result is its final " +
      "message only: check important claims yourself. A subagent is stopped after 30 minutes.",
    promptSnippet: "Delegate a focused job to a subagent and get its final message",
    parameters: Type.Object({
      title: Type.String({ description: "A short name for the job, for the user" }),
      prompt: Type.String({
        description: "The job: what to do, where, and what to put in the final message",
      }),
      context: Type.Optional(
        Type.Union([Type.Literal("fresh"), Type.Literal("fork")], {
          description: 'fresh (default): knows only the prompt; fork: starts from a copy of this conversation',
        }),
      ),
    }),
    async execute(toolCallId, params, signal, _onUpdate, ctx) {
      if (CHILD) {
        throw new Error(NOT_FOR_CHILD);
      }
      const invalid = invalidPrompt(params.prompt, "subagent");
      if (invalid !== undefined) {
        throw new Error(invalid);
      }
      const context = params.context ?? "fresh";
      const sessionFile = context === "fork" ? await writeForkCopy(ctx, toolCallId) : undefined;
      try {
        const result = await request(
          "agent.run",
          {
            item_id: toolCallId,
            title: params.title,
            prompt: params.prompt,
            context,
            ...(sessionFile === undefined ? {} : { session_file: sessionFile }),
          },
          { signal },
        );
        return {
          ...text(String(result.text ?? "")),
          details: { usage: result.usage ?? null },
          ...(result.failed === true ? { isError: true } : {}),
        };
      } finally {
        if (sessionFile !== undefined) {
          try {
            unlinkSync(sessionFile);
          } catch {
            // The daemon removed it already.
          }
        }
      }
    },
  });

  pi.registerTool({
    name: "start_thread",
    label: "Start thread",
    description:
      "Start a new, independent thread: a separate agent on a separate machine, whose results go to the " +
      "user, not to you. Use it only for work that is unrelated to your current job and that the user should " +
      "get separately. It starts from the repository's branch (base_branch if given, else this thread's base " +
      "branch), not from your uncommitted or unpushed files: if it must build on your work, push your branch " +
      "first and pass it as base_branch. You hear nothing back from it.",
    promptSnippet: "Start a separate thread for unrelated work the user gets separately",
    parameters: Type.Object({
      title: Type.String({ description: "The new thread's title, for the user" }),
      prompt: Type.String({ description: "Its first message: everything it needs to know and do" }),
      base_branch: Type.Optional(
        Type.String({ description: "The branch it starts from; default: this thread's base branch" }),
      ),
    }),
    async execute(toolCallId, params, signal) {
      if (CHILD) {
        throw new Error(NOT_FOR_CHILD);
      }
      const invalid = invalidPrompt(params.prompt, "thread");
      if (invalid !== undefined) {
        throw new Error(invalid);
      }
      const base = params.base_branch?.trim() ?? "";
      // Held, so that an abort returns at once (Pi's abort waits for every
      // tool); the daemon's request to the control plane goes on.
      const result = await request(
        "thread.start",
        {
          title: params.title,
          prompt: params.prompt,
          ...(base === "" ? {} : { base_branch: base }),
          item_id: toolCallId,
        },
        { signal },
      );
      const from = base === "" ? "this thread's base branch" : `branch ${base}`;
      return text(
        `Started thread ${String(result.thread_id)} ("${params.title.trim()}"). It is a separate agent on a ` +
          `separate machine. It starts from ${from} of the repository, not from your uncommitted or unpushed ` +
          "files. It reports to the user; you will hear nothing back from it.",
      );
    },
  });
}
