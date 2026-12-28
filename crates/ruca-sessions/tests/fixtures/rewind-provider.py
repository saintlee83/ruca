#!/usr/bin/env python3
"""Offline Claude with sessions on disk. It answers with the messages it knows of. As Claude, it
writes a message down before it answers, and goes on after one it did not answer with words of its own."""
import datetime
import json
import os
from pathlib import Path
import signal
import sys
import uuid

folder = Path(os.environ.get("CLAUDE_CONFIG_DIR") or Path.home() / ".claude", "projects", "here")
folder.mkdir(parents=True, exist_ok=True)
with open("argv.jsonl", "a", encoding="utf-8") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
if Path("broken").exists():
    sys.exit("Claude could not start")


def option(name):
    return sys.argv[sys.argv.index(name) + 1] if name in sys.argv else None


if option("--input-format") == "stream-json":
    prompt = json.loads(sys.stdin.readline())["message"]["content"][-1]["text"]
else:
    prompt = sys.stdin.read()
session, rows = option("--resume"), []
if session:
    rows = [json.loads(line) for line in open(folder / f"{session}.jsonl", encoding="utf-8")]
at = option("--resume-session-at")
if at:
    ends = [n for n, row in enumerate(rows) if row["uuid"] == at]
    if not ends:
        sys.exit(f"No message found with message.uuid of: {at}")
    rows = rows[:ends[0] + 1]
if session is None or "--fork-session" in sys.argv:
    session = str(uuid.uuid4())
    with open(folder / f"{session}.jsonl", "w", encoding="utf-8") as f:
        f.writelines(json.dumps(row, separators=(",", ":")) + "\n" for row in rows)


def keep(**row):
    at = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"
    row = {"uuid": str(uuid.uuid4()), "parentUuid": rows[-1]["uuid"] if rows else None, "timestamp": at,
           "parent_tool_use_id": None, **row}
    rows.append(row)
    with open(folder / f"{session}.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(row, separators=(",", ":")) + "\n")
    return row


def emit(**value):
    print(json.dumps({"session_id": session, **value}), flush=True)


emit(type="system", subtype="init")
if rows and rows[-1]["type"] == "user":
    keep(type="assistant", message={"content": [{"type": "text", "text": "No response requested."}]})
keep(type="user", said=prompt)
if prompt.startswith("hold"):
    Path(prompt).touch()
    signal.pause()
if prompt == "summarize":
    emit(**keep(type="system", subtype="compact_boundary"))
if prompt.startswith("edit "):
    Path("work.txt").write_text(prompt, encoding="utf-8")
    Path(prompt.split()[1]).write_text("new", encoding="utf-8")
answer = " ".join(row["said"] for row in rows if "said" in row)
emit(**keep(type="assistant", message={"content": [{"type": "text", "text": answer}]}))
# What a subagent says is no place in the conversation.
emit(type="assistant", uuid=str(uuid.uuid4()), parent_tool_use_id="toolu_1", message={"content": []})
if prompt == "wait":
    signal.pause()
emit(type="result", subtype="success", is_error=False, result=answer,
     usage={"input_tokens": 1, "output_tokens": 2})
