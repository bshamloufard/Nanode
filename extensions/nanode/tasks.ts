// The background task tools (docs/contracts/harness-pi.md, Background
// tasks). The daemon runs the tasks; these forward.

import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

import { text } from "./answers";
import { request } from "./socket";

export function registerTaskTools(pi: ExtensionAPI) {
  pi.registerTool({
    name: "task_start",
    label: "Start background task",
    description:
      "Start a shell command as a background task and return at once with its task_id and log file, " +
      "instead of waiting for it. Use it for anything slow or long-running: tests, builds, installs, " +
      "a dev server, a watcher. It runs in the repository with your shell's environment, but not in your " +
      "shell: a cd or export there does not reach it, and it is not interactive (no input; a command " +
      "that asks for input fails). notify true (the default) is for a command that finishes, such as " +
      "tests or a build: you are told when it ends, with its exit code and last output, and your turn " +
      "stays open until then. notify false is for something that runs until stopped, such as a server or " +
      "a watcher: it does not keep your turn open, and runs until you call task_stop (you are told if it " +
      "exits by itself). Anything the command leaves running when it exits is ended; a program that puts " +
      "itself in the background, such as `docker compose up -d` or `pg_ctl start`, belongs in bash, or run " +
      "it in the foreground as a task with notify false. " +
      "You never need to poll: you are told when a task ends. Do not sleep or loop to " +
      "wait for one; keep working, and read its log file with your normal tools when you need detail. " +
      "Optionally give timeout_secs: the task is stopped when it passes. A paused sandbox pauses its " +
      "tasks; tasks do not survive the machine being replaced, and you are told at your next turn.",
    promptSnippet: "Run a slow or long-running command in the background",
    parameters: Type.Object({
      command: Type.String({ description: "The bash command to run" }),
      title: Type.Optional(Type.String({ description: "A short name for it, for the user; default: the command" })),
      notify: Type.Optional(
        Type.Boolean({
          description:
            "true (default) for a command that finishes: you are told when it ends and your turn waits for it; " +
            "false for a server or watcher that runs until stopped",
        }),
      ),
      timeout_secs: Type.Optional(Type.Number({ description: "Stop it after this many seconds" })),
    }),
    async execute(toolCallId, params) {
      const result = await request("task.start", { ...params, item_id: toolCallId });
      return text(String(result.text ?? `Started background task ${String(result.task_id)}`));
    },
  });

  pi.registerTool({
    name: "task_output",
    label: "Background task output",
    description:
      "With a task_id: the task's state and its new output since you last read it (the end of it when " +
      "there is much; the whole output is in its log file). Without: the list of background tasks. You " +
      "never need to poll: you are told when a task ends.",
    promptSnippet: "Read a background task's new output, or list the tasks",
    parameters: Type.Object({
      task_id: Type.Optional(Type.String({ description: "The task, as task_start returned it" })),
    }),
    async execute(_toolCallId, params) {
      const result = await request("task.output", params.task_id === undefined ? {} : { task_id: params.task_id });
      return text(String(result.text ?? ""));
    },
  });

  pi.registerTool({
    name: "task_stop",
    label: "Stop background task",
    description:
      "Stop a background task and everything it started, and return how it ended and its last output.",
    promptSnippet: "Stop a background task",
    parameters: Type.Object({
      task_id: Type.String({ description: "The task, as task_start returned it" }),
    }),
    async execute(_toolCallId, params) {
      const result = await request("task.stop", { task_id: params.task_id });
      return text(String(result.text ?? ""));
    },
  });
}
