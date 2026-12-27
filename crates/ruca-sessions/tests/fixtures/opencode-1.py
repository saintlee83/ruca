#!/usr/bin/env python3
"""OpenCode 1.19.6 as far as chats use it. It knows neither --standalone nor api."""
import base64
import json
import os
import queue
import signal
import stat
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

here = Path(__file__).parent.parent
recording = (here / "recording").read_text()
native = json.loads(recording.splitlines()[0])["sessionID"]
args = sys.argv[1:]
with (here / "asked").open("a") as asked:
    asked.write(json.dumps(args) + "\n")
with (here / "keys").open("a") as keys:
    keys.write(f"{args[0]} {os.environ.get('ANTHROPIC_API_KEY')}\n")


def refuse(said):
    sys.stderr.write(said)
    sys.exit(1)


def say(text):
    # The real one ends before a pipe has taken all of a long text.
    if not stat.S_ISREG(os.fstat(1).st_mode):
        text = text[:100]
    sys.stdout.write(text)


def keep(name, value):
    with (here / name).open("a") as file:
        file.write(json.dumps(value) + "\n")


class Server(BaseHTTPRequestHandler):
    """`opencode serve` as far as a turn that can ask uses it. The message says what happens."""

    protocol_version = "HTTP/1.1"
    events = queue.Queue()
    waiting = {}
    shells = []
    stopped = queue.Queue()

    def log_message(self, *_):
        pass

    def allowed(self):
        key = "opencode:" + os.environ["OPENCODE_SERVER_PASSWORD"]
        sent = "Basic " + base64.b64encode(key.encode()).decode()
        if len(key) > 40 and self.headers["authorization"] == sent:
            return True
        self.answer(401)
        return False

    def answer(self, status, value=None):
        body = b"" if value is None else json.dumps(value).encode()
        self.send_response(status)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if not self.allowed():
            return
        self.send_response(200)
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        self.chunk('event: x\n: a remark\ndata: {"type":"server.connected","properties":{}}\n\n')
        while True:
            self.chunk("data: " + json.dumps(self.events.get()) + "\n\n")

    def chunk(self, text):
        # One event can come in several pieces.
        for part in [text[:9], text[9:]]:
            data = part.encode()
            self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or "null")
        if not self.allowed():
            return
        _, kind, id, *what = (self.path + "/").split("/")
        if self.path == "/session":
            keep("created", body)
            self.answer(200, {"id": native})
        elif what[:1] == ["prompt_async"]:
            if id != native or (here / "missing").exists():
                return self.answer(404, {"data": {"message": "Session not found"}})
            keep("sent", body)
            self.answer(204)
            threading.Thread(target=turn, args=[body["parts"][-1]["text"]], daemon=True).start()
        elif what[:1] == ["abort"]:
            keep("aborts", id)
            if id != native:
                if (here / "busy").exists():
                    return self.answer(500)
                self.stopped.put(id)
                return self.answer(200, True)
            # Longer than a stop gives a program that did not ask for time.
            time.sleep(0.5)
            for shell in self.shells:
                os.killpg(shell, signal.SIGKILL)
            error = {"name": "MessageAbortedError", "data": {"message": "Aborted"}}
            tell("session.error", error=error)
            tell("session.idle")
            self.answer(200, True)
        else:
            keep("replies", [id, body])
            if id not in self.waiting:
                return self.answer(404)
            if kind == "question":
                answers = body["answers"] if what[0] == "reply" else None
                if what[0] == "reply" and not all(isinstance(a, list) for a in answers):
                    return self.answer(400)
                settle_question(id, answers)
            else:
                settle(id, body["reply"], body.get("message"))
            self.answer(200, True)


def tell(kind, session=native, **properties):
    Server.events.put({"type": kind, "properties": {"sessionID": session, **properties}})


def part(kind, session=native, **more):
    more = {"type": kind, "sessionID": session, "messageID": "msg_1", **more}
    tell("message.part.updated", session, part=more)


def call(id, tool, status, session=native, message=1, **state):
    """The real one gives each part an id that no other has, in any session. The model's server
    makes up the call's, and it can come again in another message."""
    own = f"prt_{session}_{message}_{id}"
    part("tool", session, id=own, tool=tool, callID=id, state={"status": status, "input": {}, **state})


def ask(id, permission, patterns, metadata, session=native, **more):
    Server.waiting[id] = (session, queue.Queue())
    more = {"permission": permission, "patterns": patterns, "metadata": metadata, **more}
    tell("permission.asked", session, id=id, always=["*"], **more)
    return Server.waiting[id][1]


def settle(id, reply, message=None):
    session, answer = Server.waiting.pop(id)
    tell("permission.replied", session, requestID=id, reply=reply)
    answer.put(reply if reply == "once" or message else "end")
    if reply == "reject":
        # The session's other requests, but not its questions.
        for other in [k for k, v in Server.waiting.items() if v[0] == session and k[:3] == "per"]:
            settle(other, reply)


def question(id, questions, session=native, **more):
    Server.waiting[id] = (session, queue.Queue())
    tell("question.asked", session, id=id, questions=questions, **more)
    return Server.waiting[id][1]


def settle_question(id, answers):
    session, answer = Server.waiting.pop(id)
    if answers is None:
        tell("question.rejected", session, requestID=id)
    else:
        tell("question.replied", session, requestID=id, answers=answers)
    answer.put("end" if answers is None else answers)


def await_file(name):
    while not (here / name).exists():
        time.sleep(0.02)


def finish(reason="stop"):
    if reason == "stop":
        part("step-start")
        part("text", id="prt_a", text="do", time={"start": 1})
        part("text", id="prt_a", text="done", time={"start": 1, "end": 2})
    part("step-finish", reason=reason, tokens={"input": 1, "output": 1})
    tell("session.idle")


def task(id, name, status, child, session=native, **state):
    metadata = {"parentSessionId": session, "sessionId": child}
    given = {"description": name, "prompt": f"{name} well", "subagent_type": "general"}
    call(id, "task", status, session, input=given, metadata=metadata, **state)


def report(child, text):
    return f'<task id="{child}" state="completed">\n<task_result>\n{text}\n</task_result>\n</task>'


def work(child, name, *more):
    """What the real one tells of a subagent: its prompt, its words, a command and the tokens."""
    tell("session.created", child, info={"id": child, "parentID": native})
    part("text", child, id=f"prt_{name}0", text=f"{name} well")
    part("step-start", child)
    part("text", child, id=f"prt_{name}1", text="", time={"start": 1})
    part("text", child, id=f"prt_{name}1", text=f"{name} first", time={"start": 1, "end": 2})
    ran = {"input": {"command": f"make {name}"}, "time": {"start": 1000, "end": 3000}}
    call("c1", "bash", "running", child, **ran)
    call("c1", "bash", "completed", child, output="ok", metadata={"exit": 0}, **ran)
    tokens = {"total": 110, "input": 60, "output": 10, "reasoning": 0, "cache": {"read": 40, "write": 0}}
    part("step-finish", child, reason="tool-calls", tokens=tokens)


def agents():
    """Two subagents at once, one with another inside, one that asks. Recorded from 1.19.6."""
    inner = "ses_inner"
    for _ in range(2):
        task("c1", "Look", "running", "ses_a")
        task("c2", "Fetch", "running", "ses_b")
    work("ses_a", "a")
    task("c2", "Dig", "running", inner, "ses_a")
    work(inner, "c")
    part("text", inner, id="prt_c3", text="Dug", time={"start": 1, "end": 2})
    tell("session.idle", inner)
    task("c2", "Dig", "completed", inner, "ses_a", output=report(inner, "Dug"))
    work("ses_b", "b")
    call("c5", "webfetch", "running", "ses_b", input={"url": "http://a.test/"})
    of = {"tool": {"messageID": "msg_1", "callID": "c5"}}
    ask("per_1", "webfetch", ["http://a.test/"], {}, "ses_b", **of)
    assert Server.stopped.get() == "ses_b"
    # It does not take back what the subagent asked.
    aborted = {"name": "MessageAbortedError", "data": {"message": "Aborted"}}
    tell("session.error", "ses_b", error=aborted)
    tell("session.idle", "ses_b")
    task("c2", "Fetch", "error", "ses_b", error="Task cancelled")
    call("c5", "webfetch", "error", "ses_b", input={"url": "http://a.test/"}, error="aborted")
    await_file("go")
    part("text", "ses_a", id="prt_a3", text="Seen", time={"start": 1, "end": 2})
    tell("session.idle", "ses_a")
    task("c1", "Look", "completed", "ses_a", output=report("ses_a", "Seen"))
    # In the background, a task's call ends at once and its result comes as a message.
    begun = '<task id="ses_d" state="running">\n<task_result>\nWait\n</task_result>\n</task>'
    task("c1", "Later", "running", "ses_d", message=2)
    task("c1", "Later", "completed", "ses_d", message=2, output=begun)
    work("ses_d", "d")
    part("text", id="prt_s", synthetic=True, text=report("ses_d", "Late"))
    finish()


def turn(prompt):
    child = "ses_child"
    of = {"tool": {"messageID": "msg_1", "callID": "c1"}}
    if prompt == "fail":
        said = "fixture failure\n    at inner (/$bunfs/root/chunk.js:1:2)"
        return tell("session.error", error={"name": "UnknownError", "data": {"message": said}})
    if "First question." in prompt or prompt == "continue":
        part("text", id="prt_u", text=prompt)
        for line in recording.splitlines():
            line = json.loads(line)
            tell("message.part.updated", part=line["part"])
        tell("invented.event", part=7)
        part("invented")
        return tell("session.idle")
    if prompt == "retry":
        # As 1.19.6 tells that a request was refused, also one of a subagent's.
        for session, tries in [(native, 2), (child, 5)]:
            refused = {"type": "retry", "attempt": tries, "message": "Too Many Requests", "next": 4102444800000}
            tell("session.status", session, status=refused)
        await_file("again")
        tell("session.status", status={"type": "busy"})
        await_file("go")
        return finish()
    if prompt == "log":
        # As 1.19.6 tells of an output longer than it gives the model.
        file = Path(os.environ["XDG_DATA_HOME"]) / "opencode/tool-output/tool_1"
        file.parent.mkdir(parents=True)
        file.write_text("a line of the build\n" * 9000 + "THE END\n")
        cut = {"truncated": True, "outputPath": str(file)}
        call("c1", "bash", "completed", output="...output truncated...", metadata=cut)
        return finish()
    part("step-start")
    if prompt == "command":
        call("c1", "bash", "pending")
        answer = ask("per_1", "bash", ["rm -r build"], {"command": "rm -r build"}, **of)
        # The real one can tell the call after the request.
        time.sleep(0.2)
        call("c1", "bash", "running", input={"command": "rm -r build", "workdir": "/w"})
        answer = answer.get()
        call("c1", "bash", "completed" if answer == "once" else "error", output="", error="no")
        finish("tool-calls" if answer == "end" else "stop")
    elif prompt == "live":
        printed = {"input": {"command": "make"}, "time": {"start": 1}}
        call("c1", "bash", "running", metadata={"output": ""}, **printed)
        call("c1", "bash", "running", metadata={"output": "built a\n"}, **printed)
        part("text", id="prt_b", text="", time={"start": 1})
        for delta in ("Building ", "**i"):
            tell("message.part.delta", messageID="msg_1", partID="prt_b", field="text", delta=delta)
        await_file("go")
        part("text", id="prt_b", text="Building **it**", time={"start": 1, "end": 2})
        call("c1", "bash", "completed", output="built a\nbuilt b\n", metadata={"exit": 0}, **printed)
        finish()
    elif prompt == "subagent":
        tell("session.created", child, info={"id": child, "parentID": native})
        call("c1", "webfetch", "running", child, input={"url": "http://a.test/"})
        ask("per_1", "webfetch", ["http://a.test/"], {}, child, **of).get()
        # What it says and its end are not the turn's.
        part("text", child, id="prt_c", text="aside", time={"end": 2})
        tell("session.idle", child)
        finish()
    elif prompt == "agents":
        agents()
    elif prompt == "two":
        call("c1", "edit", "running", input={"filePath": "/w/a", "oldString": "one", "newString": "two"})
        diff = "--- /w/a\n+++ /w/a\n@@ -1,1 +1,1 @@\n-one\n+two\n"
        first = ask("per_a", "edit", ["a"], {"filepath": "/w/a", "diff": diff}, **of)
        ask("per_b", "external_directory", ["/out/*"], {"command": "ls /out"})
        finish("stop" if first.get() == "once" else "tool-calls")
    elif prompt == "unclear":
        answers = [
            ask("per_1", "odd", ["*"], {}),
            ask("per_2", "bash", ["ls"], {"command": "ls"}, "ses_stranger"),
        ]
        answers.append(question("que_1", []))
        for answer in answers:
            answer.get()
        finish("tool-calls")
    elif prompt in ("question", "both"):
        if os.environ.get("OPENCODE_ENABLE_QUESTION_TOOL") != "1":
            return finish()
        if prompt == "both":
            denied = ask("per_1", "bash", ["ls"], {"command": "ls"})
        choices = [{"label": "One", "description": "The first"}, {"label": "Two", "description": ""}]
        questions = [
            {"question": "Which?", "header": "W", "options": choices},
            {"question": "What else?", "header": "E", "options": choices, "multiple": True},
            {"question": "Why?", "header": "Y", "options": []},
        ]
        call("c1", "question", "pending")
        answer = question("que_1", questions, **of)
        call("c1", "question", "running", input={"questions": questions})
        if prompt == "both":
            denied.get()
        answer = answer.get()
        call("c1", "question", "error" if answer == "end" else "completed", output="", error="no")
        finish("tool-calls" if answer == "end" else "stop")
    elif prompt == "unanswerable":
        tell("other.asked", id="oth_1")
    else:
        if prompt == "stop":
            # As the real one starts a command: in a session of its own.
            shell = subprocess.Popen(["sleep", "300"], start_new_session=True)
            Server.shells.append(shell.pid)
            (here / "shell").write_text(str(shell.pid))
        (here / "pid").write_text(str(os.getpid()))
        ask("per_1", "read", [".env"], {"path": "/w/.env"})
        if prompt in ("final", "stop"):
            question("que_1", [{"question": "Which?", "header": "W", "options": []}])
        if prompt == "stranger":
            await_file("go")
            settle("per_1", "once")
        elif prompt == "withdrawn":
            await_file("go")
            settle("per_1", "reject", "gone")
            finish()
        elif prompt == "crash":
            await_file("go")
            os._exit(3)
        elif prompt == "final":
            await_file("go")
            finish()


def serve():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Server)
    address = "http://127.0.0.1:%d" % server.server_address[1]
    (here / "address").write_text(address)
    print("a plugin's own words")
    print("opencode server listening on " + address, flush=True)
    server.serve_forever()


if "PWD" in os.environ:
    refuse("it would work in PWD, not in its folder")
if args == ["--version"]:
    version = here / "version"
    print(version.read_text() if version.exists() else "1.19.6")
    sys.exit()
if args == ["export", native]:
    ids = [json.loads(line)["part"]["messageID"] for line in recording.splitlines()]
    wrote = [{"info": {"id": id, "providerID": "local", "modelID": "m1"}} for id in ids]
    say(json.dumps({"messages": wrote}, indent=2))
    sys.exit()
if args == ["models", "local", "--verbose"]:
    for name, size in [("m10", 5), ("m1", 100000)]:
        say(f"local/{name}\n" + json.dumps({"id": name, "limit": {"context": size}}, indent=2) + "\n")
    sys.exit()
if args == ["debug", "config"]:
    config = here / "config"
    say(config.read_text() if config.exists() else "{}")
    sys.exit()
keep("rules", os.environ.get("OPENCODE_PERMISSION"))
if args == ["serve", "--hostname", "127.0.0.1", "--port", "0"]:
    serve()
if args[:3] != ["run", "--format", "json"]:
    refuse("opencode run [message..]")
prompt = sys.stdin.read()
rest = args[3:]
if rest[:1] == ["--session"]:
    if rest[1] != native or (here / "missing").exists():
        refuse("\x1b[91m\x1b[1mError: \x1b[0mSession not found\n")
    # The real one waits for an answer without end if the agent asks.
    if os.environ.get("OPENCODE_CLIENT", "cli") in ("app", "cli", "desktop"):
        refuse("the agent could ask, and nobody would see it")
    rest = rest[2:]
elif "First question." not in prompt:
    refuse("not the first message")
if rest not in ([], ["--model", "local/m1"]):
    refuse("unknown options")
if prompt == "denied":
    lines = recording.splitlines(True)
    sys.stdout.write("".join(lines[:2] + lines[4:5]))
    sys.stderr.write(
        "\x1b[93m\x1b[1m! \x1b[0mpermission requested: external_directory (/etc/*); auto-rejecting\n"
    )
elif prompt == "fail":
    error = {"name": "APIError", "data": {"message": "fixture failure", "statusCode": 400}}
    print(json.dumps({"type": "error", "sessionID": native, "error": error}))
    sys.exit(1)
else:
    sys.stdout.write(recording)
