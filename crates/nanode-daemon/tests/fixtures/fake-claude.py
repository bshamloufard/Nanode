#!/usr/bin/env python3
"""A stand-in for Claude Code's `claude -p --input-format stream-json` in the
daemon's tests (tests/claude_code.rs). It speaks the stream-json lines
Claude Code 2.1.346 wrote in recorded runs, and never calls a network.

What a user message does depends on its text:
  LIMIT  on the plan (a token on the descriptor): the plan's usage limit,
         as Claude Code reports it; on a key: an ordinary answer
  BASH   asks permission for a Bash call, then reports the answer
  else   answers "echo: <text>", streamed

Every start and every message is appended to `log.jsonl` beside this
script (the daemon gives `claude` its own environment, not the test's).
"""
import json
import os
import sys
import time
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


TOKEN = plan_token()
PLAN = bool(TOKEN)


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
log({"start": sys.argv[1:], "env": env_names(), "plan": PLAN, "token": TOKEN, "base_url": os.environ.get("ANTHROPIC_BASE_URL"), "auth": os.environ.get("ANTHROPIC_AUTH_TOKEN")})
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
    if "LIMIT" in text and PLAN:
        info = {"status": "rejected", "resetsAt": int(time.time()) + 3600, "rateLimitType": "five_hour"}
        line = "You've hit your 5-hour limit · resets 4am (UTC)"
        out({"type": "rate_limit_event", "rate_limit_info": info, "session_id": SESSION})
        out({"type": "assistant", "message": {"id": str(uuid.uuid4()), "model": "<synthetic>", "role": "assistant", "content": [{"type": "text", "text": line}]}, "parent_tool_use_id": None, "error": "rate_limit", "is_api_error_message": True, "api_error_status": 429, "api_error": "usage_limit_reached", "api_error_params": {"rate_limit_info": info, "plan_limit_line": line}})
        result(True, line, api_error_status=429, api_error="usage_limit_reached")
        continue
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
