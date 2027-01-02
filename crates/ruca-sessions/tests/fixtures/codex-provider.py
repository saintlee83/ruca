#!/usr/bin/env python3
"""Offline Codex 0.180, as `exec --json` and as `app-server`. It runs nothing; it records the replies."""
from datetime import datetime
import json
import os
from pathlib import Path
import signal
import sys
import time

THREAD = "01a2a54d-0fdc-7303-a8c5-720a6d808d1e"
HELPER = "01a2a54d-0fdc-7303-a8c5-720a6d808d1f"


def emit(value):
    print(json.dumps(value, ensure_ascii=False, separators=(",", ":")), flush=True)


def note(name, value):
    with open(name, "a", encoding="utf-8") as f:
        f.write(json.dumps(value) + "\n")


def setting(name, default):
    return Path(name).read_text().strip() if Path(name).exists() else default


if "app-server" not in sys.argv:
    prompt = sys.stdin.read()
    if "resume" in sys.argv and "--sandbox" in sys.argv[sys.argv.index("resume"):]:
        sys.exit("error: unexpected argument '--sandbox' found")
    note("ran", ["exec", prompt, sys.argv[1:]])
    emit({"type": "thread.started", "thread_id": THREAD})
    while prompt == "steer-exec" and not Path("queued").exists():
        time.sleep(0.01)
    emit({"type": "item.completed", "item": {"id": "item_1", "type": "mcp_tool_call", "server": "docs",
          "tool": "search", "status": "completed"}})
    emit({"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": "nobody to ask"}})
    emit({"type": "turn.completed", "usage": {"input_tokens": 1, "output_tokens": 2}})
    sys.exit(0)


def receive():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def request(method):
    said = receive()
    assert said["method"] == method, said
    return said


hello = request("initialize")
assert hello["params"]["capabilities"]["experimentalApi"] is True
emit({"id": hello["id"], "result": {"userAgent": f"ruca/{setting('version', '0.180.0')} (test) (ruca; 1)"}})
assert receive() == {"method": "initialized"}
opening = receive()
if opening["method"] == "account/read":
    signed = setting("login", "chatgpt")
    emit({"id": opening["id"], "result": {
        "account": {"type": signed} if signed != "none" else None, "requiresOpenaiAuth": True}})
    opening = receive()
if opening["method"] == "skills/extraRoots/set":
    note("started", opening["params"])
    if Path("no-roots").exists():
        emit({"id": opening["id"], "error": {"code": -32601, "message": "unsupported"}})
        sys.exit(0)
    emit({"id": opening["id"], "result": {}})
    opening = receive()
given = opening["params"]
# Told a folder, the real one marks a new thread's project as trusted.
assert ("cwd" in given) == (opening["method"] == "thread/resume"), given
note("opened", opening)
if Path("silent").exists():
    sys.exit(1)
if Path("log").exists():
    # What RUST_LOG brings before the thread is open.
    sys.stderr.write("INFO a line of the log\n" * 20000)
    sys.stderr.flush()
if Path("warns").exists():
    # As Codex 0.180.0 warns of its configuration, before and after there is a thread.
    ignored = "Codex is ignoring 1 unrecognized configuration setting.\n  user (/x/config.toml): `y` is ignored."
    emit({"method": "configWarning", "params": {"summary": ignored, "details": None}})
    emit({"method": "deprecationNotice", "params": {"summary": "`old` is deprecated.", "details": "Use `new`."}})
    emit({"method": "warning", "params": {"threadId": HELPER, "message": "of another thread"}})
emit({"method": "thread/started", "params": {"thread": {"id": THREAD}}})
emit({"method": "mcpServer/startupStatus/updated", "params": {
    "threadId": THREAD, "name": "early", "status": "ready", "error": None, "failureReason": None}})
emit({"id": opening["id"], "result": {
    "thread": {"id": THREAD}, "approvalPolicy": setting("policy", given["approvalPolicy"]),
    "approvalsReviewer": setting("reviewer", "user"),
    "sandbox": {"type": {"read-only": "readOnly", "workspace-write": "workspaceWrite",
                         "danger-full-access": "dangerFullAccess"}[given.get("sandbox","read-only")]}}})
start = request("turn/start")
note("ran", ["server", start["params"]])
mode = start["params"]["input"][-1]["text"]
if mode == "goal-before":
    # With a goal from before, a turn for it can begin and end first.
    for method, status in (("turn/started", "inProgress"), ("turn/completed", "completed")):
        for item in ({"type": "agentMessage", "id": f"g-{status}", "text": "for the goal"},
                     {"type": "webSearch", "id": f"w-{status}", "query": "for the goal"}):
            emit({"method": "item/completed", "params": {
                "threadId": THREAD, "turnId": "g", "item": item}})
        emit({"method": "turn/plan/updated", "params": {
            "threadId": THREAD, "turnId": "g", "plan": [{"step": "for the goal", "status": "pending"}]}})
        emit({"method": method, "params": {"threadId": THREAD, "turn": {
            "id": "g", "rootTurnId": "g", "status": status, "error": None}}})
if mode == "early-end":
    # The answer to the start can come after all of a turn that is short.
    params = {"threadId": THREAD, "turnId": "t"}
    emit({"method": "model/rerouted", "params": {**params, "fromModel": "a", "toModel": "b"}})
    emit({"method": "item/completed", "params": {
        **params, "item": {"type": "agentMessage", "id": "m", "text": "done"}}})
    emit({"method": "turn/completed", "params": {**params, "turn": {
        "id": "t", "rootTurnId": "t", "status": "completed", "error": None}}})
    emit({"id": start["id"], "result": {"turn": {"id": "t"}}})
    receive()
if mode == "refused start":
    emit({"id": start["id"], "error": {"code": -32600, "message": "The model is gone"}})
    receive()
emit({"id": start["id"], "result": {"turn": {"id": "t"}}})
print("a hook printed this", flush=True)


def tell(method, thread=THREAD, **params):
    emit({"method": method, "params": {"threadId": thread, "turnId": "t", **params}})


def ask(number, method, thread=THREAD, **params):
    emit({"id": number, "method": method, "params": {
        "threadId": thread, "turnId": "t", "itemId": f"call_{number}", "startedAtMs": 1, **params}})


def reply():
    said = receive()
    note("replies", said)
    tell("serverRequest/resolved", requestId=said["id"])
    return said.get("result")


def steered(refused=None):
    """The next message the user sends into the turn."""
    said = request("turn/steer")
    given = said["params"]
    assert (given["threadId"], given["expectedTurnId"]) == (THREAD, "t"), given
    pictures = [Path(part["path"]).stat().st_size for part in given["input"][:-1]]
    note("steered", [*pictures, given["input"][-1]["text"]])
    answer = {"error": {"code": -32600, "message": refused}} if refused else {"result": {"turnId": "t"}}
    emit({"id": said["id"], **answer})
    return given["clientUserMessageId"], given["input"]


def read(message=None, content=()):
    for method in ("item/started", "item/completed"):
        tell(method, item={"type": "userMessage", "id": f"u-{message}", "clientId": message, "content": content})


def server(name, status, error=None, thread=THREAD):
    tell("mcpServer/startupStatus/updated", thread, name=name, status=status, error=error, failureReason=None)


for name in ("docs", "locked", "slow"):
    server(name, "starting")
server("docs", "ready")
server("locked", "failed", "The locked MCP server is not logged in. Run `codex mcp login locked`.")
server("helper's", "ready", thread=HELPER)


def finish(status="completed", error=None):
    tell("thread/tokenUsage/updated", tokenUsage={"total": {
        "inputTokens": 30, "cachedInputTokens": 20, "outputTokens": 7, "reasoningOutputTokens": 3}})
    tell("item/completed", item={"type": "agentMessage", "id": "m", "text": "done"})
    tell("turn/completed", turn={"id": "t", "status": status, "error": error})
    # The server stays until its input ends.
    if sys.stdin.readline():
        note("late", True)


def picture():
    """As Codex 0.180.0 tells of a picture it made and one it opened, and of its helper's."""
    made = {"type": "imageGeneration", "id": "call_0", "failure": None}
    done = {**made, "status": "completed", "result": Path("made.b64").read_text(), "savedPath": "/codex/call_0.png"}
    tell("item/started", item={**made, "status": "in_progress", "result": ""})
    while not Path("drawn").exists():
        time.sleep(0.01)
    tell("item/completed", item=done)
    for method in ("item/started", "item/completed"):
        tell(method, item={"type": "imageView", "id": "call_1", "path": "/work/a b.png"})
    spawn("call_2", "Draw", "completed", HELPER)
    tell("item/completed", HELPER, item={**done, "id": "call_3"})


def compact():
    """A compaction as the app-server and the session file tell of it, and a helper's own."""
    item = {"type": "contextCompaction", "id": "c1"}
    for method in ("item/started", "item/completed"):
        tell(method, HELPER, item={**item, "id": "c0"})
    tell("item/started", item=item)
    while not Path("summed").exists():
        time.sleep(0.01)
    # The thread's id says when it began.
    began = datetime.fromtimestamp(int(THREAD.replace("-", "")[:12], 16) / 1000)
    day = Path(os.environ["CODEX_HOME"], "sessions", f"{began:%Y/%m/%d}")
    day.mkdir(parents=True)
    with open(day / f"rollout-{began:%Y-%m-%dT%H-%M-%S}-{THREAD}.jsonl", "w", encoding="utf-8") as f:
        for used, spent in ((230000, 230000), (231000, 461000), (9800, 461000)):
            f.write(json.dumps({"type": "event_msg", "payload": {"type": "token_count", "info": {
                "total_token_usage": {"total_tokens": spent}, "last_token_usage": {"total_tokens": used},
                "model_context_window": 258400}}}) + "\n")
        f.write(json.dumps({"type": "event_msg", "payload": {
            "type": "item_completed", "item": {"type": "ContextCompaction", "id": "c1"}}}) + "\n")
    tell("item/completed", item=item)
    while not Path("go").exists():
        time.sleep(0.01)


def spawn(id, prompt, status, helper=None, thread=THREAD):
    tell("item/completed" if helper else "item/started", thread, item={
        "type": "collabAgentToolCall", "id": id, "tool": "spawnAgent", "status": status, "prompt": prompt,
        "receiverThreadIds": [helper] if helper else [],
        "agentsStates": {helper: {"status": "pendingInit", "message": None}} if helper else {}})


def work(thread, name, total):
    """What a subagent's thread tells: its turn, its prompt, its words, a command and the tokens."""
    tell("turn/started", thread, turn={"id": f"t-{name}"})
    said = {"type": "agentMessage", "id": f"m-{name}", "text": f"{name} first"}
    ran = {"type": "commandExecution", "id": f"c-{name}", "command": f"make {name}"}
    for method in ("item/started", "item/completed"):
        tell(method, thread, item={"type": "userMessage", "id": f"u-{name}", "content": []})
        tell(method, thread, item=said)
    tell("item/started", thread, item={**ran, "status": "inProgress"})
    tell("item/completed", thread, item={**ran, "status": "completed", "exitCode": 0, "aggregatedOutput": "ok"})
    for tokens in (total - 10, total):
        tell("thread/tokenUsage/updated", thread, tokenUsage={"total": {"totalTokens": tokens}})


def ended(thread, name, status, reply=None):
    items = [{"type": "agentMessage", "id": f"r-{name}", "text": reply}] if reply else []
    for item in items:
        tell("item/completed", thread, item=item)
    tell("turn/completed", thread, turn={"id": f"t-{name}", "status": status, "error": None, "items": items})


def agents():
    """Two subagents at once, one with another inside, one that asks. Recorded from 0.180.0."""
    asker, inner = HELPER[:-1] + "a", HELPER[:-1] + "b"
    spawn("s1", "Look well", "inProgress")
    # The first of what it does can come before its id is told.
    work(HELPER, "helper", 220)
    for method in ("item/started", "item/completed"):
        tell(method, HELPER, item={"type": "subAgentActivity", "id": "s3", "kind": "started",
                                   "agentThreadId": inner, "agentPath": "/root/helper/dig"})
    work(inner, "inner", 110)
    spawn("s1", "Look well", "completed", HELPER)
    ended(inner, "inner", "completed", "Dug")
    spawn("s2", "Fetch", "inProgress")
    spawn("s2", "Fetch", "completed", asker)
    tell("turn/started", asker, turn={"id": "t-asker"})
    curl = {"type": "commandExecution", "id": "call_0", "command": "curl a.test"}
    tell("item/started", asker, item={**curl, "status": "inProgress"})
    ask(0, COMMAND, asker, **command)
    for refused in (True, False):
        stop, clean = request("turn/interrupt"), request("thread/backgroundTerminals/clean")
        assert stop["params"] == {"threadId": asker, "turnId": "t-asker"}, stop
        assert clean["params"] == {"threadId": asker}, clean
        emit({"id": clean["id"], "result": {}})
        if refused:
            emit({"id": stop["id"], "error": {"code": -32600, "message": "busy"}})
    tell("item/completed", asker, item={**curl, "status": "declined"})
    emit({"id": stop["id"], "result": {}})
    ended(asker, "asker", "interrupted")
    tell("serverRequest/resolved", asker, requestId=0)
    while not Path("go").exists():
        time.sleep(0.01)
    ended(HELPER, "helper", "completed", "Seen")
    tell("item/completed", item={
        "type": "collabAgentToolCall", "id": "w", "tool": "wait", "status": "completed", "prompt": None,
        "receiverThreadIds": [HELPER], "agentsStates": {HELPER: {"status": "completed", "message": "Seen"}}})


COMMAND = "item/commandExecution/requestApproval"
FILES = "item/fileChange/requestApproval"
command = {"kind": "command", "command": "/bin/zsh -lc 'echo \u202ehi'", "cwd": "/work",
           "environmentId": "local", "reason": "Needs to write",
           "proposedExecpolicyAmendment": ["echo"], "availableDecisions": ["accept", "cancel"]}
tell("turn/started", turn={"id": "t"})
read()
if mode.startswith("async-"):
    card = {"type": "agentMessage", "id": "unique-question", "delivery": "async",
            "text": "Which one?", "questions": [{"title": "Which one?", "options": ["A", "B"]},
                                                {"title": "Why?"}]}
    tell("item/started", item=card)
    tell("item/agentMessage/delta", itemId=card["id"], delta=json.dumps(card))
    tell("item/completed", thread=HELPER, item=card)
    tell("item/completed", turnId="foreign-turn", item=card)
    tell("item/completed", item={**card, "id": "", "text": "no id"})
    tell("item/completed", item={**card, "id": "empty", "questions": []})
    tell("item/completed", item={"type": "agentMessage", "id": "prose", "text": json.dumps(card)})
    tell("item/completed", item={"type": "commandExecution", "id": "notes",
                                 "command": "fake", "status": "completed",
                                 "aggregatedOutput": json.dumps(card)})
    if mode == "async-failed":
        finish("failed", {"message": "Test delivery failed"})
    elif mode != "async-no-question":
        tell("item/completed", item=card)
        if mode == "async-steer":
            message, content = steered()
            read(message, content)
        if mode == "async-change":
            tell("item/completed", item={**card, "id": "last", "questions": [{"title": "New?"}]})
        # A duplicate, including one after a newer question, cannot reopen it.
        tell("item/completed", item=card)
elif mode == "command":
    item = {"type": "commandExecution", "id": "call_0", "command": command["command"]}
    tell("item/started", item={**item, "status": "inProgress"})
    ask(0, COMMAND, **command, additionalPermissions={
        "network": {"enabled": True},
        "fileSystem": {"read": None, "write": ["/etc"], "entries": [
            {"path": {"type": "path", "path": "/etc"}, "access": "write"}]}})
    accepted = reply() == {"decision": "accept"}
    tell("item/completed", item={**item, "status": "completed" if accepted else "declined",
                                 "exitCode": 0 if accepted else None, "aggregatedOutput": "hi"})
elif mode == "files":
    changes = [{"path": "/work/a", "kind": {"type": "add"}, "diff": "one\n"},
               {"path": "/work/b", "kind": {"type": "update", "move_path": "/work/c"}, "diff": "@@\n-x\n+y\n"}]
    tell("item/started", thread=HELPER, item={
        "type": "fileChange", "id": "call_0", "changes": changes, "status": "inProgress"})
    ask(0, FILES, thread=HELPER, reason=None, grantRoot=None)
    reply()
elif mode == "more":
    ask("p", "item/permissions/requestApproval", cwd="/work", reason="Fetch",
        permissions={"network": {"enabled": True}, "fileSystem": None})
    reply()
    choices = [{"label": "A", "description": "first"}, {"label": "B", "description": ""}]
    ask("q", "item/tool/requestUserInput", isBlocking=False, questions=[
        {"id": "one", "header": "H", "question": "Which?", "isOther": True, "isSecret": False, "options": choices},
        {"id": "two", "header": "H", "question": "Why?", "isOther": True, "isSecret": False, "options": None}])
    reply()
elif mode.startswith("mcp"):
    call = {"type": "mcpToolCall", "server": "docs", "tool": "wipe", "arguments": {"path": "/a"}}
    schema = {"type": "object", "properties": {"token": {"type": "string", "minLength": 3},
              "sure": {"type": "boolean", "default": True}}, "required": ["token"]}
    asked = {"serverName": "docs", "environmentId": None, "mode": "form", "_meta": None, "message": "Name?"}
    tell("item/started", item={**call, "id": "call_a", "status": "inProgress"})
    if mode == "mcp":
        about = {"codex_approval_kind": "mcp_tool_call", "persist": ["session", "always"], "tool_name": "wipe",
                 "tool_description": "Wipes a folder", "tool_params": call["arguments"]}
        none = {"type": "object", "properties": {}}
        # The last one claims to be Codex's, for a call that Codex did not announce.
        for number, more in enumerate((
                {"requestedSchema": schema},
                {"mode": "url", "message": "Sign in", "url": "https://a.example/x", "elicitationId": "e"},
                {"_meta": about, "requestedSchema": none},
                {"_meta": about, "requestedSchema": none},
                {"_meta": {**about, "tool_name": "read"}, "requestedSchema": none})):
            ask(number, "mcpServer/elicitation/request", **{**asked, **more})
            reply()
    else:
        # Codex says nothing when the server takes back what it asked.
        ask(0, "mcpServer/elicitation/request", **asked, requestedSchema=schema)
        while not Path("withdraw").exists():
            time.sleep(0.01)
    tell("item/completed", item={**call, "id": "call_a", "status": "completed"})
    while mode != "mcp" and not Path("gone").exists():
        time.sleep(0.01)
elif mode == "refused":
    ask(1, FILES, reason=None, grantRoot=None)
    ask(2, "item/tool/requestUserInput", questions=[
        {"id": "s", "question": "Password?", "isSecret": True, "options": None}])
    ask(3, "mcpServer/elicitation/request", mode="form", message="Name?")
    ask(4, "later/kind", power="all")
    for _ in range(4):
        reply()
elif mode == "agents":
    agents()
elif mode == "compact":
    compact()
elif mode == "picture":
    picture()
elif mode == "notices":
    def hooked(event, status, kind, text, **of):
        tell("hook/completed", **of, run={"eventName": event, "status": status, "entries": [{"kind": kind, "text": text}]})
    if Path("warns").exists():
        tell("warning", message=ignored)
    hooked("userPromptSubmit", "failed", "error", "hook exited with code 1")
    hooked("userPromptSubmit", "blocked", "feedback", "of a helper", thread=HELPER)
    hooked("userPromptSubmit", "blocked", "feedback", "of an older turn", turnId="g")
    tell("item/completed", item={"type": "webSearch", "id": "w1", "query": "one"})
    tell("model/rerouted", fromModel="gpt-5.6", toModel="gpt-5.2", reason="highRiskCyberActivity")
    tell("item/completed", item={"type": "webSearch", "id": "w2", "query": "two"})
elif mode == "held":
    # As Codex 0.180.0 ends the turn of a message that a hook kept from the model.
    tell("hook/completed", run={"eventName": "userPromptSubmit", "status": "blocked", "entries": [
        {"kind": "feedback", "text": "You've hit your usage limit of deploys. Try again at 3pm."}]})
    tell("turn/completed", turn={"id": "t", "status": "completed", "error": None})
    sys.exit(0 if not sys.stdin.readline() else 1)
elif mode == "retry":
    # As Codex 0.180.0 tells that a request was refused, also one of its helper's.
    refused = {"message": "Reconnecting... 2/5", "additionalDetails": "last status: 429 Too Many Requests",
               "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 429}}}
    tell("error", error=refused, willRetry=True)
    tell("error", HELPER, error={**refused, "message": "Reconnecting... 5/5"}, willRetry=True)
    while not Path("again").exists():
        time.sleep(0.01)
    tell("item/started", item={"type": "reasoning", "id": "r", "summary": []})
    while not Path("go").exists():
        time.sleep(0.01)
elif mode in ("stop", "crash", "withdrawn"):
    ask(0, COMMAND, **command)
    if mode == "crash":
        while not Path("asked").exists():
            pass
        os.kill(os.getpid(), signal.SIGKILL)
    while mode == "stop" or not Path("withdraw").exists():
        signal.pause() if mode == "stop" else None
    tell("serverRequest/resolved", requestId=0)
elif mode == "worker":
    ask(0, COMMAND, **command)
    while not Path("asked").exists():
        pass
    os.kill(os.getppid(), signal.SIGKILL)
    note("replies", receive())
elif mode == "steer-tool":
    item = {"type": "commandExecution", "id": "call_0", "command": "make"}
    tell("item/started", item={**item, "status": "inProgress"})
    first, second = steered(), steered()
    tell("item/completed", item={**item, "status": "completed", "exitCode": 0, "aggregatedOutput": ""})
    read(*first)
    read(*second)
elif mode == "steer-late":
    tell("item/completed", item={"type": "agentMessage", "id": "f", "text": "first"})
    late = steered()
    ask(0, COMMAND, **command)
    reply()
    read(*late)
elif mode in ("instead", "instead-last"):
    ask(0, COMMAND, **command)
    said = [steered() for _ in range(1 if mode == "instead" else 4)]
    reply()
    for message in said:
        read(*message)
elif mode == "steer-refused":
    steered("cannot steer a compact turn")
    read(*steered())
elif mode == "steer-unread":
    steered()
elif mode == "steer-failed":
    steered()
    finish("failed", {"message": "The model is gone"})
elif mode == "steer-crash":
    steered()
    os.kill(os.getpid(), signal.SIGKILL)
elif mode == "steer-stop":
    note("pid", os.getpid())
    steered()
    signal.pause()
elif mode.startswith("goal"):
    # As Codex 0.180.0 works at a goal: the next turn begins by itself, until the goal is done.
    def goal(turn, status):
        tell("thread/goal/updated", turnId=turn, goal={"status": status})

    goal("t", "active")
    if mode == "goal-before":
        # The last of the older turn can come after the answer.
        tell("item/completed", turnId="g", item={"type": "agentMessage", "id": "g", "text": "late"})
    said = {"type": "agentMessage", "id": "m0", "text": "first"}
    tell("item/completed", item=said)
    tell("turn/completed", turn={"id": "t", "status": "completed", "error": None})
    tell("turn/started", turn={"id": "t2", "rootTurnId": "g" if mode in ("goal-old", "goal-before") else "t"})
    if mode == "goal-crash":
        sys.exit(0)
    if mode == "goal":
        tell("item/completed", turnId="t2", item={**said, "id": "m1", "text": "second"})
        goal("t2", "complete")
        tell("turn/completed", turn={"id": "t2", "status": "completed", "error": None})
    if sys.stdin.readline():
        note("late", True)
    sys.exit(0)
elif mode == "live":
    ran = {"type": "commandExecution", "id": "call_0", "command": "make"}
    tell("item/started", item={**ran, "status": "inProgress"})
    tell("item/commandExecution/outputDelta", itemId="call_0", delta="built a\n")
    tell("item/started", item={"type": "agentMessage", "id": "m1", "text": ""})
    tell("item/agentMessage/delta", itemId="m1", delta="Building **i")
    # An older turn, which worked at a goal, can still say something.
    tell("item/agentMessage/delta", turnId="g", itemId="g", delta="for the goal")
    while not Path("go").exists():
        time.sleep(0.01)
    tell("item/agentMessage/delta", itemId="m1", delta="t**")
    tell("item/completed", item={"type": "agentMessage", "id": "m1", "text": "Building **it**"})
    tell("item/completed", item={**ran, "status": "completed", "exitCode": 0,
                                 "aggregatedOutput": "built a\nbuilt b\n"})
elif mode == "edit":
    changes = [{"path": "/work/a", "kind": {"type": "add"}, "diff": "one\n"},
               {"path": "/work/b", "kind": {"type": "update", "move_path": "/work/c"},
                "diff": "@@ -1,2 +1,2 @@\n x\n-y\n+z\n\n\nMoved to: /work/c"}]
    for method, status in (("item/started", "inProgress"), ("item/completed", "completed")):
        tell(method, item={"type": "fileChange", "id": "e", "changes": changes, "status": status})
elif mode == "huge":
    # All of a deleted file comes in one line, twice.
    gone = [{"path": "/work/big", "kind": {"type": "delete"}, "diff": "0123456\n" * (5 << 20)}]
    kept = [{"path": "/work/a", "kind": {"type": "add"}, "diff": "one\n"}]
    for id, changes in (("e0", gone), ("e1", kept)):
        for method, status in (("item/started", "inProgress"), ("item/completed", "completed")):
            tell(method, item={"type": "fileChange", "id": id, "changes": changes, "status": status})
elif mode == "reviewed":
    tell("item/autoApprovalReview/started", review={})
elif mode == "limit":
    finish("failed", {"message": "You've hit your usage limit. Try again later."})
elif mode == "unauthorized":
    finish("failed", {"message": "Please sign in again.", "codexErrorInfo": "unauthorized"})
elif mode == "broken":
    print('{"id": 1, "method"', flush=True)
finish()
