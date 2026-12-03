// Nanode's extension for Pi (docs/contracts/harness-pi.md, Extension and
// skill). A thin layer over the daemon's local socket: it declares the tools
// and forwards; the logic lives in the daemon.

import { readFileSync } from "node:fs";
import { createConnection } from "node:net";
import { join } from "node:path";

import { type ExtensionAPI, isToolCallEventType } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

// The title the daemon recognises as one of Nanode's approvals.
const APPROVAL_TITLE = "nanode-approval";

// The daemon writes `nanode.json` into Pi's agent directory; Pi's
// environment names that directory and nothing of Nanode's.
function socketPath(): string {
  const dir = process.env.PI_CODING_AGENT_DIR ?? "";
  const config = JSON.parse(readFileSync(join(dir, "nanode.json"), "utf8")) as { socket?: unknown };
  if (typeof config.socket !== "string" || config.socket === "") {
    throw new Error("nanode.json names no socket");
  }
  return config.socket;
}

type Reply = { ok: true; result: Record<string, unknown> } | { ok: false; error: { code: string; message: string } };

// One request, one JSON line back.
function call(method: string, params: Record<string, unknown>): Promise<Record<string, unknown>> {
  return new Promise((resolve, reject) => {
    let socket;
    try {
      socket = createConnection(socketPath());
    } catch (e) {
      reject(e instanceof Error ? e : new Error(String(e)));
      return;
    }
    let buffer = "";
    socket.setEncoding("utf8");
    socket.on("connect", () => socket.write(JSON.stringify({ method, params }) + "\n"));
    socket.on("data", (chunk: string) => {
      buffer += chunk;
    });
    socket.on("error", (e: Error) => reject(new Error(`the Nanode daemon cannot be reached: ${e.message}`)));
    socket.on("close", () => {
      const line = buffer.split("\n", 1)[0] ?? "";
      let reply: Reply;
      try {
        reply = JSON.parse(line) as Reply;
      } catch {
        reject(new Error("the Nanode daemon gave no answer"));
        return;
      }
      if (reply.ok) {
        resolve(reply.result ?? {});
      } else {
        reject(new Error(`${reply.error.code}: ${reply.error.message}`));
      }
    });
  });
}

function text(value: string) {
  return { content: [{ type: "text" as const, text: value }], details: undefined };
}

export default function (pi: ExtensionAPI) {
  pi.registerTool({
    name: "open_pull_request",
    label: "Open pull request",
    description:
      "Open a pull request for work you have already pushed with git to a branch of its own. " +
      "Returns the pull request's URL.",
    promptSnippet: "Open a pull request for a pushed branch",
    parameters: Type.Object({
      title: Type.String({ description: "The pull request's title" }),
      body: Type.String({ description: "Its description, in Markdown" }),
      head: Type.Optional(Type.String({ description: "The branch with the work; default: the current branch" })),
      base: Type.Optional(Type.String({ description: "The branch to merge into; default: the thread's base branch" })),
      draft: Type.Optional(Type.Boolean({ description: "Open it as a draft" })),
    }),
    async execute(_toolCallId, params) {
      const result = await call("pr.open", { ...params });
      return text(`Opened pull request #${String(result.number)}: ${String(result.url)}`);
    },
  });

  pi.registerTool({
    name: "request_approval",
    label: "Request approval",
    description:
      "Ask the user to approve something and wait for the decision. Before pushing to the repository's " +
      "default branch, use kind push_default_branch with details {repo, ref, old_sha, new_sha}: repo as " +
      "owner/name, ref as refs/heads/<branch>, old_sha the commit that branch is at on the remote now " +
      "(git ls-remote origin refs/heads/<branch>; forty zeros if the branch does not exist), new_sha the " +
      "commit you push. An approval lets exactly one push through. Tags cannot be pushed at all.",
    promptSnippet: "Ask the user to approve an action and wait",
    parameters: Type.Object({
      kind: Type.Union([
        Type.Literal("push_default_branch"),
        Type.Literal("deploy"),
        Type.Literal("spend"),
        Type.Literal("other"),
      ]),
      summary: Type.String({ description: "One line for the user" }),
      details: Type.Optional(Type.Record(Type.String(), Type.Unknown())),
    }),
    async execute(toolCallId, params, signal, _onUpdate, ctx) {
      const message = JSON.stringify({
        kind: params.kind,
        summary: params.summary,
        details: params.details ?? {},
        item_id: toolCallId,
      });
      // No timeout: the user may answer late.
      const approved = await ctx.ui.confirm(APPROVAL_TITLE, message, { signal });
      return text(approved ? "Approved." : "Not approved. Do not go ahead with it.");
    },
  });

  pi.registerTool({
    name: "record_setup_step",
    label: "Record setup step",
    description:
      "Record a command that set up this environment (an install, a toolchain, a build of dependencies), " +
      "so that it is run again when the sandbox is rebuilt from its capsule. Record it after it worked. " +
      "Do not record commands that change the repository's files.",
    promptSnippet: "Record a setup command for the environment recipe",
    parameters: Type.Object({
      command: Type.String({ description: "The shell command, exactly as you ran it" }),
    }),
    async execute(_toolCallId, params) {
      await call("record_setup_step", { command: params.command });
      return text(`Recorded: ${params.command}`);
    },
  });

  // Tells the agent early that a push to the default branch needs an
  // approval with these exact details and that tags cannot be pushed; the
  // daemon's answer says which, and how. The git proxy enforces both either
  // way.
  pi.on("tool_call", async (event) => {
    if (!isToolCallEventType("bash", event)) {
      return undefined;
    }
    let answer: Record<string, unknown>;
    try {
      answer = await call("bash.check", { command: event.input.command });
    } catch {
      return undefined;
    }
    if (answer.block === true) {
      return {
        block: true,
        reason: String(
          answer.reason ??
            "approval_required: this push needs a push_default_branch approval with details " +
              "{repo, ref, old_sha, new_sha}, used once",
        ),
      };
    }
    return undefined;
  });
}
