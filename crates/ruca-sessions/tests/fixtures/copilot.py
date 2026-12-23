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
assert sys.argv[1:] == ["--acp"]
assert "COPILOT_ALLOW_ALL" not in os.environ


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


def options():
    return [{"id": "allow_all", "category": "permissions", "type": "select",
             "currentValue": allow, "options": []}]


opened = ""
while True:
    request = receive()
    method, params = request["method"], request["params"]
    result = {}
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif method == "session/new":
        opened = "new"
        result = {"sessionId": session, "configOptions": options()}
    elif method == "session/load":
        assert params["sessionId"] == session
        opened = "loaded"
        say("an earlier answer")
        result = {"configOptions": options()}
    elif method == "session/set_config_option":
        allow = params["value"]
        result = {"configOptions": options()}
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "sign in":
            emit(id=request["id"], error={"code": -32000, "message": "Authentication required"})
            continue
        say(f"{opened} {allow}")
        update(sessionUpdate="tool_call", toolCallId="t", title="Look", kind="read",
               status="pending", rawInput={"path": "src/a.rs"})
        if text == "wait":
            Path("waiting").write_text(str(os.getpid()))
            time.sleep(600)
        emit(id=90, method="session/request_permission", params={"sessionId": session, "options": [
            {"optionId": "yes", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]})
        outcome = receive()["result"]["outcome"]
        update(sessionUpdate="tool_call_update", toolCallId="t", status="completed",
               rawOutput={"content": "seen"})
        say(f"{text} {outcome['optionId']}")
        result = {"stopReason": "end_turn"}
    emit(id=request["id"], result=result)
