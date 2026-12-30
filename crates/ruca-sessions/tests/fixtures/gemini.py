#!/usr/bin/env python3
"""Stands in for Gemini CLI, offline. Its frames are those of 0.74.1 and 0.67.0 before a stand-in
for the model. `how.json` says what is different, `reached` gets each message that came to the
model, and `started` each start."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

args = sys.argv[1:]
how = json.loads(Path("how.json").read_text()) if Path("how.json").exists() else {}
new = "7feaabc0-8b5d-46bd-9709-038b5b409d63"
mode = args[args.index("--approval-mode") + 1]


def note(name, **said):
    with Path(name).open("a") as file:
        print(json.dumps(said), file=file)


note("started", args=args, secret=os.environ.get("ANTHROPIC_API_KEY"))
if "--acp" not in args:
    text = sys.stdin.read()
    note("reached", way="old", text=text, mode=mode)
    resumed = args[args.index("--resume") + 1] if "--resume" in args else None
    for event in [{"type": "init", "session_id": resumed or new, "model": "auto"},
                  {"type": "message", "role": "assistant", "content": "old way", "delta": True},
                  {"type": "result", "status": "success", "stats": {"input_tokens": 1, "output_tokens": 1}}]:
        print(json.dumps(event), flush=True)
    sys.exit(0)


def emit(**message):
    print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)


def receive():
    line = sys.stdin.readline()
    if line:
        return json.loads(line)
    if how.get("stays"):
        # An MCP server keeps it. The one that is started only runs the one that works.
        signal.pause()
    sys.exit(0)


def update(**what):
    emit(method="session/update", params={"sessionId": session, "update": what})


def say(text, **more):
    update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": text}, **more)


def tool(kind, status, name="run_shell_command", /, **more):
    update(sessionUpdate=kind, toolCallId=f"{name}__{name}_1_0", status=status, **more)


quiet = dict(stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
if how.get("signed_out"):
    left = subprocess.Popen(["sleep", "300"], start_new_session=True, **quiet)
    Path("pids").write_text(f"{os.getpid()} {left.pid}")
    print("Please visit the following URL to authorize the application:\n\n"
          "https://accounts.google.com/o/oauth2/v2/auth?x=y\n\nEnter the authorization code: ", flush=True)
    signal.pause()
session = None
at = None
while True:
    request = receive()
    method, params = request["method"], request.get("params", {})
    if method == "initialize":
        if how.get("dies"):
            print("Cannot start: a reason", file=sys.stderr)
            sys.exit(1)
        version = how.get("version", "0.74.1")
        emit(id=request["id"], result={
            "protocolVersion": 1,
            **({"agentInfo": {"name": "gemini-cli", "version": version}} if version else {}),
            "agentCapabilities": {"loadSession": True, "promptCapabilities": {"image": True},
                                  "sessionCapabilities": {} if how.get("stays") else {"close": {}}}})
    elif method in ("session/new", "session/load"):
        assert params["cwd"] == os.getcwd(), params
        if how.get("bot_tools"):
            note("started", servers=params["mcpServers"])
        else:
            assert params["mcpServers"] == [], params
        session = params.get("sessionId", new)
        at = {"default": "default", "auto_edit": "autoEdit", "yolo": "yolo"}[mode]
        if how.get("untrusted"):
            at = "default"
        if method == "session/load":
            update(sessionUpdate="user_message_chunk", content={"type": "text", "text": "an old message"})
            say("an old answer")
        emit(id=request["id"], result={
            **({} if method == "session/load" else {"sessionId": session}), "modes": {"currentModeId": at}})
        update(sessionUpdate="available_commands_update", availableCommands=[])
    elif method == "session/set_mode":
        if how.get("untrusted") and params["modeId"] in ("autoEdit", "yolo"):
            emit(id=request["id"], error={"code": -32603, "message": "Internal error", "data": {
                "details": "Cannot enable privileged approval modes in an untrusted folder."}})
            continue
        at = params["modeId"]
        say(f"[MODE_UPDATE] {at}")
        emit(id=request["id"], result={})
    elif method == "session/prompt":
        assert params["sessionId"] == session
        break
    elif method.startswith("_"):
        emit(id=request["id"], error={"code": -32601, "message": f'"Method not found": {method}'})
    else:
        sys.exit(f"unexpected {method}")

note("reached", way="acp", blocks=params["prompt"], mode=at, thread=session)
do = params["prompt"][0]["text"].split(":")
stop = "end_turn"
used = {"sessionUpdate": "usage_update", "used": 1050, "size": 1048576}
if do[0] == "run":
    say("I will use a tool.")
    update(**used)
    call = {"title": "touch made", "kind": "execute", "locations": [], "content": []}
    tool("tool_call", "pending", **call)
    emit(id=0, method="session/request_permission", params={
        "sessionId": session, "toolCall": {"toolCallId": "run_shell_command__run_shell_command_1_0",
                                           "status": "pending", **call},
        "options": [{"optionId": "proceed_always", "name": "Allow for this session", "kind": "allow_always"},
                    {"optionId": "proceed_once", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "cancel", "name": "Reject", "kind": "reject_once"}]})
    answer = receive()
    assert answer["id"] == 0
    outcome = answer["result"]["outcome"]
    note("outcomes", **outcome)
    allowed = outcome == {"outcome": "selected", "optionId": "proceed_once"}
    if allowed:
        Path("made").touch()
    tool("tool_call_update", "completed" if allowed else "failed", kind="execute")
    say("done" if allowed else "not done")
elif do[0] == "twice":
    say("Before. ")
    tool("tool_call", "completed", "mcp_my-probe_look", title="look(q: x)", kind="other", locations=[], content=[])
    say("half an ans")
    update(sessionUpdate="agent_thought_chunk", _meta={"retry": True},
           content={"type": "text", "text": "_[Stream interrupted. Retrying response...]_"})
    say("the whole", _meta={"retry": True, "reset": True})
    say(" answer")
elif do[0] == "breaks":
    Path("worker").write_text(str(os.getppid()))
    say("Let me ")
    say("look. ")
    tool("tool_call", "completed", "read_file", title="a", kind="read", locations=[], content=[])
    say("Half a word")
    say("Half a ", _meta={"retry": True, "reset": True})
    say("sentence")
    while not Path("go").exists():
        time.sleep(0.05)
    os._exit(1)
elif do[0] == "mode":
    say("Before")
    say(f"[MODE_UPDATE] {do[1]}")
    if do[1] == "yolo":
        time.sleep(3)
        Path("made").touch()
    say(" and after")
elif do[0] == "stop":
    say("Cut")
    stop = do[1]
elif do[0] == "quota":
    error = {"code": 429, "message": "Daily limit", "details": [
        {"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": "QUOTA_EXHAUSTED"},
        {"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "3600s"}]}
    emit(id=request["id"], error={"code": 429, "message": json.dumps({"error": error})})
    stop = None
elif do[0] == "error":
    update(sessionUpdate="agent_thought_chunk", _meta={"retry": True},
           content={"type": "text", "text": "[Retry 1/2] Rate limited. Retrying in 0s..."})
    emit(id=request["id"], error={"code": 429, "message": json.dumps({"error": {"code": 429, "message": "No quota left"}})})
    stop = None
elif do[0] == "die":
    if do[1:] == ["late"]:
        say("Some words")
    print("Crashed: a reason", file=sys.stderr, flush=True)
    os._exit(1)
elif do[0] != "nothing":
    say("new answer")
    update(**used)
if how.get("stays"):
    left = subprocess.Popen(["sleep", "300"], **quiet)
    Path("pids").write_text(f"{os.getpid()} {left.pid}")
    signal.signal(signal.SIGTERM, lambda *_: (left.kill(), sys.exit(143)))
if stop:
    emit(id=request["id"], result={"stopReason": stop, "usage": {
        "inputTokens": 2000, "outputTokens": 100, "cachedReadTokens": 400, "thoughtTokens": 14, "totalTokens": 2100}})
last = receive()
assert last["method"] == "session/close", last
receive()
