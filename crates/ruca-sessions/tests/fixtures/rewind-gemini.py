#!/usr/bin/env python3
"""Offline Gemini with sessions on disk, over its protocol and without. It answers with the last
part of each message it knows of. `reached.jsonl` gets what each message was made of. As 0.68.0 to
0.74.1 do, it keeps a message as it comes, and takes one back that the model gives an error for."""
import json
from pathlib import Path
import signal
import sys
import uuid

with open("argv.jsonl", "a", encoding="utf-8") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
if Path("broken").exists():
    sys.exit("Gemini could not start")
folder = Path("gemini-sessions")
folder.mkdir(exist_ok=True)


def emit(**message):
    print(json.dumps(message), flush=True)


def answer(session, parts):
    """What the model says, and None if it gives an error."""
    with open("reached.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(parts) + "\n")
    if parts[-1] == "fail":
        return None
    path = folder / session
    said = (json.loads(path.read_text()) if path.exists() else []) + [parts[-1]]
    path.write_text(json.dumps(said))
    if parts[-1] == "hold":
        Path("hold").touch()
        signal.pause()
    return " ".join(said)


if "--acp" not in sys.argv:
    text = sys.stdin.read()
    session = str(uuid.uuid4())
    if "--resume" in sys.argv:
        session = sys.argv[sys.argv.index("--resume") + 1]
        if not (folder / session).exists():
            print("Invalid session identifier", file=sys.stderr)
            sys.exit(42)
    emit(type="init", session_id=session, model="auto")
    before, mark, last = text.rpartition("\n\nThe user's new message:\n")
    said = answer(session, [before + mark, last] if mark else [last])
    if said is None:
        emit(type="result", status="error", error={"message": "No quota left"})
        sys.exit(1)
    emit(type="message", role="assistant", content=said, delta=True)
    emit(type="result", status="success", stats={"input_tokens": 1, "output_tokens": 2})
    sys.exit()
if Path("plain").exists():
    sys.exit("Not over the protocol")
session = None
for line in sys.stdin:
    request = json.loads(line)
    method, params, result = request["method"], request["params"], {}
    if method == "initialize":
        result = {"protocolVersion": 1, "agentInfo": {"name": "gemini-cli", "version": "0.74.1"},
                  "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}}}
    elif method in ("session/new", "session/load"):
        session = params.get("sessionId") or str(uuid.uuid4())
        assert method == "session/new" or (folder / session).exists()
        result = {"sessionId": session, "modes": {"currentModeId": "default"}}
    elif method == "session/set_mode":
        update = {"sessionUpdate": "agent_message_chunk",
                  "content": {"type": "text", "text": f"[MODE_UPDATE] {params['modeId']}"}}
        emit(jsonrpc="2.0", method="session/update", params={"sessionId": session, "update": update})
    elif method.startswith("_"):
        emit(jsonrpc="2.0", id=request["id"], error={"code": -32601, "message": "Method not found"})
        continue
    elif method == "session/prompt":
        said = answer(session, [part["text"] for part in params["prompt"]])
        if said is None:
            emit(jsonrpc="2.0", id=request["id"], error={"code": 429, "message": "No quota left"})
            continue
        update = {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": said}}
        emit(jsonrpc="2.0", method="session/update", params={"sessionId": session, "update": update})
        result = {"stopReason": "end_turn"}
    emit(jsonrpc="2.0", id=request["id"], result=result)
