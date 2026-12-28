#!/usr/bin/env python3
"""Offline Codex 0.180 with sessions on disk, as `exec --json` and as `app-server`. It answers with
the messages it knows of. As in Codex, a fork's file only names the one it came from."""
import datetime
import json
import os
from pathlib import Path
import secrets
import signal
import sys
import time
import uuid

HOME = Path(os.environ["CODEX_HOME"])
VERSION = Path("version").read_text() if Path("version").exists() else "0.180.0"
if "--version" in sys.argv:
    print(f"codex-cli {VERSION}")
    sys.exit(0)


def note(name, value):
    with open(name, "a", encoding="utf-8") as f:
        f.write(json.dumps(value) + "\n")


def emit(value):
    print(json.dumps(value), flush=True)


note("argv.jsonl", sys.argv[1:])
if Path("broken").exists():
    sys.exit("Codex could not start")


def new_id():
    return str(uuid.UUID(int=(int(time.time() * 1000) << 80) | (7 << 76) | (2 << 62) | secrets.randbits(62)))


def path(thread):
    began = datetime.datetime.fromtimestamp((uuid.UUID(thread).int >> 80) / 1000)
    day = HOME / "sessions" / began.strftime("%Y/%m/%d")
    day.mkdir(parents=True, exist_ok=True)
    return day / f"rollout-{began.strftime('%Y-%m-%dT%H-%M-%S')}-{thread}.jsonl"


def keep(thread, kind, **payload):
    at = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"
    with open(path(thread), "a", encoding="utf-8") as f:
        f.write(json.dumps({"timestamp": at, "type": kind, "payload": payload}, separators=(",", ":")) + "\n")


def history(thread):
    rows = [json.loads(line)["payload"] for line in open(path(thread), encoding="utf-8")]
    base = rows[0].get("history_base")
    return (history(base["thread_id"])[:base["end"]] if base else []) + rows


def start(base=None, model="gpt-5.5"):
    thread = new_id()
    keep(thread, "session_meta", id=thread, history_base=base, model=model)
    return thread


def run(thread, prompt, say):
    turn = new_id()
    keep(thread, "event_msg", type="task_started", turn_id=turn)
    keep(thread, "event_msg", type="item_completed", turn_id=turn,
         item={"type": "UserMessage", "content": [{"type": "text", "text": prompt}]})
    if prompt == "compact":
        keep(thread, "compacted", type="compacted")
    known = []
    for row in history(thread):
        if row.get("type") == "compacted":
            known = [f"[{' '.join(known)}]"]
        elif row.get("item", {}).get("type") == "UserMessage":
            known.append(row["item"]["content"][0]["text"])
    keep(thread, "event_msg", type="item_completed", turn_id=turn,
         item={"type": "AgentMessage", "content": [{"type": "Text", "text": " ".join(known)}]})
    say(" ".join(known))
    if prompt == "wait":
        signal.pause()
    keep(thread, "event_msg", type="task_complete", turn_id=turn)


if "exec" in sys.argv:
    prompt = sys.stdin.read()
    if Path("silent").exists():
        sys.exit("Codex lost its way")
    thread = sys.argv[-2] if "resume" in sys.argv else start()
    if not path(thread).exists():
        sys.exit("no rollout found")
    emit({"type": "thread.started", "thread_id": thread})
    run(thread, prompt, lambda text: emit(
        {"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": text}}))
    emit({"type": "turn.completed", "usage": {"input_tokens": 1, "output_tokens": 2}})
    sys.exit(0)


def fork(params):
    if Path("no-fork").exists():
        return None, "the disk is full"
    if Path("goes-on").exists():
        keep(params["threadId"], "response_item")
    rows = history(params["threadId"])
    starts = {row["turn_id"]: n for n, row in enumerate(rows) if row.get("type") == "task_started"}
    end = len(rows)
    if turn := params.get("lastTurnId"):
        if turn not in starts:
            return None, f"turn not found: {turn}"
        if not any(row.get("type") == "task_complete" and row["turn_id"] == turn for row in rows):
            return None, f"lastTurnId '{turn}' identifies an in-progress turn"
        end = min((n for n in starts.values() if n > starts[turn]), default=end)
    elif turn := params.get("beforeTurnId"):
        end = starts[turn]
    own = open(path(params["threadId"]), "rb").readlines()
    taken = own[:max(end - len(rows) + len(own), 0)]
    base = {"thread_id": params["threadId"], "end": end, "end_byte_offset": len(b"".join(taken))}
    return start(base, params["model"]), None


for line in sys.stdin:
    said = json.loads(line)
    method, params = said["method"], said.get("params")
    if method == "initialized":
        continue
    note("asked.jsonl", [method, params])
    result, error = {}, None
    if method == "initialize":
        result = {"userAgent": f"ruca/{VERSION} (test) (ruca; 1)"}
    elif method == "thread/read":
        result = {"thread": {"id": params["threadId"], "model": history(params["threadId"])[-1].get(
            "model", "gpt-5.5"), "modelProvider": "openai", "reasoningEffort": "high"}}
    elif method == "thread/fork":
        thread, error = fork(params)
        result = {"thread": {"id": thread}}
    elif method in ("thread/start", "thread/resume"):
        thread = params.get("threadId") or start()
        kind = {"read-only": "readOnly", "workspace-write": "workspaceWrite",
                "danger-full-access": "dangerFullAccess"}[params["sandbox"]]
        result = {"thread": {"id": thread}, "approvalPolicy": params["approvalPolicy"], "approvalsReviewer": "user",
                  "sandbox": {"type": kind}}
    elif method == "turn/start":
        result = {"turn": {"id": "t"}}
    emit({"id": said["id"], "error": {"code": -32600, "message": error}} if error
         else {"id": said["id"], "result": result})
    if method == "turn/start":
        def tell(kind, **more):
            emit({"method": kind, "params": {"threadId": params["threadId"], "turnId": "t", **more}})
        tell("turn/started", turn={"id": "t"})
        run(params["threadId"], params["input"][-1]["text"], lambda text: tell(
            "item/completed", item={"type": "agentMessage", "id": "m", "text": text}))
        tell("turn/completed", turn={"id": "t", "status": "completed"})
