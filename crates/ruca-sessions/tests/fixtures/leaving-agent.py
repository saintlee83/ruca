#!/usr/bin/env python3
"""Stands in for every agent. It starts commands the way agents do, writes down their process IDs
and then does what the file `then` says."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

if "--version" in sys.argv:
    print("1.19.6")
    sys.exit()
if sys.argv[1:3] == ["features", "list"] or sys.argv[1:2] in (["models"], ["export"]):
    sys.exit(1)

native = "11111111-1111-4111-8111-111111111111"
if sys.argv[0].endswith("claude"):
    print(json.dumps({"type": "assistant", "session_id": native, "message": {"content": []}}), flush=True)
SLEEP = [sys.executable, "-c", "import time; time.sleep(300)"]
DEAF = [sys.executable, "-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
        "signal.signal(signal.SIGHUP, signal.SIG_IGN); print(flush=True); time.sleep(300)"]
quiet = {"stdin": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
pids = {}


def start(name, argv, **how):
    child = subprocess.Popen(argv, stdout=subprocess.PIPE, **quiet, **how)
    pids[name] = child.pid
    return child


start("group", SLEEP, preexec_fn=os.setpgrp)
start("deaf", DEAF, start_new_session=True).stdout.readline()
# A shell that leaves a command behind in its group while it goes on itself.
shell = start("shell", ["/bin/sh", "-c", '("$@" >/dev/null & echo $!); exec "$@" >/dev/null', "sh", *SLEEP], start_new_session=True)
pids["left"] = int(shell.stdout.readline())
# A daemon in a session of its own, whose parent ends once it has been there for a while.
inner_file = Path(f"inner-{os.getpid()}")
middle = os.fork()
if middle == 0:
    os.setsid()
    inner = os.fork()
    if inner == 0:
        os.setsid()
        os.closerange(0, 3)
        time.sleep(300)
        os._exit(0)
    inner_file.write_text(str(inner))
    time.sleep(2.5)
    os._exit(0)
os.waitpid(middle, 0)
pids["daemon"] = int(inner_file.read_text())
name = "pids"
if Path("other").exists():
    # The command that sends a message to another chat, for one agent only.
    os.rename("other", "taken")
    subprocess.run(Path("taken").read_text().split(), check=True, stdout=subprocess.DEVNULL, **quiet)
    name = "first"
pids["agent"] = os.getpid()
pids["turn"] = os.getppid()
Path(name + ".new").write_text(json.dumps(pids))
os.rename(name + ".new", name)

then = Path("then").read_text()
if then == "crash":
    os.kill(os.getpid(), signal.SIGSEGV)
if then == "finish":
    print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": "done",
                      "session_id": native}), flush=True)
    os._exit(0)
time.sleep(300)
