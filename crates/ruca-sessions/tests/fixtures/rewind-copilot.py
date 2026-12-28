#!/usr/bin/env python3
"""Offline Copilot with sessions on disk. It answers with the messages it knows of, and forks as the
server of 1.0.129 does: the copy keeps the events, and an event that is not there is an error. One
before 1.0.89 forks too, but leaves nothing in the session it copies."""
import datetime
import json
import os
from pathlib import Path
import signal
import sys
import uuid

version = Path("version").read_text() if Path("version").exists() else "1.0.129"
if sys.argv[1:] == ["--version"]:
    print(f"GitHub Copilot CLI {version}.")
    sys.exit()
with open("argv.jsonl", "a", encoding="utf-8") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
if Path("broken").exists():
    sys.exit("Copilot could not start")


def log(session):
    return Path(os.environ["COPILOT_HOME"], "session-state", session, "events.jsonl")


def rows(session):
    return [json.loads(line) for line in log(session).read_text(encoding="utf-8").splitlines()]


def keep(session, kind, **data):
    at = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"
    row = {"type": kind, "data": data, "id": str(uuid.uuid4()), "timestamp": at, "parentId": None}
    log(session).parent.mkdir(parents=True, exist_ok=True)
    with log(session).open("a", encoding="utf-8") as f:
        f.write(json.dumps(row, separators=(",", ":")) + "\n")


def answer(session, prompt):
    """What the model says, and None if it gives an error."""
    if prompt == "/compact":
        # A command of its own, which is not kept as a message.
        keep(session, "session.compaction_complete")
        return "Compacted"
    keep(session, "user.message", content=prompt)
    if prompt.startswith("hold"):
        Path(prompt).touch()
        signal.pause()
    if prompt == "fail":
        return None
    said = []
    for row in rows(session):
        if row["type"] == "session.compaction_complete":
            said = [f"[{' '.join(said)}]"]
        elif row["type"] == "user.message":
            said.append(row["data"]["content"])
    if prompt == "summarize":
        keep(session, "session.compaction_complete")
    keep(session, "assistant.message", content=" ".join(said))
    return " ".join(said)


def fork(asked):
    """What the server says of `sessions.fork`."""
    with open("forks.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(asked) + "\n")
    if Path("no-fork").exists():
        return {"error": {"code": -32603, "message": "the disk is full"}}
    all, until = rows(asked["sessionId"]), asked.get("toEventId")
    if until:
        ids = [row["id"] for row in all]
        if until not in ids:
            return {"error": {"code": -32603, "message": f"Event {until} not found in session"}}
        all = all[:ids.index(until)]
    if version in ["1.0.88", "1.0.89-0"]:
        log(asked["sessionId"]).write_text("")
    copy = str(uuid.uuid4())
    log(copy).parent.mkdir(parents=True)
    log(copy).write_text("".join(json.dumps(row) + "\n" for row in all), encoding="utf-8")
    keep(copy, "session.info", message="Forked")
    return {"result": {"sessionId": copy, "name": "A chat"}}


if sys.argv[1] == "--headless":
    # The newest that was fetched runs, but with `--no-auto-update` the one that was installed.
    if Path("served").exists() or "--no-auto-update" in sys.argv:
        version = "1.0.88"
    # It goes on until its input ends.
    while header := sys.stdin.buffer.readline():
        sys.stdin.buffer.readline()
        request = json.loads(sys.stdin.buffer.read(int(header.split(b":")[1])))
        if request["method"] == "status.get":
            result = {"result": {"version": version, "protocolVersion": 4}}
        else:
            assert request["method"] == "sessions.fork"
            result = fork(request["params"])
        for reply in [{"method": "session.lifecycle", "params": {}}, {"id": request["id"], **result}]:
            body = json.dumps({"jsonrpc": "2.0", **reply}).encode()
            sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n%s" % (len(body), body))
            sys.stdout.buffer.flush()
    sys.exit()
if sys.argv[1] == "terminal":
    # Not one of its own words: stands for what the user does in it.
    answer(sys.argv[2], sys.stdin.read())
    sys.exit()

ALLOW = {"id": "allow_all", "category": "permissions", "type": "select", "currentValue": "on", "options": []}
for line in sys.stdin:
    request = json.loads(line)
    method, params, result = request["method"], request["params"], {"configOptions": [ALLOW]}
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif method == "session/new":
        result["sessionId"] = str(uuid.uuid4())
        keep(result["sessionId"], "session.start")
    elif method == "session/load":
        assert log(params["sessionId"]).exists()
        keep(params["sessionId"], "session.resume")
    elif method == "session/set_config_option":
        ALLOW["currentValue"] = params["value"]
    elif method == "session/prompt":
        text = answer(params["sessionId"], params["prompt"][-1]["text"])
        if text is None:
            error = {"code": -32603, "message": "No quota left"}
            print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "error": error}), flush=True)
            continue
        update = {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}
        params = {"sessionId": params["sessionId"], "update": update}
        print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": params}), flush=True)
        keep(params["sessionId"], "session.shutdown")
        result = {"stopReason": "end_turn"}
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
