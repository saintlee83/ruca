#!/usr/bin/env python3
"""Stands in for Claude, Codex and OpenCode. It writes down how a turn started it, and starts the
servers given to Codex as Codex does: with the variables named to them and no others."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

name = Path(sys.argv[0]).name
args = sys.argv[1:]
if args == ["--version"]:
    print("1.19.6")
    sys.exit(0)
if args == ["debug", "config"]:
    print(Path("config").read_text())
    sys.exit(0)
settings = dict(a.split("=", 1) for a in args if a.startswith("mcp_servers."))
if args[:2] == ["features", "list"]:
    clash = Path("clash").read_text() if Path("clash").exists() else None
    if clash and f"mcp_servers.{clash}.url" in settings:
        sys.exit(f"Error loading config.toml: url is not supported for stdio\nin `mcp_servers.{clash}`")
    sys.exit(0)
sys.stdin.readline()
env = {k: v for k, v in os.environ.items() if k.startswith("RUCA_BOT_TOOL") or k == "OPENCODE_CONFIG_CONTENT"}
started = {}
for key, command in settings.items():
    server = re.fullmatch(r"mcp_servers\.(.*)\.command", key)
    if server:
        of = f"mcp_servers.{server[1]}."
        given = {n: os.environ[n] for n in json.loads(settings.get(of + "env_vars", "[]"))}
        argv = [json.loads(command)] + json.loads(settings[of + "args"])
        started[server[1]] = subprocess.run(argv, env={"PATH": "/usr/bin:/bin", **given}, check=True,
                                            capture_output=True, text=True).stdout
skills = []
if "--plugin-dir" in args:
    folder = Path(args[args.index("--plugin-dir")+1], "skills")
    skills = sorted(p.name for p in folder.iterdir() if (p / "SKILL.md").is_file())
with open("started", "a") as f:
    f.write(json.dumps({"args": args, "env": env, "started": started, "skills": skills}) + "\n")

session = "01a2a54d-0fdc-7303-a8c5-720a6d808d1e"
if Path("refuse").exists():
    sys.exit(f"The server said: unknown key {os.environ['RUCA_BOT_TOOL_0']}")
if name == "claude":
    events = [{"type": "system", "subtype": "init", "session_id": session, "tools": [],
               "mcp_servers": [{"name": "notes", "status": "connected", "source": "dynamic"}]},
              {"type": "result", "subtype": "success", "is_error": False, "session_id": session, "result": "done"}]
elif name == "codex":
    events = [{"type": "thread.started", "thread_id": session},
              {"type": "item.completed", "item": {"id": "1", "type": "agent_message", "text": "done"}},
              {"type": "turn.completed", "usage": {}}]
else:
    part = {"id": "p", "sessionID": "ses_1", "messageID": "m"}
    events = [{"type": "text", "sessionID": "ses_1", "part": {**part, "type": "text", "text": "done"}},
              {"type": "step_finish", "sessionID": "ses_1", "part": {**part, "type": "step-finish", "reason": "stop"}}]
for event in events:
    print(json.dumps(event), flush=True)
