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
        # Before 0.68.0 it goes on telling the old messages.
        update(native, "replayed late")
    else:
        assert session["method"] == "session/new"
        emit(id=session["id"], result={"sessionId":native})
    request = receive()
    while request["method"].startswith("_"):
        emit(id=request["id"], error={"code":-32601,"message":"Method not found"})
        request = receive()
    assert request["method"] == "session/prompt" and request["params"]["sessionId"] == native
    blocks = request["params"]["prompt"]
    assert blocks[-1]["type"] == "text" and all(b["type"] == "image" for b in blocks[:-1])
    prompt = blocks[-1]["text"]
    inputs = [base64.b64decode(b["data"], validate=True) for b in blocks[:-1]]
    mime = [b["mimeType"] for b in blocks[:-1]]
    paths = []
    if prompt.startswith("approval:"):
        # No tool is ever executed. Exercise the real ACP pipe, including server
        # request IDs reused by a new process when this conversation resumes.
        options = [
            {"optionId":"once","kind":"allow_once","name":"Allow once"},
            {"optionId":"always","kind":"allow_always","name":"Always allow"},
            {"optionId":"reject","kind":"reject_once","name":"Reject"},
            {"optionId":"never","kind":"reject_always","name":"Never allow"},
        ]
        tool = {"toolCallId":"fixture-1","title":"Inspect the fixture note","kind":"read",
                "rawInput":{"private":"DO_NOT_EXPOSE_TOOL_INPUT"}}
        def ask(identifier, session_id):
            emit(id=identifier, method="session/request_permission",
                 params={"sessionId":session_id,"toolCall":tool,"options":options})
        def answer(identifier):
            reply = receive()
            assert reply["id"] == identifier, reply
            return reply["result"]["outcome"]
        ask("foreign", "different")
        assert answer("foreign") == {"outcome":"cancelled"}
        ask(99, native)
        if prompt == "approval:progress":
            import select
            deadline = time.monotonic() + 15
            while not select.select([sys.stdin], [], [], .015)[0]:
                assert time.monotonic() < deadline, "Approval starved by progress"
                emit(method="session/update", params={"sessionId":native, "update":{
                    "sessionUpdate":"tool_call_update","toolCallId":"fixture-1","status":"pending"}})
        if prompt == "approval:flood":
            import select
            # Keep the reader's single slot full during selection and its
            # SQLite checks. Real text updates must survive alongside progress.
            progress = json.dumps({"jsonrpc":"2.0","method":"session/update",
                "params":{"sessionId":native,"update":{"sessionUpdate":"tool_call_update",
                "toolCallId":"fixture-1","status":"pending"}}}) + "\n"
            batch = progress * 128
            deadline = time.monotonic() + 8
            count = 0
            while not select.select([sys.stdin], [], [], 0)[0]:
                assert time.monotonic() < deadline, "Approval starved by queued progress"
                sys.stdout.write(batch)
                update(native, "+")
                count += 1
                if count == 1:
                    Path("progress-ready").touch()
            Path("progress-count").write_text(str(count))
        if prompt in ("approval:withdraw", "approval:disconnect", "approval:final"):
            deadline = time.monotonic() + 20
            while not Path("release-approval").exists() and time.monotonic() < deadline:
                time.sleep(.01)
            update(native, "last update")
            if prompt == "approval:disconnect":
                sys.exit(0)
            if prompt == "approval:final":
                emit(id=request["id"], result={"stopReason":"end_turn"})
                assert sys.stdin.read() == "", "Permission sent after final result"
                sys.exit(0)
            emit(method="$/cancel_request", params={"requestId":99})
        decision = answer(99)
        with Path("decisions.jsonl").open("a") as record:
            print(json.dumps(decision), file=record)
    # The next response must belong to this malformed request, never a second
    # delivery of the preceding selection.
    emit(id=100, method="session/request_permission",params={"sessionId":native,"options":[]})
    declined = receive()
    assert declined["id"] == 100 and declined["result"]["outcome"]["outcome"] == "cancelled"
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
    # The frames of Gemini CLI around one of its tools, and one that says nothing.
    tool = {"toolCallId":"read-1","title":"note.txt","kind":"read","locations":[{"path":"/w/note.txt"}]}
    for frame in [{"sessionUpdate":"tool_call","status":"in_progress","content":[],**tool},
                  {"sessionUpdate":"tool_call_update","toolCallId":7,"status":"completed","content":3},
                  {"sessionUpdate":"tool_call_update","status":"completed",**tool,
                   "content":[{"type":"content","content":{"type":"text","text":"Read 3 lines"}}]},
                  {"sessionUpdate":"usage_update","used":1200,"size":1048576}]:
        emit(method="session/update",params={"sessionId":native,"update":frame})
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
