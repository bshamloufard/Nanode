// RPC driver: spawns pi --mode rpc, records stdout lines verbatim, runs a scenario.
// Usage: node driver.mjs <scenario.mjs> <out.jsonl> [-- extra pi args]
// The transcript file contains ">>> " lines for stdin commands we sent (as JSON with a "_sent" wrapper)
// only in the .annotated file; the main out file is pure stdout.
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const [scenarioPath, outFile, ...rest] = process.argv.slice(2);
const dd = rest.indexOf("--");
const piArgs = dd >= 0 ? rest.slice(dd + 1) : [];
const scenario = (await import(path.resolve(scenarioPath))).default;
const piBin = path.resolve(path.dirname(new URL(import.meta.url).pathname), "node_modules/.bin/pi");

fs.writeFileSync(outFile, "");
const annotated = outFile.replace(/\.jsonl$/, "") + ".annotated.jsonl";
fs.writeFileSync(annotated, "");
const t0 = Date.now();

const child = spawn(piBin, ["--mode", "rpc", ...piArgs], {
  cwd: process.env.PI_CWD || process.cwd(),
  stdio: ["pipe", "pipe", "pipe"],
  env: process.env,
});
child.stderr.on("data", (d) => fs.appendFileSync(outFile + ".stderr", d));

const events = [];
const waiters = [];
let buf = Buffer.alloc(0);
child.stdout.on("data", (chunk) => {
  buf = Buffer.concat([buf, chunk]);
  let i;
  while ((i = buf.indexOf(0x0a)) >= 0) {
    let line = buf.subarray(0, i).toString("utf8");
    buf = buf.subarray(i + 1);
    if (line.endsWith("\r")) line = line.slice(0, -1);
    if (!line) continue;
    fs.appendFileSync(outFile, line + "\n");
    fs.appendFileSync(annotated, JSON.stringify({ dir: "out", ms: Date.now() - t0, rec: JSON.parse(line) }) + "\n");
    const rec = JSON.parse(line);
    events.push(rec);
    for (const w of [...waiters]) if (w.pred(rec)) { waiters.splice(waiters.indexOf(w), 1); w.resolve(rec); }
  }
});
let exited = false;
const exitP = new Promise((r) => child.on("exit", (code, sig) => { exited = true; fs.appendFileSync(annotated, JSON.stringify({ dir: "exit", ms: Date.now() - t0, code, sig }) + "\n"); r({ code, sig }); }));

const api = {
  events,
  send(cmd) {
    fs.appendFileSync(annotated, JSON.stringify({ dir: "in", ms: Date.now() - t0, rec: cmd }) + "\n");
    child.stdin.write(JSON.stringify(cmd) + "\n");
  },
  waitFor(pred, timeoutMs = 20000) {
    const found = null;
    return new Promise((resolve, reject) => {
      const w = { pred, resolve };
      waiters.push(w);
      setTimeout(() => { if (waiters.includes(w)) { waiters.splice(waiters.indexOf(w), 1); reject(new Error("timeout waiting")); } }, timeoutMs);
    });
  },
  type: (t) => (r) => r.type === t,
  resp: (id) => (r) => r.type === "response" && r.id === id,
  sleep: (ms) => new Promise((r) => setTimeout(r, ms)),
  child,
  exitP,
  async control(mode, times = 1) {
    await fetch("http://127.0.0.1:8787/__mode", { method: "POST", body: JSON.stringify({ mode, times }) });
  },
};

try {
  await scenario(api);
} catch (e) {
  console.error("scenario error:", e.message);
}
if (!exited) {
  child.stdin.end();
  const r = await Promise.race([exitP, api.sleep(8000).then(() => null)]);
  if (!r) child.kill("SIGKILL");
}
console.error(`done: ${events.length} records`);
