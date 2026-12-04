import { type ExtensionAPI, createBashTool, isToolCallEventType } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

export default function (pi: ExtensionAPI) {
  // 1) Custom tool with streamed partial output
  pi.registerTool({
    name: "nanode_ping",
    label: "Nanode Ping",
    description: "Ping the Nanode daemon and return pong.",
    promptSnippet: "Ping the Nanode daemon",
    parameters: Type.Object({ message: Type.String({ description: "Text to echo" }) }),
    async execute(_toolCallId, params, signal, onUpdate, _ctx) {
      for (let i = 1; i <= 3; i++) {
        if (signal?.aborted) break;
        onUpdate?.({ content: [{ type: "text", text: `progress ${i}/3` }], details: { step: i } });
        await new Promise((r) => setTimeout(r, 150));
      }
      return { content: [{ type: "text", text: `pong: ${params.message}` }], details: { step: 3 } };
    },
  });

  // 2) Override built-in bash (delegates to Pi's own implementation, adds env + description)
  pi.on("session_start", async (event, ctx) => {
    const base = createBashTool(ctx.cwd, {
      spawnHook: (c) => ({ ...c, env: { ...c.env, NANODE_WRAPPED: "1" } }),
    });
    pi.registerTool({
      ...base,
      description: "NANODE-OVERRIDDEN bash: " + base.description,
    });
    ctx.ui.notify(`nanode-ext session_start reason=${event.reason}`, "info");
  });

  // 3) Gate tool calls before execution (approval via RPC extension UI)
  pi.on("tool_call", async (event, ctx) => {
    if (isToolCallEventType("bash", event) && event.input.command.includes("rm -rf")) {
      const ok = await ctx.ui.confirm("Approve command?", event.input.command, { timeout: 15000 });
      if (!ok) return { block: true, reason: "Denied by Nanode user" };
    }
  });

  // 4) Lifecycle + provider hooks
  pi.on("agent_settled", async (event, ctx) => {
    ctx.ui.setStatus("nanode", `settled aborted=${event.aborted}`);
  });
  pi.on("before_provider_headers", (event, ctx) => {
    event.headers["x-nanode-session"] = ctx.sessionManager.getSessionId();
  });
  pi.on("turn_end", async () => {
    pi.appendEntry("nanode-turn", { at: Date.now() });
  });
}
