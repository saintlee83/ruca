#!/usr/bin/env python3
"""OpenCode 1.19.6 as far as chats use it. It knows neither --standalone nor api."""
import json
import os
import stat
import sys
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


if args == ["--version"]:
    print("1.19.6")
    sys.exit()
if "PWD" in os.environ:
    refuse("it would work in PWD, not in its folder")
if args == ["export", native]:
    ids = [json.loads(line)["part"]["messageID"] for line in recording.splitlines()]
    wrote = [{"info": {"id": id, "providerID": "local", "modelID": "m1"}} for id in ids]
    say(json.dumps({"messages": wrote}, indent=2))
    sys.exit()
if args == ["models", "local", "--verbose"]:
    for name, size in [("m10", 5), ("m1", 100000)]:
        say(f"local/{name}\n" + json.dumps({"id": name, "limit": {"context": size}}, indent=2) + "\n")
    sys.exit()
if args[:3] != ["run", "--format", "json"]:
    refuse("opencode run [message..]")
prompt = sys.stdin.read()
rest = args[3:]
if rest[:1] == ["--session"]:
    if rest[1] != native or (here / "missing").exists():
        refuse("\x1b[91m\x1b[1mError: \x1b[0mSession not found\n")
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
