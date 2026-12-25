// Nanode's extension for Pi (docs/contracts/harness-pi.md, Extension and
// skill). A thin layer over the daemon's local socket: it declares the tools
// and forwards; the logic lives in the daemon. Here: the tools with no file
// of their own, and what is asked of the daemon as a run goes on.

import { type ExtensionAPI, isToolCallEventType } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

import { registerAgentTools } from "./agents";
import { text } from "./answers";
import { registerBash } from "./bash";
import { CHILD, NOT_FOR_CHILD, refusedToChild } from "./child";
import { DAEMON_TOOLS, registerScreenTools } from "./screen";
import { request, type Result } from "./socket";
import { registerTaskTools } from "./tasks";

// The title the daemon recognises as one of Nanode's approvals.
const APPROVAL_TITLE = "nanode-approval";

// The notices the daemon has for the agent; none when it cannot be asked.
async function notes(method: "notes.take" | "notes.settle", params: Result): Promise<string> {
  try {
    return String((await request(method, params)).text ?? "");
  } catch {
    return "";
  }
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
      const result = await request("pr.open", { ...params });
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
      await request("record_setup_step", { command: params.command });
      return text(`Recorded: ${params.command}`);
    },
  });

  registerScreenTools(pi);
  registerBash(pi);
  registerTaskTools(pi);
  registerAgentTools(pi);

  // What the agent is to be told comes with the next answer of the run,
  // whatever the tool: a recording that reached its cap (the daemon adds
  // that to its own tools' answers, and is asked after every other tool),
  // and background tasks that ended. One request per tool result.
  pi.on("tool_result", async (event) => {
    // A subagent is told nothing: the notices are the main agent's.
    if (CHILD) {
      return undefined;
    }
    const told = await notes("notes.take", { at: "tool", record: !DAEMON_TOOLS.has(event.toolName) });
    if (told === "") {
      return undefined;
    }
    return {
      content: [...event.content, { type: "text" as const, text: told }],
      structuredContent: event.structuredContent,
    };
  });

  // A run starts with what the agent was not told yet (background tasks
  // that ended meanwhile) and the tasks still running, so that it knows of
  // them whatever it remembers.
  pi.on("before_agent_start", async () => {
    if (CHILD) {
      return undefined;
    }
    const told = await notes("notes.take", { at: "start" });
    if (told === "") {
      return undefined;
    }
    return { message: { customType: "nanode-notice", content: told, display: false } };
  });

  // A run that completed waits here while a background task it is to be
  // told of runs (the daemon decides, and ends the wait for an input, an
  // abort or a stop); what ended is given to the model as one more message.
  pi.on("agent_before_settle", async (event, ctx) => {
    // A subagent's run does not wait for the main agent's tasks.
    if (CHILD || event.outcome !== "completed") {
      return undefined;
    }
    // Pi goes on by itself with what is queued: nothing to wait for then.
    const hold = !event.continue && !ctx.hasPendingMessages() && event.context.pendingMessages.length === 0;
    // Held open until there is something to tell, or nothing to wait for.
    const told = await notes("notes.settle", { hold });
    if (told === "") {
      return undefined;
    }
    return {
      entries: [
        ...event.entries,
        { type: "custom_message" as const, customType: "nanode-notice", content: told, display: true },
      ],
      continue: true,
    };
  });

  // Tells the agent early that a push to the default branch needs an
  // approval with these exact details and that tags cannot be pushed; the
  // daemon's answer says which, and how. The git proxy enforces both either
  // way. A background task's command is checked as a shell command is.
  pi.on("tool_call", async (event) => {
    // A subagent (a fork sees every tool) is refused what is the main
    // agent's alone; the daemon refuses its requests too.
    if (CHILD && refusedToChild(event.toolName)) {
      return { block: true, reason: NOT_FOR_CHILD };
    }
    let command: unknown;
    if (isToolCallEventType("bash", event)) {
      command = event.input.command;
    } else if (event.toolName === "task_start") {
      command = event.input.command;
    }
    if (typeof command !== "string") {
      return undefined;
    }
    let answer: Result;
    try {
      answer = await request("bash.check", { command });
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
