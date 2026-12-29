#!/usr/bin/env python3
"""Offline Claude stream fixture. Records replies without running any tool."""
import json
import os
from pathlib import Path
import select
import signal
import sys
import time


def emit(value):
    print(json.dumps(value, ensure_ascii=False), flush=True)


def read():
    return json.loads(sys.stdin.readline())


def option(name):
    return sys.argv[sys.argv.index(name) + 1]


thread = "dd3bb280-5219-42b7-a181-894a957114fd"
if "--resume" in sys.argv:
    assert option("--resume") == thread


def usage(cached):
    return {"input_tokens": 2, "cache_creation_input_tokens": 100,
            "cache_read_input_tokens": cached, "output_tokens": 2}


def finish(text, **more):
    emit({**more, "type": "result", "subtype": "success", "is_error": False,
          "session_id": thread, "result": text,
          "usage": {"input_tokens": 1, "output_tokens": 2},
          "modelUsage": {"claude-opus-5-5": {"contextWindow": 200000}}})


if "--permission-prompt-tool" not in sys.argv:
    assert "--input-format" not in sys.argv
    assert sys.stdin.read() == "ordinary"
    emit({"type": "assistant", "session_id": thread, "parent_tool_use_id": None,
          "message": {"role": "assistant", "model": "claude-opus-5-5",
          "content": [{"type": "text", "text": "ordinary reply"}], "usage": usage(9000)}})
    finish("ordinary reply")
    sys.exit(0)

assert option("--permission-prompt-tool") == "stdio"
assert option("--input-format") == option("--output-format") == "stream-json"
assert option("--permission-mode") == "default"
assert option("--tools") == "AskUserQuestion"
start = read()
assert start["type"] == "user" and start["message"]["role"] == "user"
mode = start["message"]["content"][0]["text"]
if mode == "held":
    # As Claude 2.1.358 tells of a hook that fails as the session starts, before all else.
    hook = {"type": "system", "hook_name": "SessionStart:startup", "session_id": thread}
    emit({**hook, "subtype": "hook_started"})
    emit({**hook, "subtype": "hook_response", "outcome": "error", "exit_code": 1, "stderr": "broken"})
emit({"type": "system", "subtype": "init", "session_id": thread, "tools": ["mcp__docs__search"],
      "mcp_servers": [{"name": "docs", "status": "connected"}]})
if mode in ("killed", "killed-late", "open"):
    sys.stdout.write('{"cut')
    sys.stdout.flush()
    if mode != "killed":
        # The output ends well before the process does.
        os.close(1)
        time.sleep(0.5 if mode == "killed-late" else 60)
    os.kill(os.getpid(), signal.SIGKILL)
if mode == "broken":
    print("not a frame", flush=True)
    time.sleep(60)
if mode in ("provider-killed", "worker-killed", "ended"):
    emit({"type": "assistant", "session_id": thread, "parent_tool_use_id": None,
          "message": {"role": "assistant", "content": [{"type": "text", "text": "So far"}]}})
    if mode == "worker-killed":
        # The test first waits for the running turn to save its session.
        end = time.monotonic() + 15
        while not Path("saved").exists() and time.monotonic() < end:
            time.sleep(0.01)
        os.kill(os.getppid(), signal.SIGKILL)
    elif mode == "provider-killed":
        os.kill(os.getpid(), signal.SIGKILL)
    sys.exit(2)
if mode == "held":
    said = "UserPromptSubmit operation blocked by hook:\n[check]: Frozen\n\n\nOriginal prompt: held"
    outcome = {"kind": "blocked_by_hook"}
    if Path("older").exists():
        # An older Claude has only the words, and only here.
        finish(said, num_turns=0)
        sys.exit(0)
    emit({"type": "system", "subtype": "informational", "level": "warning", "content": said,
          "prevent_continuation": True, "session_id": thread, "prompt_submit_outcome": {**outcome, "reason": "Frozen"}})
    emit({"type": "result", "subtype": "success", "is_error": False, "num_turns": 0,
          "session_id": thread, "result": said, "prompt_ending": outcome})
    sys.exit(0)
if mode == "silent":
    finish("no response")
    sys.exit(0)
if mode == "signed-out":
    said = "Not logged in · Please run /login"
    emit({"type": "assistant", "session_id": thread, "parent_tool_use_id": None,
          "error": "authentication_failed", "api_error": "no_credential", "message": {
              "role": "assistant", "content": [{"type": "text", "text": said}]}})
    emit({"type": "result", "subtype": "success", "is_error": True, "api_error": "no_credential",
          "api_error_status": None, "session_id": thread, "result": said})
    sys.exit(1)
if mode in ("limit", "unanswered"):
    limit = "You've hit your session limit"
    if mode == "limit":
        emit({"type": "assistant", "session_id": thread, "parent_tool_use_id": None,
              "error": "rate_limit", "message": {"role": "assistant",
              "content": [{"type": "text", "text": limit}]}})
    emit({"type": "result", "subtype": "success", "is_error": True,
          "session_id": thread, "result": limit})
    sys.exit(1)
card = {"questions": [{"header": "Language", "question": "Which language?",
                       "multiSelect": False, "options": [{"label": "English"},
                       {"label": "한국어", "description": "한글로 작성"}]}]}
ask = {"type": "control_request", "request_id": "card-1",
       "request": {"subtype": "can_use_tool", "tool_use_id": "toolu_123",
                   "tool_name": "AskUserQuestion", "input": card,
                   "decision_reason": "provider-private-sentinel"}}
words = [{"type": "text", "text": "I'll ask first."}] if mode == "words" else []
emit({"type": "assistant", "session_id": thread, "parent_tool_use_id": None,
      "message": {"role": "assistant", "content": words + [{"type": "tool_use",
      "id": "toolu_123", "name": "AskUserQuestion", "input": card}],
      "model": "claude-opus-5-5", "usage": usage(5000)}})
if mode == "unrelated":
    ask["request"]["tool_name"] = "Bash"
elif mode == "mismatch":
    card["questions"][0]["options"][0]["label"] = "Switched"
elif mode == "subagent":
    ask["request"]["agent_id"] = "subagent"
emit(ask)
if mode == "progress":
    emit({"type": "assistant", "session_id": thread, "parent_tool_use_id": None,
          "message": {"role": "assistant", "content": [{"type": "text", "text": "One question."}]}})
    # The sender begins its decision only after this stream is already busy.
    # With a fresh 25 ms timeout after each frame it never receives a reply.
    end = time.monotonic() + 10
    frames = 0
    while not select.select([sys.stdin], [], [], 0.005)[0]:
        assert time.monotonic() < end, "No answer during continuous progress"
        emit({"type": "system", "subtype": "task_progress", "session_id": thread})
        frames += 1
        if frames == 10:
            Path("progress-ready").touch()
if mode == "withdraw":
    end = time.time() + 15
    while not Path("withdraw").exists() and time.time() < end:
        time.sleep(0.01)
    emit({"type": "control_cancel_request", "request_id": "card-1"})
    emit({"type": "assistant", "session_id": thread, "parent_tool_use_id": None,
          "message": {"role": "assistant", "content": [{"type": "text", "text": "withdrawn"}]}})
    finish("withdrawn")
    assert sys.stdin.read() == ""
    sys.exit(0)

raw = read()
assert raw["type"] == "control_response"
assert raw["response"]["request_id"] == "card-1"
reply = raw["response"]["response"]
with open("choices.jsonl", "a", encoding="utf-8") as f:
    print(json.dumps(reply, ensure_ascii=False), file=f)
assert "updatedPermissions" not in reply
assert reply["toolUseID"] == "toolu_123"
if mode in ("unrelated", "mismatch", "subagent"):
    assert reply["behavior"] == "deny"
    finish("refused")
    sys.exit(0)
assert reply["behavior"] == "allow"
updated = reply["updatedInput"]
assert updated["questions"] == card["questions"]
expected = {"Which language?": "한국어 — 한글로 작성"}
assert updated["answers"] == expected
if mode == "disconnect":
    sys.exit(2)
if mode != "missing":
    emit({"type": "user", "session_id": thread, "parent_tool_use_id": None,
          "message": {"role": "user", "content": [{"type": "tool_result",
          "tool_use_id": "wrong" if mode == "wrong" else "toolu_123",
          "content": "answered", "is_error": mode == "failed"}]},
          "tool_use_result": {"answers": expected}})
finish("provider reply")
