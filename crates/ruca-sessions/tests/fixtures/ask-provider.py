#!/usr/bin/env python3
"""Offline Claude that asks its host for permission. It runs no tool; it records the replies."""
import json
import os
from pathlib import Path
import select
import signal
import sys
import time

thread = "dd3bb280-5219-42b7-a181-894a957114fd"


def emit(**value):
    print(json.dumps({"session_id": thread, **value}, ensure_ascii=False), flush=True)


def finish(text):
    emit(type="result", subtype="success", is_error=False, result=text,
         usage={"input_tokens": 1, "output_tokens": 2})


def say(text, **more):
    emit(type="assistant", **{"parent_tool_use_id": None, **more},
         message={"role": "assistant", "content": [{"type": "text", "text": text}]})


def option(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


def ask(number, tool, given, **more):
    emit(type="control_request", request_id=f"ask-{number}", request={
        "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": f"toolu_{number}",
        "input": given, **more})


def elicit(number, **more):
    emit(type="control_request", request_id=f"ask-{number}", request={
        "subtype": "elicitation", "mcp_server_name": "docs", **more})


def page(number, url="https://a.example/x"):
    elicit(number, message="Sign in", mode="url", url=url, elicitation_id=f"e-{number}")


def page_done(number):
    emit(type="system", subtype="elicitation_complete", mcp_server_name="docs",
         elicitation_id=f"e-{number}")


def lifecycle(message, state):
    emit(type="command_lifecycle", command_uuid=message, state=state)


def steered():
    """The next message the user sends into the turn."""
    said = json.loads(sys.stdin.readline())
    assert said["type"] == "user", said
    with open("steered.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(said) + "\n")
    lifecycle(said["uuid"], "queued")
    return said["uuid"]


def task(name, status):
    """An end, as Claude 2.1.358 tells it: what was stopped only has what it was started for."""
    emit(type="system", subtype="task_notification", task_id=f"task-{name}", tool_use_id=name,
         status=status, summary=name if status == "stopped" else f"report {name}")


def behind(*names, commands=()):
    emit(type="system", subtype="background_tasks_changed", tasks=[
        {"task_id": f"task-{name}", "task_type": kind}
        for kind, names in (("local_agent", names), ("local_bash", commands)) for name in names])


def command_behind(name, moved=False):
    """A command in the background, from its start or moved there by Claude."""
    emit(type="assistant", parent_tool_use_id=None, message={"content": [
        {"type": "tool_use", "id": name, "name": "Bash", "input": {"command": f"serve {name}"}}]})
    emit(type="system", subtype="task_started", task_id=f"task-{name}", tool_use_id=name,
         task_type="local_bash", is_backgrounded=not moved)
    emit(type="user", parent_tool_use_id=None, tool_use_result={"backgroundTaskId": f"task-{name}"},
         message={"content": [{"type": "tool_result", "tool_use_id": name, "content": "Running"}]})


def launch(name):
    emit(type="assistant", parent_tool_use_id=None, message={"content": [
        {"type": "tool_use", "id": name, "name": "Agent",
         "input": {"description": name, "prompt": "Look"}}]})
    emit(type="system", subtype="task_started", task_id=f"task-{name}", tool_use_id=name,
         task_type="local_agent")
    emit(type="user", parent_tool_use_id=None, tool_use_result={"status": "async_launched"},
         message={"content": [{"type": "tool_result", "tool_use_id": name, "content": "Started"}]})


def stopping():
    """The next request to stop an agent, and what answers it."""
    said = json.loads(sys.stdin.readline())
    assert said["type"] == "control_request", said
    with open("stops.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(said["request"]) + "\n")
    return lambda **more: emit(type="control_response", response={
        "subtype": "success", "request_id": said["request_id"], "response": {}, **more})


def began():
    """The start of a reply. Claude 2.1.358 says it for each."""
    emit(type="system", subtype="init", permissionMode=option("--permission-mode") or "default",
         capabilities=["msg_lifecycle_v1"] if mode.startswith("steer") and mode != "steer-old" else [])


def idle():
    emit(type="system", subtype="session_state_changed", state="idle")


def reply():
    line = sys.stdin.readline()
    if not line:
        sys.exit(3)
    with open("replies.jsonl", "a", encoding="utf-8") as f:
        f.write(line)
    said = json.loads(line)
    if said["type"] == "control_request" and "message_uuid" in said["request"]:
        lifecycle(said["request"]["message_uuid"], "cancelled")
        return reply()
    if said["type"] == "control_request":
        emit(type="control_response", response={
            "subtype": "success", "request_id": said["request_id"], "response": {}})
        emit(type="system", subtype="status", permissionMode=said["request"]["mode"])
        return reply()
    return said["response"]


def held(said):
    """As Claude 2.1.358 tells that a hook kept a message from the model."""
    outcome = {"kind": "blocked_by_hook"}
    said = f"UserPromptSubmit operation blocked by hook:\n[check]: Frozen\n\n\nOriginal prompt: {said}"
    emit(type="system", subtype="informational", level="warning", content=said,
         prevent_continuation=True, prompt_submit_outcome={**outcome, "reason": "Frozen"})
    emit(type="result", subtype="success", is_error=False, num_turns=0, result=said,
         prompt_ending=outcome)


if option("--permission-prompt-tool") is None:
    assert "--input-format" not in sys.argv
    sys.stdin.read()
    finish("nobody to ask")
    sys.exit(0)

assert option("--permission-prompt-tool") == "stdio"
assert option("--input-format") == option("--output-format") == "stream-json"
start = json.loads(sys.stdin.readline())
assert start["type"] == "user" and start["message"]["role"] == "user"
# A bot's first message has its role before what the owner wrote.
mode = start["message"]["content"][-1]["text"].rsplit("Owner's current task:\n", 1)[-1]
began()
with open("modes", "a", encoding="utf-8") as f:
    f.write(f"{option('--permission-mode')}\n")
emit(type="assistant", parent_tool_use_id=None, message={"role": "assistant", "content": []})
command = {"command": "echo one\necho \u202etwo", "timeout": 5}
rules = [{"type": "addRules", "behavior": "allow", "destination": "localSettings",
          "rules": [{"toolName": "Bash", "ruleContent": "echo:*"}]}]
if mode in ("tool", "stop", "queued"):
    ask(1, "Bash", command, permission_suggestions=rules, decision_reason="Not allowed yet")
    reply()
elif mode == "worker":
    ask(1, "Bash", command)
    while not Path("asked").exists():
        pass
    os.kill(os.getppid(), signal.SIGKILL)
    sys.exit(2)
elif mode == "questions":
    ask(1, "AskUserQuestion", {"questions": [
        {"question": "Which language?", "header": "Language", "multiSelect": False,
         "options": [{"label": "English"}, {"label": "한국어", "description": "한글로 작성"}]},
        {"question": "Which parts?", "header": "Parts", "multiSelect": True,
         "options": [{"label": "Code"}, {"label": "Tests"}, {"label": "Docs"}]},
        {"question": "Anything else?", "header": "Else", "multiSelect": False,
         "options": [{"label": "No"}, {"label": "Yes"}]}]})
    reply()
elif mode == "refused":
    # None of these can be shown, and each needs a reply for the turn to go on.
    ask(1, "", {})
    ask(2, "Bash", "echo")
    ask(3, "AskUserQuestion", {"questions": [{"options": []}]})
    ask(4, "Write", {"file_path": "a", "content": "x" * 600000})
    emit(type="control_request", request_id="ask-5", request={"subtype": "later_kind"})
    for _ in range(5):
        reply()
elif mode == "withdrawn":
    ask(1, "Bash", command)
    while not Path("withdraw").exists():
        pass
    emit(type="control_cancel_request", request_id="ask-1")
elif mode in ("mcp", "mcp-withdrawn"):
    elicit(1, message="Name?", mode="form", property_order=["name"], requested_schema={
        "type": "object", "properties": {"name": {"type": "string", "minLength": 3}},
        "required": ["name"]})
    if mode == "mcp":
        reply()
        page(2)
        reply()
        page_done(2)
        page(3)
        page_done(3)
        reply()
        page(4)
        reply()
    else:
        while not Path("withdraw").exists():
            time.sleep(0.01)
        emit(type="control_cancel_request", request_id="ask-1")
        while not Path("gone").exists():
            time.sleep(0.01)
elif mode == "mcp-refused":
    page(1, "http://a.example/x")
    elicit(2, message="Which?", mode="later")
    reply()
    reply()
elif mode == "nameless":
    emit(type="control_request", request={"subtype": "can_use_tool"})
    reply()
elif mode == "plan":
    assert json.loads(option("--settings")) == {"useAutoModeDuringPlan": False}
    write = {"file_path": "notes.md", "content": "x"}
    ask(1, "Write", write, decision_reason_type="mode")
    assert reply()["response"]["behavior"] == "deny"
    edits = [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]
    ask(2, "Bash", command, permission_suggestions=rules + edits)
    reply()
    # The user can be shown neither of these.
    for number, plan in [(3, " "), (4, "x" * 200000)]:
        ask(number, "ExitPlanMode", {"plan": plan}, requires_user_interaction=True)
        assert reply()["response"]["behavior"] == "deny"
    for number in range(5, 9):
        ask(number, "ExitPlanMode", {"plan": f"# Plan {number}\n\n1. Write it",
                                     "planFilePath": "/plans/a.md"},
            requires_user_interaction=True)
        if reply()["response"]["behavior"] == "allow":
            break
    ask(10, "Write", write, permission_suggestions=edits)
    reply()
    ask(11, "Bash", command, decision_reason_type="rule")
    reply()
elif mode in ("steer-tool", "steer-old"):
    emit(type="assistant", parent_tool_use_id=None, message={"content": [
        {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "make"}}]})
    if mode == "steer-old":
        while not Path("queued").exists():
            time.sleep(0.01)
    else:
        first, second = steered(), steered()
        emit(type="user", parent_tool_use_id=None, message={"content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"}]})
        lifecycle(first, "started")
        lifecycle(second, "started")
elif mode == "held":
    held(mode)
    sys.exit(0)
elif mode == "steer-held":
    late = steered()
    finish("first")
    lifecycle(late, "started")
    held("one more")
    sys.exit(0)
elif mode == "models":
    emit(type="system", subtype="hook_response", hook_name="SessionStart:startup", outcome="error",
         exit_code=1, stderr="broken")
    say("One")
    models = {"original_model": "claude-opus-5-6", "fallback_model": "claude-sonnet-5-6"}
    emit(type="system", subtype="model_fallback", trigger="overloaded", **models)
    emit(type="assistant", parent_tool_use_id=None, message={"content": [
        {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "make"}}]})
    say("Two")
    # All of a message that two models wrote.
    finish("OneTwo")
    sys.exit(0)
elif mode in ("steer-late", "steer-failed"):
    late = steered()
    if mode == "steer-late":
        finish("first")
    else:
        emit(type="result", subtype="success", is_error=True, result="API Error: overloaded")
    lifecycle(late, "started")
    ask(1, "Bash", command)
    reply()
elif mode == "steer-cut":
    late = steered()
    finish("first")
    lifecycle(late, "started")
    sys.exit(0)
elif mode == "steer-unread":
    steered()
    finish("done")
    sys.exit(0)
elif mode == "steer-taken":
    steered()
    sys.exit(2)
elif mode == "steer-untaken":
    select.select([sys.stdin], [], [])
    sys.exit(2)
elif mode == "steer-worker":
    steered()
    os.kill(os.getppid(), signal.SIGKILL)
    sys.exit(2)
elif mode == "steer-stop":
    steered()
    signal.pause()
elif mode == "steer-plan":
    ask(1, "ExitPlanMode", {"plan": "# Plan"}, requires_user_interaction=True)
    steered()
    assert reply()["response"]["behavior"] == "deny"
    ask(2, "ExitPlanMode", {"plan": "# Plan 2"}, requires_user_interaction=True)
    assert reply()["response"]["behavior"] == "allow"
elif mode in ("steer-agents", "agents-old"):
    launch("a")
    launch("b")
    behind("a", "b")
    finish("started")
    if mode == "agents-old":
        assert sys.stdin.read() == ""
    else:
        stopping()(subtype="error", error="busy")
        # Claude says this also of an agent it does not know.
        stopping()()
        answer = stopping()
        task("a", "stopped")
        behind("b")
        answer()
        while not Path("go").exists():
            time.sleep(0.01)
    task("b", "completed")
    behind()
elif mode == "steer-commands":
    launch("a")
    command_behind("web")
    command_behind("db", moved=True)
    emit(type="assistant", parent_tool_use_id=None, message={"content": [
        {"type": "tool_use", "id": "log", "name": "Monitor", "input": {"command": "tail log"}}]})
    emit(type="system", subtype="task_started", task_id="task-log", tool_use_id="log",
         task_type="local_bash", is_backgrounded=True)
    emit(type="user", parent_tool_use_id=None,
         tool_use_result={"taskId": "task-log", "timeoutMs": 60000, "persistent": False},
         message={"content": [{"type": "tool_result", "tool_use_id": "log", "content": "Started"}]})
    left = ["a", "web", "db", "log"]
    behind("a", commands=left[1:])
    finish("started")
    for name in ("a", "web", "db"):
        answer = stopping()
        task(name, "stopped")
        left.remove(name)
        behind(commands=left)
        answer()
    # The monitor alone does not hold the input open: Claude stops it after a while. It does not
    # say again that it is idle then, so the input ends after a wait.
    assert sys.stdin.read() == ""
    task("log", "stopped")
    behind()
elif mode in ("steer-agent-round", "steer-command-round", "steer-rounds", "steer-midway"):
    # What ran in the background ends, and Claude goes on with a reply that asks.
    assert os.environ["CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS"] == "1"
    kinds = {"steer-command-round": [command_behind], "steer-rounds": [launch, command_behind]}
    for number, start_one in enumerate(kinds.get(mode, [launch]), 1):
        name = f"bg{number}"
        start_one(name)
        behind(name)
        if mode != "steer-midway":
            finish(f"round {number}")
            idle()
        task(name, "completed")
        behind()
        if mode == "steer-midway":
            finish(f"round {number}")
        time.sleep(0.5)
        began()
        ask(number, "Bash", command)
        assert reply()["response"]["behavior"] == "allow"
elif mode == "steer-idle":
    command_behind("web")
    behind(commands=["web"])
    finish("started")
    idle()
    answer = stopping()
    task("web", "stopped")
    behind()
    answer()
    idle()
    # No reply follows, so the input ends at once and not only after a wait.
    assert select.select([sys.stdin], [], [], 3)[0]
    assert sys.stdin.read() == ""
    sys.exit(0)
elif mode == "background":
    ask(1, "Bash", {"command": "echo late"}, agent_id="helper")
elif mode == "words":
    say("I'll look first.")
    say("inside", parent_tool_use_id="toolu_1")
    say("API Error: overloaded", error="server_error")
    say("done")
elif mode == "words-stop":
    say("I'll look first.")
    ask(1, "Bash", command)
    reply()
elif mode == "odd-lines":
    print("A hook prints a line\n{ hook: 'an object' }\n" + '{"level":30,"msg":"a log"}', flush=True)
    text = b'{"type":"assistant","session_id":"%s","message":{"content":[{"type":"text","text":"%s"}]}}\n'
    sys.stdout.buffer.write(text % (thread.encode(), b"half \\ud83d"))
    sys.stdout.buffer.write(text % (thread.encode(), b"byte \xff"))
    sys.stdout.buffer.flush()
finish("done")
idle()
if mode == "background":
    # The input stays open for what a subagent still waits for.
    reply()
assert sys.stdin.read() == ""
