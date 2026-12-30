#!/usr/bin/env python3
"""Offline OpenCode 1 and 2 with their databases. Both copies have new IDs and the old times."""
import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import queue
import sqlite3
import sys
import threading
import time

version = Path("version").read_text() if Path("version").exists() else "1.19.6"
second = version.startswith("2.")
if sys.argv[1:] == ["--version"]:
    print(version)
    sys.exit()
with open("argv.jsonl", "a", encoding="utf-8") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
if Path("broken").exists():
    sys.exit("OpenCode could not start")
data = Path(os.environ["XDG_DATA_HOME"], "opencode")
data.mkdir(parents=True, exist_ok=True)
events = queue.Queue()


def run(sql, *values):
    db = sqlite3.connect(data / "opencode.db", isolation_level=None, timeout=30)
    db.execute("PRAGMA journal_mode=WAL")
    if second:
        db.execute("CREATE TABLE IF NOT EXISTS session_v2(id TEXT PRIMARY KEY)")
        db.execute("CREATE TABLE IF NOT EXISTS session_message"
                   "(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,seq INTEGER,time_created INTEGER,data TEXT)")
    else:
        db.execute("CREATE TABLE IF NOT EXISTS message"
                   "(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,data TEXT)")
    rows = db.execute(sql, values).fetchall()
    db.close()
    return rows


def new(kind):
    return f"{kind}_{time.time_ns():020d}"


def rows(session):
    if second:
        return run("SELECT id,time_created,data FROM session_message WHERE session_id=? ORDER BY seq", session)
    return run("SELECT id,time_created,data FROM message WHERE session_id=? ORDER BY time_created,id", session)


def add(session, at=None, data=None, **more):
    at = at or time.time_ns() // 1000000
    data = data or json.dumps(more)
    if second:
        run("INSERT OR IGNORE INTO session_v2 VALUES(?)", session)
        seq = len(rows(session)) + 1
        run("INSERT INTO session_message VALUES(?,?,?,?,?,?)",
            new("msg"), session, json.loads(data)["role"], seq, at, data)
    else:
        run("INSERT INTO message VALUES(?,?,?,?)", new("msg"), session, at, data)


def answer(session, prompt):
    """What the model says, and None if it gives an error."""
    add(session, role="user", text=prompt)
    if prompt.startswith("hold"):
        Path(prompt).touch()
        time.sleep(600)
    if prompt == "fail":
        return None
    said = []
    for _, _, row in rows(session):
        row = json.loads(row)
        if row["role"] == "summary":
            said = [f"[{' '.join(said)}]"]
        elif row["role"] == "user":
            said.append(row["text"])
    if prompt == "summarize":
        add(session, role="summary")
    add(session, role="assistant", text=" ".join(said))
    return " ".join(said)


def parts(session, text):
    of = {"messageID": "msg_1", "sessionID": session}
    yield {"id": "prt_1", "type": "step-start", **of}
    yield {"id": "prt_2", "type": "text", "text": text, "time": {"start": 1, "end": 2}, **of}
    yield {"id": "prt_3", "type": "step-finish", "reason": "stop", "tokens": {"input": 1, "output": 2}, **of}


class Server(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, status, value=None):
        body = b"" if value is None else json.dumps(value).encode()
        self.send_response(status)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        while True:
            self.wfile.write(b"data: " + json.dumps(events.get()).encode() + b"\n\n")
            self.wfile.flush()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        _, _, id, what = (self.path + "//").split("/")[:4]
        if not id:
            return self.answer(200, {"id": new("ses")})
        if what == "prompt_async":
            self.answer(204)
            threading.Thread(target=turn, args=[id, body["parts"][-1]["text"]], daemon=True).start()
        elif what == "abort":
            self.answer(200, True)
        elif what == "fork":
            with open("forks.jsonl", "a", encoding="utf-8") as f:
                f.write(json.dumps([id, body]) + "\n")
            all = rows(id)
            if Path("no-fork").exists():
                return self.answer(500, {"data": {"message": "the disk is full"}})
            if not all:
                return self.answer(404, {"data": {"message": f"Session not found: {id}"}})
            ids = [row[0] for row in all]
            until = body.get("messageID")
            if until in ids and not Path("lost").exists():
                all = all[:ids.index(until)]
            copy = new("ses")
            for _, at, data in all:
                add(copy, at, data)
            self.answer(200, {"id": copy, "title": "A chat (fork #1)"})


def tell(session, kind, **more):
    events.put({"type": kind, "properties": {"sessionID": session, **more}})


def turn(session, prompt):
    tell(session, "session.status", status={"type": "busy"})
    text = answer(session, prompt)
    if text is None:
        tell(session, "session.error", error={"name": "APIError", "data": {"message": "No quota left"}})
    else:
        for part in parts(session, text):
            tell(session, "message.part.updated", part=part)
    tell(session, "session.idle")


def api():
    assert second and sys.argv[2] == "--standalone"
    request = sys.argv[3]
    if request not in ("session.fork", "session.get"):
        return {}
    assert sys.argv[4] == "--param" and sys.argv[5].startswith("sessionID=")
    session = sys.argv[5].split("=", 1)[1]
    history = rows(session)
    if not history:
        sys.exit("Session not found")
    if request == "session.get":
        return {"data": {"id": session}}
    assert sys.argv[6] == "--data"
    body = json.loads(sys.argv[7])
    with open("forks.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps([session, body]) + "\n")
    if tuple(map(int, version.split("."))) < (2, 0, 4):
        before = body["boundary"].get("messageID")
        assert body["boundary"]["type"] == ("before" if before else "through")
    else:
        before = body.get("before")
        assert "boundary" not in body
    boundary = {"type": "through", "messageID": history[-1][0]}
    if before:
        boundary = {"type": "before", "messageID": before}
        index = [row[0] for row in history].index(before)
        if not Path("lost").exists():
            history = history[:index]
    copy = new("ses")
    if Path("wrong").exists():
        boundary["messageID"] = "msg_wrong"
    for _, at, text in history:
        add(copy, at + int(Path("changed").exists()), text)
    return {"data": {"id": copy, "fork": {"sessionID": session, "boundary": boundary}}}


if sys.argv[1] == "api":
    print(json.dumps(api()))
    sys.exit()
if sys.argv[1] == "serve":
    # The real one has its database open until it is killed, which leaves the log beside it.
    run("SELECT 1")
    held = sqlite3.connect(data / "opencode.db")
    held.execute("SELECT count(*) FROM message").fetchall()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Server)
    print("opencode server listening on http://127.0.0.1:%d" % server.server_address[1], flush=True)
    server.serve_forever()
if sys.argv[1] != "run":
    print("{}")
    sys.exit()
prompt = sys.stdin.read()
session = sys.argv[sys.argv.index("--session") + 1] if "--session" in sys.argv else new("ses")
for part in parts(session, answer(session, prompt)):
    kind = part["type"].replace("-", "_")
    print(json.dumps({"type": kind, "sessionID": session, "part": part}), flush=True)
