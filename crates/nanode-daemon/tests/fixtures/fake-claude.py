#!/usr/bin/env python3
"""A stand-in for Claude Code's `claude -p --input-format stream-json` in the
daemon's tests (tests/claude_code.rs). It speaks the stream-json lines
Claude Code 2.1.346 wrote in recorded runs, and never calls a network.

What a user message does depends on its text:
  LIMIT    on the plan (a token on the descriptor): the plan's usage limit,
           as Claude Code reports it; on a key: an ordinary answer
  NORESET  on the plan: the limit with no reset time, and from then on
           every message on the plan meets it
  REFUSED  on the plan: Anthropic refuses the token (authentication_failed);
           on a key: an ordinary answer
  APIERROR Anthropic answers 404 (a model it does not know)
  OVERAGE  on the plan: a rejected rate_limit_event, then an ordinary
           answer (the run goes on, on usage credits)
  CRASHKEY on the key: the first process on the key exits at once
  BASH     asks permission for a Bash call, then reports the answer
  MCP      calls Nanode's record_setup_step through the MCP server in
           its --mcp-config, as Claude Code does (and once without the
           server's token, which must be refused)
  else     answers "echo: <text>", streamed

After a run that ends on an API error (REFUSED, APIERROR) it exits with
status 1, stdin still open, as Claude Code 2.1.352 did against a fake API
answering 400, 401, 403 and 404.

Every start and every message is appended to `log.jsonl` beside this
script (the daemon gives `claude` its own environment, not the test's).
"""
import json
import os
import sys
import time
import urllib.error
import urllib.request
import uuid

LOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "log.jsonl")
SESSION = "fake-session"


def plan_token():
    """The plan's token, read as Claude Code reads it: from the descriptor
    CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR names."""
    fd = os.environ.get("CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR")
    if not fd:
        return None
    with os.fdopen(int(fd)) as f:
        return f.read().strip()


def mcp_config():
    """The MCP configuration, read from the path --mcp-config names (a
    descriptor of the daemon's)."""
    args = sys.argv[1:]
    if "--mcp-config" not in args:
        return None
    with open(args[args.index("--mcp-config") + 1]) as f:
        return json.load(f)


TOKEN = plan_token()
PLAN = bool(TOKEN)
MCP = mcp_config()


def logged(word):
    try:
        with open(LOG) as f:
            return word in f.read()
    except FileNotFoundError:
        return False


def mcp_post(body, auth=True):
    """Posts one JSON-RPC message to Nanode's MCP server: (status, reply)."""
    server = MCP["mcpServers"]["nanode"]
    headers = {"content-type": "application/json", "accept": "application/json, text/event-stream"}
    if auth:
        headers.update(server.get("headers", {}))
    request = urllib.request.Request(server["url"], data=json.dumps(body).encode(), headers=headers, method="POST")
    try:
        with urllib.request.urlopen(request, timeout=30) as r:
            data = r.read()
            return r.status, json.loads(data) if data else None
    except urllib.error.HTTPError as e:
        return e.code, None


def log(entry):
    with open(LOG, "a") as f:
        f.write(json.dumps(entry) + "\n")


def out(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()


def stream(text, n):
    mid = "msg_%d" % n
    ev = lambda e: out({"type": "stream_event", "event": e, "parent_tool_use_id": None, "session_id": SESSION})
    ev({"type": "message_start", "message": {"id": mid, "usage": {"input_tokens": 10, "output_tokens": 1, "cache_read_input_tokens": 2, "cache_creation_input_tokens": 1}}})
    ev({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
    ev({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}})
    ev({"type": "content_block_stop", "index": 0})
    ev({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 5}})
    ev({"type": "message_stop"})
    out({"type": "assistant", "message": {"id": mid, "role": "assistant", "content": [{"type": "text", "text": text}]}, "parent_tool_use_id": None, "session_id": SESSION})


def result(is_error=False, text="", **extra):
    out(dict({"type": "result", "subtype": "success", "is_error": is_error, "result": text, "terminal_reason": "api_error" if is_error else "completed", "session_id": SESSION}, **extra))


def api_error_exit():
    """Claude Code ends its session after a run that ended on an API error."""
    log({"exit": True, "status": 1})
    sys.exit(1)


def env_names():
    return sorted(k for k in os.environ if k.startswith(("CLAUDE", "ANTHROPIC")))


def write_transcript():
    """Claude Code keeps a new session's transcript at
    $CLAUDE_CONFIG_DIR/projects/<cwd, non-alphanumerics as ->/<id>.jsonl."""
    args = sys.argv[1:]
    if "--session-id" not in args:
        return
    session = args[args.index("--session-id") + 1]
    project = "".join(c if c.isascii() and c.isalnum() else "-" for c in os.getcwd())
    d = os.path.join(os.environ["CLAUDE_CONFIG_DIR"], "projects", project)
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, session + ".jsonl"), "a") as f:
        f.write(json.dumps({"type": "summary", "sessionId": session}) + "\n")


write_transcript()
if not PLAN and logged("CRASHKEY") and not logged('"crashed"'):
    log({"crashed": True, "start": sys.argv[1:], "plan": PLAN})
    sys.exit(1)
mcp_url = MCP and MCP["mcpServers"]["nanode"].get("url")
log({"start": sys.argv[1:], "env": env_names(), "plan": PLAN, "token": TOKEN, "base_url": os.environ.get("ANTHROPIC_BASE_URL"), "auth": os.environ.get("ANTHROPIC_AUTH_TOKEN"), "mcp_url": mcp_url})
out({"type": "system", "subtype": "init", "session_id": SESSION, "apiKeySource": "none", "tools": ["Bash"]})
n = 0
lines = iter(sys.stdin.readline, "")
for line in lines:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    t = msg.get("type")
    if t == "control_request":
        out({"type": "control_response", "response": {"subtype": "success", "request_id": msg["request_id"], "response": {}}})
        continue
    if t != "user":
        continue
    content = msg["message"]["content"]
    text = content if isinstance(content, str) else " ".join(b.get("text", "") for b in content)
    log({"user": text, "priority": msg.get("priority")})
    out({"type": "user", "message": msg["message"], "parent_tool_use_id": None, "session_id": SESSION, "uuid": msg["uuid"], "isReplay": True})
    n += 1
    if PLAN and ("LIMIT" in text or "NORESET" in text or logged("NORESET")):
        info = {"status": "rejected", "rateLimitType": "five_hour"}
        if not ("NORESET" in text or logged("NORESET")):
            info["resetsAt"] = int(time.time()) + 3600
        line = "You've hit your 5-hour limit · resets 4am (UTC)"
        out({"type": "rate_limit_event", "rate_limit_info": info, "session_id": SESSION})
        out({"type": "assistant", "message": {"id": str(uuid.uuid4()), "model": "<synthetic>", "role": "assistant", "content": [{"type": "text", "text": line}]}, "parent_tool_use_id": None, "error": "rate_limit", "is_api_error_message": True, "api_error_status": 429, "api_error": "usage_limit_reached", "api_error_params": {"rate_limit_info": info, "plan_limit_line": line}})
        result(True, line, api_error_status=429, api_error="usage_limit_reached")
        continue
    if PLAN and "REFUSED" in text:
        line = "Invalid API key · Please run /login"
        out({"type": "assistant", "message": {"id": str(uuid.uuid4()), "model": "<synthetic>", "role": "assistant", "content": [{"type": "text", "text": line}]}, "parent_tool_use_id": None, "error": "authentication_failed", "is_api_error_message": True, "api_error_status": 401})
        result(True, line, api_error_status=401)
        api_error_exit()
    if "APIERROR" in text:
        line = 'API Error: 404 {"type":"error","error":{"type":"not_found_error","message":"model: claude-nonexistent"}}'
        out({"type": "assistant", "message": {"id": str(uuid.uuid4()), "model": "<synthetic>", "role": "assistant", "content": [{"type": "text", "text": line}]}, "parent_tool_use_id": None, "error": "unknown", "is_api_error_message": True, "api_error_status": 404})
        result(True, line, api_error_status=404)
        api_error_exit()
    if "OVERAGE" in text and PLAN:
        out({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": int(time.time()) + 3600, "rateLimitType": "five_hour", "isUsingOverage": True}, "session_id": SESSION})
    if "MCP" in text:
        tid = "toolu_mcp_%d" % n
        name = "mcp__nanode__record_setup_step"
        args = {"command": "apt-get install -y jq"}
        out({"type": "assistant", "message": {"id": "msg_m%d" % n, "role": "assistant", "content": [{"type": "tool_use", "id": tid, "name": name, "input": args}]}, "parent_tool_use_id": None})
        out({"type": "control_request", "request_id": "perm-%d" % n, "request": {"subtype": "can_use_tool", "tool_name": name, "input": args, "tool_use_id": tid}})
        for reply in lines:
            reply = json.loads(reply)
            if reply.get("type") == "control_response" and reply["response"].get("request_id") == "perm-%d" % n:
                break
        call = {"jsonrpc": "2.0", "id": n, "method": "tools/call", "params": {"name": "record_setup_step", "arguments": args, "_meta": {"claudecode/toolUseId": tid}}}
        refused, _ = mcp_post(call, auth=False)
        status, answer = mcp_post(call)
        log({"mcp_refused": refused, "mcp_status": status, "mcp_answer": answer})
        text_out = answer["result"]["content"][0]["text"] if answer else "no answer"
        out({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid, "content": text_out, "is_error": bool(answer and answer["result"].get("isError"))}]}, "parent_tool_use_id": None})
    if "BASH" in text:
        tid = "toolu_bash_%d" % n
        out({"type": "assistant", "message": {"id": "msg_t%d" % n, "role": "assistant", "content": [{"type": "tool_use", "id": tid, "name": "Bash", "input": {"command": "echo hi"}}]}, "parent_tool_use_id": None})
        out({"type": "control_request", "request_id": "perm-%d" % n, "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "echo hi"}, "tool_use_id": tid}})
        answer = None
        for reply in lines:
            reply = json.loads(reply)
            if reply.get("type") == "control_response" and reply["response"].get("request_id") == "perm-%d" % n:
                answer = reply["response"]["response"]
                break
        log({"permission": answer})
        allowed = answer and answer.get("behavior") == "allow"
        out({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid, "content": "hi" if allowed else answer.get("message", "denied"), "is_error": not allowed}]}, "parent_tool_use_id": None})
    stream("echo: " + text, n)
    result()
log({"exit": True})
