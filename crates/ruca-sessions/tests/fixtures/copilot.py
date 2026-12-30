#!/usr/bin/env python3
"""Stands in for `copilot --acp`, as Orca's client expects it. It runs entirely offline."""
import json
import os
from pathlib import Path
import sys
import time

session = "7feaabc0-8b5d-46bd-9709-038b5b409d63"
if sys.argv[1:] == ["--version"]:
    print("GitHub Copilot CLI 1.0.119.")
    sys.exit(0)
assert sys.argv[1] == "--acp"
assert sys.argv[2:3] in ([], ["--plugin-dir"])
assert "COPILOT_ALLOW_ALL" not in os.environ
assert "COPILOT_ASSISTED_APPROVAL" not in os.environ


def receive():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def emit(**message):
    print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)


def update(**fields):
    emit(method="session/update", params={"sessionId": session, "update": fields})


def say(text):
    update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": text})


allow = "on"
# Each start opens the session on this one, whatever an earlier turn ran on.
model = "swift"
effort = "low"
MODELS = ["swift", "deep", "gone", "swap"]


def named(values):
    return [{"value": value, "name": value.capitalize()} for value in values]


def options():
    found = [{"id": "allow_all", "category": "permissions", "type": "select",
              "currentValue": allow, "options": named(["off", "auto", "on"])},
             {"id": "model", "category": "model", "type": "select", "currentValue": model,
              "options": [{"group": "all", "name": "All", "options": named(MODELS)}]}]
    if model == "deep":
        found.append({"id": "reasoning_effort", "category": "thought_level", "type": "select",
                      "currentValue": effort, "options": named(["low", "high"])})
    return found


def keep_session(cwd):
    """Leaves a session as Copilot does, where a test asks for it."""
    if "KEEPS_SESSIONS" in os.environ:
        home = os.environ["COPILOT_HOME"]
        with (Path(home) / "opened").open("a") as log:
            print(cwd, file=log)
        folder = Path(home) / "session-state" / session
        folder.mkdir(parents=True)
        (folder / "workspace.yaml").write_text(f"id: {session}\ncwd: {cwd}\n")


COMMAND = {"command": "rm -r build", "commands": ["rm -r build"]}
OFFERED = [{"optionId": "allow", "kind": "allow_once", "name": "Allow once"},
           {"optionId": "always", "kind": "allow_always", "name": "Always allow"},
           {"optionId": "deny", "kind": "reject_once", "name": "Deny"}]


def ask(number, offered=OFFERED, **call):
    emit(id=number, method="session/request_permission",
         params={"sessionId": session, "toolCall": dict(status="pending", **call), "options": offered})


def replied():
    reply = receive()
    with Path("replies").open("a") as log:
        print(json.dumps(reply), file=log)


def until(name):
    end = time.monotonic() + 120
    while not Path(name).exists():
        assert time.monotonic() < end, name
        time.sleep(.02)


def asking(text):
    """A turn that asks. Reports whether it goes on to its end."""
    if text == "command":
        update(sessionUpdate="tool_call", toolCallId="c", title="shell-run", kind="execute",
               status="pending", rawInput=COMMAND, _meta={"github.com/copilot": {"agentId": "s"}})
        ask(90, toolCallId="c", title="Clean up", kind="execute")
        replied()
    elif text == "two":
        ask("a", toolCallId="a", title="Write it", kind="edit", locations=[{"path": "/w/a.rs"}],
            content=[{"type": "diff", "path": "/w/a.rs", "oldText": "one\n", "newText": "two\n"}])
        ask("b", toolCallId="b", title="Fetch", kind="fetch", rawInput={"url": "https://example.com"})
        replied()
        replied()
    elif text == "unclear":
        ask(91, OFFERED[1:], toolCallId="u", title="Look", kind="read")
        replied()
    elif text == "withdrawn":
        ask(92, toolCallId="w", title="Look", kind="read")
        until("withdraw")
        emit(method="$/cancel_request", params={"requestId": 92})
        replied()
    elif text in ("stop", "crash", "final"):
        ask(93, toolCallId="s", title="Look", kind="read")
        until("asked")
        if text == "crash":
            sys.exit(3)
        emit(id=request["id"], result={"stopReason": "end_turn"})
        if sys.stdin.read():
            Path("late").touch()
        sys.exit(0)
    else:
        return False
    say("done")
    return True


opened = ""
while True:
    request = receive()
    method, params = request["method"], request["params"]
    result = {}
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif method == "session/new":
        opened = "new"
        keep_session(params["cwd"])
        if params["mcpServers"] or sys.argv[2:]:
            Path("started").write_text(json.dumps(params | {"args": sys.argv[1:]}) + "\n")
        result = {"sessionId": session, "configOptions": options()}
    elif method == "session/load":
        assert params["sessionId"] == session
        opened = "loaded"
        say("an earlier answer")
        result = {"configOptions": options()}
    elif method == "session/set_config_option":
        value = params["value"]
        if params["configId"] == "allow_all":
            allow = value
        elif params["configId"] == "reasoning_effort":
            effort = value
        elif value == "gone":
            emit(id=request["id"], error={"code": -32602, "message": 'Model "gone" is not available.'})
            continue
        elif value != "swap":
            model = value
        result = {"configOptions": options()}
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        with Path("ran").open("a") as log:
            print(text, model, effort, file=log)
        if text == "sign in":
            emit(id=request["id"], error={"code": -32000, "message": "Authentication required"})
            continue
        if asking(text):
            emit(id=request["id"], result={"stopReason": "end_turn"})
            continue
        if text == "quota":
            emit(id=request["id"], error={"code": -32603, "message": "No credit",
                                          "data": {"errorType": "quota"}})
            continue
        if text == "changes permissions":
            allow = "on"
            update(sessionUpdate="config_option_update", configOptions=options())
            continue
        say(f"{opened} {allow}")
        if text == "measure":
            update(sessionUpdate="usage_update", used=4000, size=128000)
            update(sessionUpdate="usage_update", used=8000, size=64000,
                   _meta={"github.com/copilot": {"agentId": "another"}})
            update(sessionUpdate="usage_update", used=-1, size=0)
            emit(method="session/update", params={"sessionId": "other",
                 "update": {"sessionUpdate": "usage_update", "used": 1, "size": 100}})
        update(sessionUpdate="tool_call", toolCallId="t", title="Look", kind="read",
               status="pending", rawInput={"path": "src/a.rs"})
        if text == "wait":
            Path("waiting").write_text(str(os.getpid()))
            time.sleep(600)
        if text == "breaks":
            Path("worker").write_text(str(os.getppid()))
            say("Half a ")
            say("sentence")
            while not Path("go").exists():
                time.sleep(0.01)
            sys.exit(1)
        emit(id=90, method="session/request_permission", params={"sessionId": session, "options": [
            {"optionId": "yes", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]})
        outcome = receive()["result"]["outcome"]
        shot = {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAA"
                "EElEQVR4nGP4z8AARwzEcQCukw/x0F8jngAAAABJRU5ErkJggg=="}
        update(sessionUpdate="tool_call_update", toolCallId="t", status="completed",
               rawOutput={"content": "seen"}, content=[{"type": "content", "content": shot}])
        say(f"{text} {outcome['optionId']}")
        result = {"stopReason": "end_turn"}
    emit(id=request["id"], result=result)
