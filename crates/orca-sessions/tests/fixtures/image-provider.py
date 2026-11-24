#!/usr/bin/env python3
"""Record the native argument/stdin boundary. This executable runs entirely offline."""
import base64
import hashlib
import json
import os
from pathlib import Path
import sys
import time

provider = Path(sys.argv[0]).name
args = sys.argv[1:]
native = "7feaabc0-8b5d-46bd-9709-038b5b409d63"
opencode = "ses_imagefixture"
if provider == "opencode2" and args[:3] == ["api", "--standalone", "session.get"]:
    print(json.dumps({"data":{"id":opencode}}))
    sys.exit(0)
if provider == "gemini":
    assert args == ["--acp", "--approval-mode", "default"]
    def receive():
        line = sys.stdin.readline()
        if not line: sys.exit(0)
        return json.loads(line)
    def emit(**message):
        print(json.dumps(dict(jsonrpc="2.0", **message)), flush=True)
    init = receive()
    assert init["method"] == "initialize" and init["params"]["clientCapabilities"] == {}
    emit(id=init["id"], result={"protocolVersion":1, "agentCapabilities":{
        "promptCapabilities":{"image":not Path("gemini-no-images").exists()},
        "loadSession":not Path("gemini-no-load").exists()}})
    session = receive()
    assert session["params"]["mcpServers"] == [] and Path(session["params"]["cwd"]).resolve() == Path.cwd()
    resumed = session["method"] == "session/load"
    def update(thread, text):
        emit(method="session/update",params={"sessionId":thread,"update":{
            "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}})
    if resumed:
        assert session["params"]["sessionId"] == native
        update(native, "replayed previous answer")
        emit(id=session["id"], result={})
    else:
        assert session["method"] == "session/new"
        emit(id=session["id"], result={"sessionId":native})
    request = receive()
    assert request["method"] == "session/prompt" and request["params"]["sessionId"] == native
    blocks = request["params"]["prompt"]
    assert blocks[-1]["type"] == "text" and all(b["type"] == "image" for b in blocks[:-1])
    prompt = blocks[-1]["text"]
    inputs = [base64.b64decode(b["data"], validate=True) for b in blocks[:-1]]
    mime = [b["mimeType"] for b in blocks[:-1]]
    paths = []
    emit(id=99, method="session/request_permission",params={"sessionId":native,"options":[]})
    assert receive()["result"]["outcome"]["outcome"] == "cancelled"
else:
    payload = sys.stdin.read()
if provider == "claude":
    assert "--input-format" in args and args[args.index("--input-format")+1] == "stream-json"
    assert args[args.index("--output-format")+1] == "stream-json" and "--verbose" in args
    message = json.loads(payload)
    assert message["type"] == "user" and message["message"]["role"] == "user" and message["parent_tool_use_id"] is None
    blocks = message["message"]["content"]
    prompt = blocks[-1]["text"]
    assert blocks[-1]["type"] == "text" and all(b["type"]=="image" for b in blocks[:-1])
    sources = [b["source"] for b in blocks[:-1]]
    assert all(s["type"] == "base64" for s in sources)
    inputs = [base64.b64decode(s["data"], validate=True) for s in sources]
    mime = [s["media_type"] for s in sources]
    paths = []
    resumed = "--resume" in args and args[args.index("--resume")+1] == native
elif provider != "gemini":
    flag = {"codex":"--image", "opencode2":"--file"}[provider]
    paths = [Path(args[i+1]) for i,a in enumerate(args) if a == flag]
    assert paths and all(p.is_absolute() and (p.stat().st_mode&0o077)==0 for p in paths)
    inputs = [p.read_bytes() for p in paths]
    mime = [{".png":"image/png", ".jpg":"image/jpeg"}[p.suffix] for p in paths]
    prompt = payload
    if provider == "codex":
        assert args[0] == "exec" and args[-1] == "-" and "--json" in args
        resumed = "resume" in args and native in args
    else:
        assert args[:4] == ["run","--standalone","--format","json"]
        resumed = "--session" in args and args[args.index("--session")+1] == opencode

with Path("image-records.jsonl").open("a") as record:
    print(json.dumps({"provider":provider,"prompt":prompt,"resumed":resumed,"mime":mime,
                      "sha":[hashlib.sha256(b).hexdigest() for b in inputs],
                      "paths":list(map(str,paths))}), file=record)
if provider == "gemini":
    update("different" if Path("gemini-wrong-session").exists() else native, "fixture reply")
    emit(id=request["id"], result={"stopReason":"end_turn"})
    sys.exit(0)
if prompt == "hold":
    deadline=time.monotonic()+30
    while not Path("release-provider").is_file() and time.monotonic()<deadline:
        time.sleep(.02)
if provider == "codex":
    events=[{"type":"thread.started","thread_id":native},
            {"type":"item.completed","item":{"type":"agent_message","text":"fixture reply"}},
            {"type":"turn.completed"}]
elif provider == "claude":
    events=[{"type":"result","subtype":"success","is_error":False,"result":"fixture reply","session_id":native}]
else:
    events=[{"type":"text","sessionID":opencode,"part":{"type":"text","id":"prt_image","text":"fixture reply"}},
            {"type":"step_finish","sessionID":opencode,"part":{"type":"step-finish","reason":"stop"}}]
for event in events:
    print(json.dumps(event))
