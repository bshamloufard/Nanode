// Fake Anthropic Messages API (SSE) for Pi verification. No deps.
// Usage: node fake-anthropic.mjs <port> <logfile>
// Control: POST /__mode {"mode": "...", "times": N}  (applies to next N /v1/messages requests, default 1)
//   modes: normal | slow | err401 | err429 | err500 | err529 | thinking
import http from "node:http";
import fs from "node:fs";

const port = Number(process.argv[2] || 8787);
const logFile = process.argv[3] || "requests.jsonl";
let modeQueue = []; // [{mode}]
let reqCounter = 0;

function log(obj) {
  fs.appendFileSync(logFile, JSON.stringify(obj) + "\n");
}

function sse(res, event, data) {
  res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function lastMessage(body) {
  const msgs = body.messages || [];
  return msgs[msgs.length - 1];
}
function lastIsToolResult(body) {
  const m = lastMessage(body);
  if (!m || m.role !== "user" || !Array.isArray(m.content)) return false;
  return m.content.some((b) => b.type === "tool_result");
}
function userText(body) {
  const m = lastMessage(body);
  if (!m) return "";
  if (typeof m.content === "string") return m.content;
  return m.content.filter((b) => b.type === "text").map((b) => b.text).join("\n");
}

async function streamResponse(res, body, mode) {
  const id = `msg_fake_${++reqCounter}`;
  const delay = mode === "slow" ? 700 : 5;
  res.writeHead(200, {
    "content-type": "text/event-stream",
    "cache-control": "no-cache",
    "request-id": `req_fake_${reqCounter}`,
    "anthropic-ratelimit-requests-remaining": "999",
  });
  const inputTokens = 1200 + (body.messages?.length || 0) * 50;
  sse(res, "message_start", {
    type: "message_start",
    message: {
      id, type: "message", role: "assistant", model: body.model, content: [],
      stop_reason: null, stop_sequence: null,
      usage: { input_tokens: inputTokens, cache_creation_input_tokens: 800, cache_read_input_tokens: 400, output_tokens: 1 },
    },
  });
  sse(res, "ping", { type: "ping" });
  let idx = 0;
  const text = userText(body);
  const wantsTool = !lastIsToolResult(body) && !/no tools|summar|compact/i.test(text) && !(body.system && JSON.stringify(body.system).includes("summar") && false);
  const isSummaryReq = /summar/i.test(JSON.stringify(body.system || "")) && !(body.tools && body.tools.length);

  if (body.thinking && body.thinking.type !== "disabled") {
    sse(res, "content_block_start", { type: "content_block_start", index: idx, content_block: { type: "thinking", thinking: "", signature: "" } });
    for (const part of ["Let me ", "think about ", "this."]) {
      await sleep(delay);
      sse(res, "content_block_delta", { type: "content_block_delta", index: idx, delta: { type: "thinking_delta", thinking: part } });
    }
    sse(res, "content_block_delta", { type: "content_block_delta", index: idx, delta: { type: "signature_delta", signature: "ZmFrZS1zaWduYXR1cmU=" } });
    sse(res, "content_block_stop", { type: "content_block_stop", index: idx });
    idx++;
  }

  if (wantsTool && !isSummaryReq) {
    sse(res, "content_block_start", { type: "content_block_start", index: idx, content_block: { type: "text", text: "" } });
    sse(res, "content_block_delta", { type: "content_block_delta", index: idx, delta: { type: "text_delta", text: "I'll run a command." } });
    sse(res, "content_block_stop", { type: "content_block_stop", index: idx });
    idx++;
    const toolNames = (body.tools || []).map((t) => t.name);
    let name = "bash";
    let input = { command: mode === "slow" ? "sleep 3; echo hello > out.txt; echo done" : mode === "rmrf" ? "rm -rf ./tmp-junk" : mode === "lines" ? "for i in 1 2 3; do echo line$i; sleep 0.4; done" : "echo hello > out.txt && cat out.txt" };
    if (/ping/i.test(text) && toolNames.includes("nanode_ping")) {
      name = "nanode_ping";
      input = { message: "hi" };
    }
    const toolId = `toolu_fake_${reqCounter}`;
    sse(res, "content_block_start", { type: "content_block_start", index: idx, content_block: { type: "tool_use", id: toolId, name, input: {} } });
    const json = JSON.stringify(input);
    const half = Math.floor(json.length / 2);
    for (const part of [json.slice(0, half), json.slice(half)]) {
      await sleep(delay);
      sse(res, "content_block_delta", { type: "content_block_delta", index: idx, delta: { type: "input_json_delta", partial_json: part } });
    }
    sse(res, "content_block_stop", { type: "content_block_stop", index: idx });
    sse(res, "message_delta", { type: "message_delta", delta: { stop_reason: "tool_use", stop_sequence: null }, usage: { output_tokens: 42 } });
  } else {
    sse(res, "content_block_start", { type: "content_block_start", index: idx, content_block: { type: "text", text: "" } });
    const answer = isSummaryReq
      ? ["## Goal\nFake summary ", "of the conversation."]
      : ["Done. ", "I wrote hello ", "to out.txt."];
    for (const part of answer) {
      await sleep(delay);
      sse(res, "content_block_delta", { type: "content_block_delta", index: idx, delta: { type: "text_delta", text: part } });
    }
    sse(res, "content_block_stop", { type: "content_block_stop", index: idx });
    sse(res, "message_delta", { type: "message_delta", delta: { stop_reason: "end_turn", stop_sequence: null }, usage: { output_tokens: 17 } });
  }
  sse(res, "message_stop", { type: "message_stop" });
  res.end();
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on("data", (c) => chunks.push(c));
  req.on("end", async () => {
    const raw = Buffer.concat(chunks).toString("utf8");
    if (req.url === "/__mode") {
      const { mode, times = 1 } = JSON.parse(raw || "{}");
      modeQueue = Array.from({ length: times }, () => mode);
      res.writeHead(200).end("ok");
      return;
    }
    let body = null;
    try { body = raw ? JSON.parse(raw) : null; } catch { body = raw; }
    const mode = req.url.startsWith("/v1/messages") && modeQueue.length ? modeQueue.shift() : "normal";
    log({ t: new Date().toISOString(), method: req.method, path: req.url, headers: req.headers, mode, body });
    if (!(req.method === "POST" && req.url.startsWith("/v1/messages"))) {
      res.writeHead(404, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "error", error: { type: "not_found_error", message: "not found" } }));
      return;
    }
    const errMap = { err401: [401, "authentication_error", "invalid x-api-key"], err429: [429, "rate_limit_error", "Rate limited"], err500: [500, "api_error", "Internal server error"], err529: [529, "overloaded_error", "Overloaded"] };
    if (errMap[mode]) {
      const [code, type, message] = errMap[mode];
      const h = { "content-type": "application/json", "request-id": "req_fake_err" };
      if (code === 429) h["retry-after"] = "1";
      res.writeHead(code, h);
      res.end(JSON.stringify({ type: "error", error: { type, message } }));
      return;
    }
    try { await streamResponse(res, body, mode); } catch (e) { console.error(e); res.end(); }
  });
});
server.listen(port, "127.0.0.1", () => console.error(`fake anthropic on ${port}`));
